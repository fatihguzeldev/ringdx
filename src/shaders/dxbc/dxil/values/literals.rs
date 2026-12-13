//! Module-scope constant arrays share the shader's immediate constant buffer.
//! Each array occupies a column, so varying indices need no division or swizzle.
use super::{Address, Result, ShaderError, Value, invalid};
use crate::shaders::dxbc::tokens::{IMMEDIATE_CONSTANT_DECLARATION, MAX_IMMEDIATE_CONSTANTS};
use std::collections::BTreeMap;

#[derive(Clone, Copy)]
pub(in crate::shaders::dxbc::dxil) struct Table {
    pub ty: u64,
    pub len: u32,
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
        initializer: u64,
        at: usize,
    ) -> Result<Value> {
        // A global's initializer uses an absolute, one-based constant ID.
        let id = usize::try_from(initializer)
            .ok()
            .and_then(|v| v.checked_sub(1))
            .ok_or_else(|| invalid(at))?;
        if let Some(table) = self.globals.get(&id) {
            if table.ty != ty {
                return Err(invalid(at));
            }
        } else {
            self.globals.insert(
                id,
                Table {
                    ty,
                    len,
                    base: 0,
                    lane: 0,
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
        let lane = (0..4).min_by_key(|&i| self.heights[i]).unwrap();
        let base = self.heights[lane];
        let end = base + len;
        if end > MAX_IMMEDIATE_CONSTANTS {
            return Err(ShaderError::unsupported(
                at,
                "DXIL immediate constant capacity",
            ));
        }
        self.rows.resize(self.rows.len().max(end), [0; 4]);
        // Newly reserved words have not been used in this column.
        if let Some(data) = data {
            for (row, &value) in self.rows[base..end].iter_mut().zip(data) {
                row[lane] = u32::try_from(value).map_err(|_| invalid(at))?;
            }
        }
        self.initialized += 1;
        self.heights[lane] = end;
        table.base = base as u32;
        table.lane = lane as u32;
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
            literals.declare(6, 2, id, 0).unwrap();
        }
        literals.declare(6, 2, 1, 0).unwrap();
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
        assert_eq!(literals.table(4).base, 2);
    }

    #[test]
    fn zero_initializer_preserves_other_columns() {
        let mut literals = Literals::default();
        literals.declare(6, 1, 1, 0).unwrap();
        literals.declare(7, 2, 2, 0).unwrap();
        literals.initialize(0, 6, &[42], 0).unwrap();
        assert!(literals.fill(1, 6, None, 0).is_err());
        literals.fill(1, 7, None, 0).unwrap();
        assert!(literals.complete());
        assert_eq!(literals.rows, [[42, 0, 0, 0], [0; 4]]);
    }

    #[test]
    fn constants_must_match_the_declared_array_and_word_width() {
        let mut literals = Literals::default();
        assert!(literals.declare(6, 2, 0, 0).is_err());
        literals.declare(6, 2, 1, 0).unwrap();
        assert!(literals.declare(9, 2, 1, 0).is_err());
        assert!(literals.initialize(0, 9, &[1, 2], 0).is_err());
        assert!(literals.initialize(0, 6, &[1], 0).is_err());
        assert!(literals.initialize(0, 6, &[1, 1 << 32], 0).is_err());
        assert!(!literals.complete());
    }
}
