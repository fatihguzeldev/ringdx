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
    format: IndexWidth,
    result: Option<Elements>,
}

impl IndexCache {
    pub(super) fn derived(&self, source: &Rc<[u8]>) -> Option<&Rc<[u8]>> {
        self.0
            .as_ref()
            .filter(|entry| std::ptr::eq(entry.source.as_ptr(), Rc::as_ptr(source)))
            .and_then(|entry| entry.result.as_ref())
            .and_then(|elements| elements.data.host())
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
    ) -> Result<Option<Elements>, RenderError> {
        let width = match elements.format {
            IndexWidth::U16 => 2,
            IndexWidth::U32 => 4,
        };
        let data = elements.data.host().ok_or(RenderError::InvalidCall)?;
        let at = |index| u64::from(elements.byte_offset) + u64::from(index) * u64::from(width);
        if !elements.byte_offset.is_multiple_of(width)
            || range.start > range.end
            || at(range.end) > data.len() as u64
            || data.len() as u64 > limit
        {
            return Err(RenderError::InvalidCall);
        }
        let span = at(range.start) as usize..at(range.end) as usize;
        if let Some(entry) = &self.0
            && entry.format == elements.format
            && entry.base == base
            && entry.range == span
            && std::ptr::eq(entry.source.as_ptr(), Rc::as_ptr(data))
        {
            return Ok(entry.result.clone());
        }
        let source = &data[span.clone()];
        let result = if base < 0 {
            Some(convert(
                source,
                elements.format,
                elements.format,
                base,
                limit,
            )?)
        } else {
            debug_assert_eq!(elements.format, IndexWidth::U16);
            // D3D9 treats 0xffff as vertex 65535, even in strips. Only widen
            // spans which contain it, and remember the no-conversion case too.
            if source.chunks_exact(2).any(|v| v == [0xff, 0xff]) {
                Some(convert(
                    source,
                    IndexWidth::U16,
                    IndexWidth::U32,
                    base,
                    limit,
                )?)
            } else {
                None
            }
        };
        self.0 = Some(Entry {
            source: Rc::downgrade(data),
            range: span,
            base,
            format: elements.format,
            result: result.clone(),
        });
        Ok(result)
    }
}

fn convert(
    source: &[u8],
    format: IndexWidth,
    output: IndexWidth,
    base: i32,
    limit: u64,
) -> Result<Elements, RenderError> {
    let width = |format| match format {
        IndexWidth::U16 => 2,
        IndexWidth::U32 => 4,
    };
    let input = source.chunks_exact(width(format));
    let len = input
        .len()
        .checked_mul(width(output))
        .ok_or(RenderError::OutOfMemory)?;
    if len as u64 > limit {
        return Err(RenderError::OutOfMemory);
    }
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(len)
        .map_err(|_| RenderError::OutOfMemory)?;
    for value in input {
        let i = match format {
            IndexWidth::U16 => u32::from(u16::from_le_bytes(value.try_into().unwrap())),
            IndexWidth::U32 => u32::from_le_bytes(value.try_into().unwrap()),
        };
        let index = i.checked_add_signed(base).ok_or(RenderError::InvalidCall)?;
        bytes.extend_from_slice(&index.to_le_bytes()[..width(output)]);
    }
    Ok(Elements {
        data: crate::graphics::modern::BufferData::Host(bytes.into()),
        byte_offset: 0,
        format: output,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graphics::modern::BufferData::Host;
    #[test]
    fn signed_ranges_are_validated_before_reuse_and_strip_sentinels_remain_vertices() {
        let data: Rc<[u8]> = Rc::from([0, 0, 0, 0, 2, 0, 0xff, 0xff, 0, 0]);
        let mut idx = Elements {
            data: Host(data),
            byte_offset: 2,
            format: IndexWidth::U16,
        };
        let mut cache = IndexCache::default();
        let first = cache.normalize(&idx, 1..3, -2, 32).unwrap().unwrap();
        assert_eq!(first.data.host().unwrap().as_ref(), &[0, 0, 0xfd, 0xff]);
        assert!(Rc::ptr_eq(
            first.data.host().unwrap(),
            cache
                .normalize(&idx, 1..3, -2, 32)
                .unwrap()
                .unwrap()
                .data
                .host()
                .unwrap()
        ));
        assert!(matches!(
            cache.normalize(&idx, 0..2, -2, 32),
            Err(RenderError::InvalidCall)
        ));
        assert!(matches!(
            cache.normalize(&idx, 1..5, -2, 32),
            Err(RenderError::InvalidCall)
        ));
        let shifted = cache.normalize(&idx, 1..3, -1, 32).unwrap().unwrap();
        assert_eq!(shifted.data.host().unwrap().as_ref(), &[1, 0, 0xfe, 0xff]);
        assert!(cache.normalize(&idx, 0..2, 0, 32).unwrap().is_none());
        assert!(cache.normalize(&idx, 0..2, 0, 32).unwrap().is_none());
        let wide = cache.normalize(&idx, 1..3, 3, 32).unwrap().unwrap();
        assert_eq!(wide.format, IndexWidth::U32);
        assert!(Rc::ptr_eq(
            cache.derived(idx.data.host().unwrap()).unwrap(),
            wide.data.host().unwrap()
        ));
        assert_eq!(
            wide.data.host().unwrap().as_ref(),
            &[5, 0, 0, 0, 2, 0, 1, 0]
        );
        assert!(Rc::ptr_eq(
            wide.data.host().unwrap(),
            cache
                .normalize(&idx, 1..3, 3, 32)
                .unwrap()
                .unwrap()
                .data
                .host()
                .unwrap()
        ));
        idx.byte_offset = 1;
        assert!(matches!(
            cache.normalize(&idx, 1..3, -1, 32),
            Err(RenderError::InvalidCall)
        ));
        idx.byte_offset = 2;
        idx.data = Host(Rc::from([0, 0, 0, 0, 4, 0, 7, 0, 0, 0]));
        let changed = cache.normalize(&idx, 1..3, -2, 32).unwrap().unwrap();
        assert_eq!(changed.data.host().unwrap().as_ref(), &[2, 0, 5, 0]);
        let large = Elements {
            data: Host(Rc::from(u32::MAX.to_le_bytes())),
            byte_offset: 0,
            format: IndexWidth::U32,
        };
        assert_eq!(
            cache
                .normalize(&large, 0..1, i32::MIN, 32)
                .unwrap()
                .unwrap()
                .data
                .host()
                .unwrap()
                .as_ref(),
            &i32::MAX.to_le_bytes()
        );
        drop(large);
        cache.retire();
        assert!(cache.0.is_none());
    }
}
