use crate::{graphics::RenderError, shaders::dxbc::UAV_SLOTS};

pub(super) const D3D11_MIN_ATOMIC_RESOURCE_BYTES: u64 = 128 << 20;

pub(super) fn fits_all_stages(binding_bytes: u64, storage_bindings: u32) -> bool {
    // The raster path also needs geometry, attachment, counter and query
    // storage. Buffer and texture UAVs have separate arenas, so reserve
    // one more binding for a partial bank when both are present.
    const RASTER_BINDINGS: u32 = 6;
    let banks = storage_bindings.saturating_sub(RASTER_BINDINGS + 1);
    let views = binding_bytes / D3D11_MIN_ATOMIC_RESOURCE_BYTES;
    views.min(UAV_SLOTS as u64) * u64::from(banks) >= UAV_SLOTS as u64
}

#[derive(Clone, Copy)]
pub(super) struct WritableSpan {
    pub slot: usize,
    pub memory: u64,
    pub offset: u64,
    pub bytes: u64,
}

// A connected set of overlapping words must be gathered, updated and
// scattered exactly once. Adjacent and disjoint views may use other banks.
pub(super) fn writable_ranges(
    spans: &mut [WritableSpan],
    limit: u64,
) -> Result<Vec<(std::ops::Range<usize>, u64)>, RenderError> {
    spans.sort_unstable_by_key(|s| (s.memory, s.offset, s.slot));
    let mut groups = Vec::with_capacity(spans.len());
    let mut start = 0;
    while start < spans.len() {
        let first = spans[start];
        let mut end = first.offset + first.bytes;
        let mut next = start + 1;
        while let Some(span) = spans.get(next)
            && span.memory == first.memory
            && span.offset < end
        {
            end = end.max(span.offset + span.bytes);
            next += 1;
        }
        let size = end - first.offset;
        if size > limit {
            return Err(RenderError::Unsupported);
        }
        groups.push((start..next, size));
        start = next;
    }
    // Preserve the largest-first placement used by the bank allocator.
    groups.sort_unstable_by_key(|(range, bytes)| {
        (std::cmp::Reverse(*bytes), spans[range.start].slot)
    });
    Ok(groups)
}

// Query state plus live targets that are not backed by storage textures.
pub(super) fn stream_buffers(active: u32, pages: u32) -> u32 {
    1 + (active & !pages).count_ones()
}

// Keep direct GPU buffer writes whenever they fit. The existing paged
// stream path exchanges a buffer for a storage texture and a publish copy,
// so try the smallest live targets first, only on binding pressure.
pub(super) fn fit_stream<T>(
    mut pages: u32,
    targets: [u32; 4],
    texture_slots: u32,
    mut attempt: impl FnMut(u32) -> Result<T, RenderError>,
) -> Result<T, RenderError> {
    loop {
        match attempt(pages) {
            Err(RenderError::Unsupported) if pages.count_ones() < texture_slots => {}
            result => return result,
        }
        let slot = (0..4)
            .filter(|&i| targets[i] != 0 && pages & (1 << i) == 0)
            .min_by_key(|&i| targets[i])
            .ok_or(RenderError::Unsupported)?;
        pages |= 1 << slot;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writable_aliases_share_one_bank_even_through_a_partial_overlap() {
        let span = |slot, memory, offset, bytes| WritableSpan {
            slot,
            memory,
            offset,
            bytes,
        };
        let mut spans = [
            span(0, 1, 12, 12),
            span(1, 1, 4, 8),
            span(2, 2, 4, 8),
            span(3, 1, 8, 8),
            span(4, 1, 24, 4),
            span(5, 1, 4, 8),
        ];
        assert!(matches!(
            writable_ranges(&mut spans, 16),
            Err(RenderError::Unsupported)
        ));
        assert_eq!(
            writable_ranges(&mut spans, 20).unwrap(),
            [(0..4, 20), (5..6, 8), (4..5, 4)]
        );
        assert_eq!(spans.map(|s| s.slot), [1, 5, 3, 0, 4, 2]);
    }

    #[test]
    fn ordered_stream_and_split_uavs_share_ten_bindings() {
        // A 4 GiB - 4 byte bank holds 31 mandatory views. One typed
        // interlock and 63 buffers require four separately packed banks.
        let banks = 1 + 63u32.div_ceil(31);
        let attempt = |active| {
            move |pages| {
                let stream = stream_buffers(active, pages);
                (1 + 1 + stream + banks <= 10)
                    .then_some(pages)
                    .ok_or(RenderError::Unsupported)
            }
        };
        // SO statistics can be active with no output buffers. No texture
        // slot is needed for the four unbound targets.
        assert_eq!(stream_buffers(0, 0), 1);
        assert_eq!(fit_stream(0, [0; 4], 0, attempt(0)), Ok(0));
        let targets = [4096, 0, 128, 512];
        assert_eq!(fit_stream(0, targets, 0, attempt(0b1101)), Ok(0));
        // A live target may be too large to page. It still consumes a buffer.
        let attempt = attempt(0b1111);
        assert_eq!(
            fit_stream(0, targets, 0, attempt),
            Err(RenderError::Unsupported)
        );
        assert_eq!(fit_stream(0, targets, 1, attempt), Ok(4));
        assert_eq!(fit_stream(8, targets, 2, attempt), Ok(8));
        assert_eq!(fit_stream(0, targets, 4, Ok), Ok(0));
    }

    #[test]
    fn grants_fit_every_split_of_typed_and_buffer_uavs() {
        for (bytes, bindings) in [(0xffff_fffc, 10), (0x7fff_fffc, 12), (1 << 30, 15)] {
            assert!(fits_all_stages(bytes, bindings));
            assert!(!fits_all_stages(bytes, bindings - 1));
            let capacity = bytes / D3D11_MIN_ATOMIC_RESOURCE_BYTES;
            for textures in 0..=UAV_SLOTS as u64 {
                let buffers = UAV_SLOTS as u64 - textures;
                let banks = textures.div_ceil(capacity) + buffers.div_ceil(capacity);
                assert!(banks + 6 <= u64::from(bindings));
            }
        }
        assert!(fits_all_stages(0x7fff_fffc, 44));
        assert!(!fits_all_stages(D3D11_MIN_ATOMIC_RESOURCE_BYTES - 4, 136));
        assert!(!fits_all_stages(0xffff_fffc, 0));
    }
}
