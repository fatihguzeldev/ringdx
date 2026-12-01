use super::PatchLayout;
use std::ops::Range;

// One lane per word; the payload stores set bits in increasing offset order.
const WORDS: usize = u64::BITS as usize;
const HEADER_BYTES: usize = 16;
const MASKED_DESTINATION: u32 = 1 << 31;

#[derive(Clone, Copy)]
pub(super) struct WordEdit {
    start: usize,
    bits: u64,
}

impl WordEdit {
    pub(super) fn bytes(self) -> usize {
        self.bits.count_ones() as usize * 4
    }

    pub(super) fn runs(self) -> impl Iterator<Item = Range<usize>> {
        let mut bits = self.bits;
        std::iter::from_fn(move || {
            if bits == 0 {
                return None;
            }
            let first = bits.trailing_zeros() as usize;
            let count = (bits >> first).trailing_ones() as usize;
            bits &= !((u64::MAX >> (WORDS - count)) << first);
            Some(self.start + 4 * first..self.start + 4 * (first + count))
        })
    }
}

#[derive(Default)]
pub(super) struct WordEdits {
    edits: Vec<WordEdit>,
    payload: usize,
    limit: u32,
}

impl WordEdits {
    pub(super) fn reset(&mut self, limit: u32) {
        self.edits.clear();
        self.payload = 0;
        self.limit = limit;
    }

    pub(super) fn enabled(&self) -> bool {
        self.limit != 0
    }

    // If any edit needs the range fallback, keep the ordinary dirty list for
    // the whole batch. Earlier word copies already updated the same mirror.
    pub(super) fn capture(
        &mut self,
        start: usize,
        previous: Option<&[u8]>,
        next: &[u8],
    ) -> Option<WordEdit> {
        if let Some(previous) = previous
            && next.len() <= WORDS * 4
            && self.edits.len() < self.limit as usize
            && self.edits.try_reserve(1).is_ok()
        {
            let mut bits = 0;
            for (i, (a, b)) in previous
                .as_chunks::<4>()
                .0
                .iter()
                .zip(next.as_chunks::<4>().0)
                .enumerate()
            {
                bits |= u64::from(a != b) << i;
            }
            let edit = WordEdit { start, bits };
            // Input slices are disjoint parts of one addressable geometry buffer.
            self.payload += edit.bytes();
            self.edits.push(edit);
            Some(edit)
        } else {
            self.reset(0);
            None
        }
    }

    pub(super) fn layout(&self, ranges: PatchLayout) -> PatchLayout {
        if self.enabled()
            && !self.edits.is_empty()
            && let Some(bytes) = self
                .edits
                .len()
                .checked_mul(HEADER_BYTES)
                .and_then(|header| header.checked_add(self.payload))
            && bytes < ranges.bytes
        {
            // Capture is limited to this device's maximum dispatch size.
            PatchLayout {
                bytes,
                workgroups: self.edits.len() as u32,
                masked: true,
            }
        } else {
            ranges
        }
    }

    pub(super) fn pack(&self, geometry: &[u8], bytes: &mut Vec<u8>) {
        bytes.resize(HEADER_BYTES * self.edits.len(), 0);
        let mut header = 0;
        for &edit in &self.edits {
            // A wasm32 buffer word offset uses at most 30 bits. Bit 31 selects the format.
            for word in [
                (edit.start / 4) as u32 | MASKED_DESTINATION,
                (bytes.len() / 4) as u32,
                edit.bits as u32,
                (edit.bits >> 32) as u32,
            ] {
                bytes[header..header + 4].copy_from_slice(&word.to_le_bytes());
                header += 4;
            }
            for range in edit.runs() {
                bytes.extend_from_slice(&geometry[range]);
            }
        }
    }
}
