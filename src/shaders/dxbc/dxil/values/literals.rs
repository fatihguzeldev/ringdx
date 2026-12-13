//! Module-scope constant arrays share the shader's immediate constant buffer.
//! Each word of an element gets its own column, so the same varying index
//! addresses both halves of a wide array without scaling or division.
use super::{Address, Result, ShaderError, Value, invalid};
use crate::shaders::dxbc::tokens::{IMMEDIATE_CONSTANT_DECLARATION, MAX_IMMEDIATE_CONSTANTS};
use std::collections::BTreeMap;

#[derive(Clone, Copy)]
pub(in crate::shaders::dxbc::dxil) struct Table {
    pub ty: u64,
    pub len: u32,
    pub wide: bool,
    pub columns: [Column; 2],
}

#[derive(Clone, Copy, Default)]
pub(in crate::shaders::dxbc::dxil) struct Column {
    pub base: u32,
    pub lane: u32,
}

#[derive(Default)]
pub(in crate::shaders::dxbc::dxil) struct Literals {
    initialized: usize,
    rows: Vec<[u32; 4]>,
    heights: [usize; 4],
    globals: BTreeMap<usize, Table>,
}

impl Literals {
    pub(super) fn declare(
        &mut self,
        ty: u64,
        len: u32,
        wide: bool,
        initializer: u64,
        at: usize,
    ) -> Result<Value> {
        // A global's initializer uses an absolute, one-based constant ID.
        let id = usize::try_from(initializer)
            .ok()
            .and_then(|v| v.checked_sub(1))
            .ok_or_else(|| invalid(at))?;
        if let Some(table) = self.globals.get(&id) {
            if table.ty != ty || table.len != len || table.wide != wide {
                return Err(invalid(at));
            }
        } else {
            self.globals.insert(
                id,
                Table {
                    ty,
                    len,
                    wide,
                    columns: [Column::default(); 2],
                },
            );
        }
        Ok(Value::Literal {
            id,
            address: Address::Array,
        })
    }

    pub(super) fn initialize(&mut self, id: usize, ty: u64, data: &[u64], at: usize) -> Result<()> {
        self.fill(id, ty, Some(data), at)
    }

    pub(super) fn fill(
        &mut self,
        id: usize,
        ty: u64,
        data: Option<&[u64]>,
        at: usize,
    ) -> Result<()> {
        let Some(table) = self.globals.get_mut(&id) else {
            return Ok(());
        };
        let len = table.len as usize;
        if ty != table.ty || data.is_some_and(|d| d.len() != len) {
            return Err(invalid(at));
        }
        if !table.wide && data.is_some_and(|d| d.iter().any(|&v| v > u32::MAX as u64)) {
            return Err(invalid(at));
        }
        let mut heights = self.heights;
        for word in 0..=usize::from(table.wide) {
            let lane = (0..4).min_by_key(|&i| heights[i]).unwrap();
            let base = heights[lane];
            heights[lane] += len;
            if heights[lane] > MAX_IMMEDIATE_CONSTANTS {
                return Err(ShaderError::unsupported(
                    at,
                    "DXIL immediate constant capacity",
                ));
            }
            table.columns[word] = Column {
                base: base as u32,
                lane: lane as u32,
            };
        }
        self.heights = heights;
        self.rows.resize(*heights.iter().max().unwrap(), [0; 4]);
        // Newly reserved words have not been used in this column.
        if let Some(data) = data {
            for word in 0..=usize::from(table.wide) {
                let Column { base, lane } = table.columns[word];
                for (row, &value) in self.rows[base as usize..].iter_mut().zip(data) {
                    row[lane as usize] = (value >> (32 * word)) as u32;
                }
            }
        }
        self.initialized += 1;
        Ok(())
    }

    pub(super) fn complete(&self) -> bool {
        self.initialized == self.globals.len()
    }

    pub(in crate::shaders::dxbc::dxil) fn table(&self, id: usize) -> Table {
        self.globals[&id]
    }

    pub(in crate::shaders::dxbc::dxil) fn emit(&self, words: &mut Vec<u32>) {
        if !self.rows.is_empty() {
            words.extend([
                IMMEDIATE_CONSTANT_DECLARATION,
                2 + 4 * self.rows.len() as u32,
            ]);
            words.extend(self.rows.as_flattened());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constant_tables_share_columns_without_duplicate_storage() {
        let mut literals = Literals::default();
        for id in 1..=5 {
            literals.declare(6, 2, false, id, 0).unwrap();
        }
        literals.declare(6, 2, false, 1, 0).unwrap();
        assert!(!literals.complete());
        for i in 0..5 {
            literals
                .initialize(i, 6, &[i as u64, i as u64 + 10], 0)
                .unwrap();
        }
        assert!(literals.complete());
        assert_eq!(
            literals.rows,
            [[0, 1, 2, 3], [10, 11, 12, 13], [4, 0, 0, 0], [14, 0, 0, 0]]
        );
        assert_eq!(literals.table(4).columns[0].base, 2);
    }

    #[test]
    fn zero_initializer_preserves_other_columns() {
        let mut literals = Literals::default();
        literals.declare(6, 1, false, 1, 0).unwrap();
        literals.declare(7, 2, false, 2, 0).unwrap();
        literals.initialize(0, 6, &[42], 0).unwrap();
        assert!(literals.fill(1, 6, None, 0).is_err());
        literals.fill(1, 7, None, 0).unwrap();
        assert!(literals.complete());
        assert_eq!(literals.rows, [[42, 0, 0, 0], [0; 4]]);
    }

    #[test]
    fn wide_constants_keep_high_bits_and_use_independent_columns() {
        let mut literals = Literals::default();
        for id in 1..=3 {
            literals.declare(6, 1, false, id, 0).unwrap();
            literals.initialize((id - 1) as usize, 6, &[id], 0).unwrap();
        }
        literals.declare(7, 2, true, 4, 0).unwrap();
        literals
            .initialize(3, 7, &[0x8000000000000001, u64::MAX], 0)
            .unwrap();
        assert_eq!(
            literals.rows,
            [
                [1, 2, 3, 1],
                [0x80000000, 0, 0, u32::MAX],
                [u32::MAX, 0, 0, 0]
            ]
        );
    }

    #[test]
    fn constants_must_match_the_declared_array_and_word_width() {
        let mut literals = Literals::default();
        assert!(literals.declare(6, 2, false, 0, 0).is_err());
        literals.declare(6, 2, false, 1, 0).unwrap();
        assert!(literals.declare(9, 2, false, 1, 0).is_err());
        assert!(literals.initialize(0, 9, &[1, 2], 0).is_err());
        assert!(literals.initialize(0, 6, &[1], 0).is_err());
        assert!(literals.initialize(0, 6, &[1, 1 << 32], 0).is_err());
        assert!(!literals.complete());
    }
}
