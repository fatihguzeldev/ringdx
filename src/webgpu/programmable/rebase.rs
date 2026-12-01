use crate::graphics::{
    RenderError,
    programmable::{Elements, IndexWidth},
};
use std::{
    ops::Range,
    rc::{Rc, Weak},
};

#[derive(Default)]
pub(super) struct IndexCache(Option<Entry>);

struct Entry {
    source: Weak<[u8]>,
    range: Range<usize>,
    base: i32,
    result: Elements,
}

impl IndexCache {
    pub(super) fn derived(&self, source: &Rc<[u8]>) -> Option<&Rc<[u8]>> {
        self.0
            .as_ref()
            .filter(|entry| std::ptr::eq(entry.source.as_ptr(), Rc::as_ptr(source)))
            .map(|entry| &entry.result.data)
    }

    pub(super) fn retire(&mut self) {
        if self
            .0
            .as_ref()
            .is_some_and(|e| e.source.strong_count() == 0)
        {
            self.0 = None;
        }
    }

    pub(super) fn normalize(
        &mut self,
        elements: &Elements,
        range: Range<u32>,
        base: i32,
        limit: u64,
    ) -> Result<Elements, RenderError> {
        debug_assert!(base < 0);
        let width = match elements.format {
            IndexWidth::U16 => 2,
            IndexWidth::U32 => 4,
        };
        let at = |index| u64::from(elements.byte_offset) + u64::from(index) * u64::from(width);
        if !elements.byte_offset.is_multiple_of(width)
            || range.start > range.end
            || at(range.end) > elements.data.len() as u64
            || elements.data.len() as u64 > limit
        {
            return Err(RenderError::InvalidCall);
        }
        let span = at(range.start) as usize..at(range.end) as usize;
        if let Some(entry) = &self.0
            && entry.result.format == elements.format
            && entry.base == base
            && entry.range == span
            && self.derived(&elements.data).is_some()
        {
            return Ok(entry.result.clone());
        }
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(span.len())
            .map_err(|_| RenderError::OutOfMemory)?;
        for value in elements.data[span.clone()].chunks_exact(width as usize) {
            let i = match elements.format {
                IndexWidth::U16 => u32::from(u16::from_le_bytes(value.try_into().unwrap())),
                IndexWidth::U32 => u32::from_le_bytes(value.try_into().unwrap()),
            };
            // Subtract before the GPU interprets an all-ones strip index as primitive restart.
            let index = i
                .checked_sub(base.unsigned_abs())
                .ok_or(RenderError::InvalidCall)?;
            bytes.extend_from_slice(&index.to_le_bytes()[..width as usize]);
        }
        let result = Elements {
            data: bytes.into(),
            format: elements.format,
            byte_offset: 0,
        };
        self.0 = Some(Entry {
            source: Rc::downgrade(&elements.data),
            range: span,
            base,
            result: result.clone(),
        });
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn signed_ranges_are_validated_before_reuse_and_strip_sentinels_remain_vertices() {
        let data: Rc<[u8]> = Rc::from([0, 0, 0, 0, 2, 0, 0xff, 0xff, 0, 0]);
        let mut idx = Elements {
            data,
            byte_offset: 2,
            format: IndexWidth::U16,
        };
        let mut cache = IndexCache::default();
        let first = cache.normalize(&idx, 1..3, -2, 32).unwrap();
        assert_eq!(&*first.data, &[0, 0, 0xfd, 0xff]);
        assert!(Rc::ptr_eq(
            &first.data,
            &cache.normalize(&idx, 1..3, -2, 32).unwrap().data
        ));
        assert!(matches!(
            cache.normalize(&idx, 0..2, -2, 32),
            Err(RenderError::InvalidCall)
        ));
        assert!(matches!(
            cache.normalize(&idx, 1..5, -2, 32),
            Err(RenderError::InvalidCall)
        ));
        let shifted = cache.normalize(&idx, 1..3, -1, 32).unwrap();
        assert_eq!(&*shifted.data, &[1, 0, 0xfe, 0xff]);
        idx.byte_offset = 1;
        assert!(matches!(
            cache.normalize(&idx, 1..3, -1, 32),
            Err(RenderError::InvalidCall)
        ));
        idx.byte_offset = 2;
        idx.data = Rc::from([0, 0, 0, 0, 4, 0, 7, 0, 0, 0]);
        let changed = cache.normalize(&idx, 1..3, -2, 32).unwrap();
        assert_eq!(&*changed.data, &[2, 0, 5, 0]);
        let large = Elements {
            data: Rc::from(u32::MAX.to_le_bytes()),
            byte_offset: 0,
            format: IndexWidth::U32,
        };
        assert_eq!(
            &*cache.normalize(&large, 0..1, i32::MIN, 32).unwrap().data,
            &i32::MAX.to_le_bytes()
        );
        drop(large);
        cache.retire();
        assert!(cache.0.is_none());
    }
}
