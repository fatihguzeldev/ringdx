mod prepared;
#[cfg(target_arch = "wasm32")]
pub(super) use prepared::{PreparedSlot, PreparedSlots};
#[cfg(target_arch = "wasm32")]
mod scatter;
mod words;
use std::ops::Range;

// The mirror and GPU buffer use the same offsets, including across shorter batches.
#[derive(Default)]
pub(super) struct Mirror {
    bytes: Vec<u8>,
    used: usize,
    dirty: Vec<Range<usize>>,
    words: words::WordEdits,
}

impl Mirror {
    #[cfg(target_arch = "wasm32")]
    pub(super) fn reserve(&mut self, end: usize) -> super::Result<()> {
        if self.dirty.capacity() == 0 {
            self.dirty
                .try_reserve(1)
                .map_err(|_| super::RenderError::OutOfMemory)?;
        }
        self.bytes
            .try_reserve(end.saturating_sub(self.bytes.len()))
            .map_err(|_| super::RenderError::OutOfMemory)
    }

    #[inline]
    fn append(&mut self, next: &[u8]) -> u64 {
        let start = self.used;
        self.used += next.len();
        let shared = self.used.min(self.bytes.len());
        let old = &self.bytes[start..shared];
        let common = old.len();
        let changed = if crate::graphics::same_bytes(old, &next[..common]) {
            if common == next.len() {
                return 0;
            }
            common..next.len()
        } else {
            differing_range(old, next)
        };
        self.update(start, shared, next, changed)
    }

    #[inline(never)]
    fn update(&mut self, start: usize, shared: usize, next: &[u8], changed: Range<usize>) -> u64 {
        let old = &self.bytes[start..shared];
        if self.words.enabled()
            && let Some(edit) = self.words.capture(
                start + changed.start,
                old.get(changed.clone()),
                &next[changed.clone()],
            )
        {
            queue_range(&mut self.dirty, start + changed.start..start + changed.end);
            for range in edit.runs() {
                self.bytes[range.clone()]
                    .copy_from_slice(&next[range.start - start..range.end - start]);
            }
            return edit.bytes() as u64;
        }
        let first_range = self.dirty.len().saturating_sub(1);
        let mut run = changed.start;
        let common = changed.end.min(old.len());
        // A clean block splits edits within one large draw. On dense input each
        // sampled window usually differs, so the existing bulk copy wins.
        const BLOCK: usize = 512;
        let span = common - run;
        if span >= 2 * BLOCK
            && [1, 2, 3].into_iter().any(|quarter| {
                let at = run + span / 4 * quarter;
                old[at..at + 32] == next[at..at + 32]
            })
        {
            for at in (run..=common - BLOCK).step_by(BLOCK) {
                if old[at..at + BLOCK] == next[at..at + BLOCK] {
                    if run < at {
                        let diff = changed_range(&old[run..at], &next[run..at]);
                        queue_range(
                            &mut self.dirty,
                            start + run + diff.start..start + run + diff.end,
                        );
                    }
                    run = at + BLOCK;
                }
            }
        }
        if run == changed.start {
            queue_range(&mut self.dirty, start + run..start + changed.end);
        } else {
            let diff = changed_range(&old[run..common], &next[run..changed.end]);
            queue_range(
                &mut self.dirty,
                start + run + diff.start..start + run + diff.end,
            );
        }
        let mut packed = self.used - shared;
        for r in &self.dirty[first_range..] {
            let lo = r.start.max(start + changed.start);
            let hi = r.end.min(shared);
            if lo < hi {
                self.bytes[lo..hi].copy_from_slice(&next[lo - start..hi - start]);
                packed += hi - lo;
            }
        }
        self.bytes.extend_from_slice(&next[shared - start..]);
        packed as u64
    }

    fn reuse(&mut self, bytes: usize) {
        self.used += bytes;
        debug_assert!(self.used <= self.bytes.len());
    }

    fn upload_all(&mut self) {
        self.dirty.clear();
        self.dirty.push(0..self.used);
    }

    fn pack_patches(&self, layout: PatchLayout, bytes: &mut Vec<u8>) {
        if layout.masked {
            self.words.pack(&self.bytes, bytes);
            debug_assert_eq!(bytes.len(), layout.bytes);
            return;
        }
        // Each workgroup reads a (destination, source, length) descriptor in words.
        bytes.resize(layout.workgroups as usize * DESCRIPTOR_BYTES, 0);
        let mut header = 0;
        for range in &self.dirty {
            let source = bytes.len();
            bytes.extend_from_slice(&self.bytes[range.clone()]);
            for offset in (0..range.len()).step_by(BYTES_PER_WORKGROUP) {
                let words = [
                    ((range.start + offset) / 4) as u32,
                    ((source + offset) / 4) as u32,
                    ((range.len() - offset).min(BYTES_PER_WORKGROUP) / 4) as u32,
                ];
                for word in words {
                    bytes[header..header + 4].copy_from_slice(&word.to_le_bytes());
                    header += 4;
                }
            }
        }
        debug_assert_eq!(header, layout.workgroups as usize * DESCRIPTOR_BYTES);
        debug_assert_eq!(bytes.len(), layout.bytes);
    }

    fn plan(&self, buffer_size: u64, binding_limit: u64, max_groups: u32) -> Plan {
        match upload_plan(&self.dirty, buffer_size, binding_limit, max_groups) {
            Plan::Scatter(layout) => Plan::Scatter(self.words.layout(layout)),
            other => other,
        }
    }

    fn finish(&mut self, mask_limit: u32) {
        self.words.reset(mask_limit);
        self.used = 0;
        self.dirty.clear();
    }
}

// Adjacent draws append in order. Keep distant edits separate until the whole
// batch is known so the upload can weigh the number of calls against bandwidth.
fn queue_range(dirty: &mut Vec<Range<usize>>, range: Range<usize>) {
    if range.is_empty() {
        return;
    }
    if let Some(last) = dirty.last_mut()
        && range.start - last.end <= 256
    {
        last.end = range.end;
    } else if dirty.try_reserve(1).is_err() {
        // The first slot is reserved before accepting geometry.
        dirty.last_mut().unwrap().end = range.end;
    } else {
        dirty.push(range);
    }
}

// In the paired Chrome/Metal benchmark the first consistent scatter win was at
// 128 distant spans. Small lists avoid the scratch copy and compute pass.
const MIN_SCATTER_RANGES: usize = 128;
const DESCRIPTOR_BYTES: usize = 12;
// Limit the sequential work within one group even when a large range shares
// its upload with many tiny edits.
const BYTES_PER_WORKGROUP: usize = 4096;

#[derive(Clone, Copy)]
struct PatchLayout {
    bytes: usize,
    workgroups: u32,
    masked: bool,
}
enum Plan {
    Direct,
    Span,
    Scatter(PatchLayout),
}

fn upload_plan(
    ranges: &[Range<usize>],
    buffer_size: u64,
    binding_limit: u64,
    max_groups: u32,
) -> Plan {
    if ranges.len() < MIN_SCATTER_RANGES {
        return Plan::Direct;
    }
    let span = ranges.last().unwrap().end - ranges[0].start;
    let mut payload = 0;
    let mut groups = 0usize;
    for range in ranges {
        payload += range.len();
        groups += range.len().div_ceil(BYTES_PER_WORKGROUP);
    }
    let packed = groups
        .checked_mul(DESCRIPTOR_BYTES)
        .and_then(|header| header.checked_add(payload));
    if let Some(bytes) = packed
        && bytes < span / 2
        && bytes as u64 <= binding_limit
        && buffer_size <= binding_limit
        && groups <= max_groups as usize
    {
        Plan::Scatter(PatchLayout {
            bytes,
            workgroups: groups as u32,
            masked: false,
        })
    } else {
        Plan::Span
    }
}

#[cfg(target_arch = "wasm32")]
pub(super) struct UploadContext<'a> {
    pub device: &'a wgpu::Device,
    pub queue: &'a crate::webgpu::Queue,
    pub encoder: &'a mut wgpu::CommandEncoder,
    pub limits: &'a wgpu::Limits,
    pub pipeline: &'a std::cell::OnceCell<wgpu::ComputePipeline>,
}

#[cfg(target_arch = "wasm32")]
#[derive(Default)]
pub(super) struct Stream {
    pub(super) buffer: Option<wgpu::Buffer>,
    mirror: Mirror,
    scatter: scatter::Scatter,
    next_mask_limit: u32,
}

#[cfg(target_arch = "wasm32")]
impl Stream {
    pub(super) fn len<T>(&self) -> usize {
        self.mirror.used / size_of::<T>()
    }

    pub(super) fn reserve<T>(&mut self, end: u32) -> super::Result<()> {
        let bytes = (end as usize)
            .checked_mul(size_of::<T>())
            .ok_or(super::RenderError::OutOfMemory)?;
        self.mirror.reserve(bytes)
    }

    pub(super) fn append<T: bytemuck::Pod>(&mut self, values: &[T]) -> u64 {
        self.mirror.append(bytemuck::cast_slice(values))
    }

    pub(super) fn reuse(&mut self, bytes: usize) {
        self.mirror.reuse(bytes);
    }

    pub(super) fn upload(
        &mut self,
        upload: &mut UploadContext<'_>,
        usage: wgpu::BufferUsages,
    ) -> (u64, u64) {
        self.next_mask_limit = 0;
        let len = self.mirror.used as u64;
        if len == 0 || self.mirror.dirty.is_empty() {
            return (0, 0);
        }
        if self.buffer.as_ref().is_none_or(|buf| buf.size() < len) {
            self.buffer = Some(upload.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("geometry stream"),
                size: len.next_power_of_two().min(upload.limits.max_buffer_size),
                usage: usage | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            }));
            self.scatter.invalidate_destination();
            self.mirror.upload_all();
        }
        let buffer = self.buffer.as_ref().unwrap();
        let dirty = &self.mirror.dirty;
        let plan = self.mirror.plan(
            buffer.size(),
            upload.limits.max_storage_buffer_binding_size,
            upload.limits.max_compute_workgroups_per_dimension,
        );
        let span;
        let ranges = match plan {
            Plan::Direct => &dirty[..],
            Plan::Scatter(layout) if self.scatter.encode(&self.mirror, layout, buffer, upload) => {
                // Bound speculative comparison and metadata if the next batch turns dense.
                self.next_mask_limit = layout
                    .workgroups
                    .saturating_mul(2)
                    .min(upload.limits.max_compute_workgroups_per_dimension);
                return (layout.bytes as u64, layout.bytes as u64);
            }
            // If staging is unaffordable or outside device limits, send the mirror once.
            _ => {
                span = dirty[0].start..dirty.last().unwrap().end;
                std::slice::from_ref(&span)
            }
        };
        let mut transferred = 0;
        for range in ranges {
            upload.queue.write_buffer(
                buffer,
                range.start as u64,
                &self.mirror.bytes[range.clone()],
            );
            transferred += range.len() as u64;
        }
        (transferred, 0)
    }

    pub(super) fn rewind(&mut self) {
        self.mirror
            .finish(std::mem::take(&mut self.next_mask_limit));
    }
}

// Both geometry streams consist of 4-byte words. Compare only bytes at the
// same buffer offset, including when a batch grows or shrinks between frames.
fn changed_range(previous: &[u8], next: &[u8]) -> Range<usize> {
    let common = previous.len().min(next.len());
    let before = &previous[..common];
    let after = &next[..common];
    if crate::graphics::same_bytes(before, after) {
        return common..next.len();
    }
    differing_range(previous, next)
}
fn differing_range(previous: &[u8], next: &[u8]) -> Range<usize> {
    let common = previous.len().min(next.len());
    let before = &previous[..common];
    let after = &next[..common];
    // Use wide memcmp blocks on the unchanged vertices surrounding a small edit.
    let prefix = before
        .chunks_exact(256)
        .zip(after.chunks_exact(256))
        .take_while(|(a, b)| a == b)
        .count()
        * 256;
    let prefix = prefix
        + before[prefix..]
            .chunks_exact(4)
            .zip(after[prefix..].chunks_exact(4))
            .take_while(|(a, b)| a == b)
            .count()
            * 4;
    if common < next.len() {
        return prefix..next.len();
    }
    let suffix = before[prefix..]
        .rchunks_exact(256)
        .zip(after[prefix..].rchunks_exact(256))
        .take_while(|(a, b)| a == b)
        .count()
        * 256;
    let end = common - suffix;
    let suffix = before[prefix..end]
        .rchunks_exact(4)
        .zip(after[prefix..end].rchunks_exact(4))
        .take_while(|(a, b)| a == b)
        .count()
        * 4;
    prefix..end - suffix
}

#[cfg(test)]
mod tests {
    use super::{
        BYTES_PER_WORKGROUP, MIN_SCATTER_RANGES, Mirror, Plan, changed_range, upload_plan,
    };

    #[test]
    fn mirror_reuses_draw_offsets_and_keeps_the_gpu_tail_across_short_batches() {
        let mut mirror = Mirror::default();
        assert_eq!(mirror.append(&[1; 16]), 16);
        assert_eq!(mirror.append(&[2; 8]), 8);
        mirror.finish(0);
        assert_eq!(mirror.append(&[1; 8]), 0);
        assert!(mirror.dirty.is_empty());
        mirror.finish(0);
        assert_eq!(mirror.append(&[1; 16]), 0);
        assert_eq!(mirror.append(&[3; 4]), 4);
        assert_eq!(mirror.append(&[2; 4]), 0);
        assert_eq!(mirror.dirty.len(), 1);
        assert_eq!(mirror.dirty[0], 16..20);
        assert_eq!(mirror.append(&[4; 4]), 4);
        assert_eq!(mirror.dirty.len(), 1);
        assert_eq!(mirror.dirty[0], 16..28);
        assert_eq!(&mirror.bytes[20..24], &[2; 4]);
    }

    #[test]
    fn updates_only_changed_native_words_at_their_existing_offset() {
        let old = [0; 1536];
        let mut new = old;
        new[519] = 1;
        new[1030] = 2;
        assert_eq!(changed_range(&old, &new), 516..1032);
        assert!(changed_range(&old, &old[..1024]).is_empty());
        assert_eq!(changed_range(&old[..1024], &old), 1024..1536);
        assert_eq!(changed_range(&old[..1024], &new), 516..1536);
        assert_eq!(changed_range(&old, &new[..1024]), 516..520);
    }
    #[test]
    fn splits_sparse_edits_inside_one_draw_and_preserves_fragmented_writes() {
        let mut m = Mirror::default();
        let mut bytes = vec![0; 1 << 20];
        let end = bytes.len();
        m.append(&bytes);
        m.finish(0);
        bytes[1] = 11;
        bytes[end - 1] = 99;
        assert_eq!(m.append(&bytes), 8);
        assert_eq!(m.dirty, [0..4, end - 4..end]);
        m.finish(0);
        for i in (0..end).step_by(4096) {
            bytes[i] = 37;
        }
        assert!(m.append(&bytes) < end as u64);
        assert!(m.dirty.len() > 16);
        assert_eq!(m.bytes, bytes);
        m.finish(0);
        assert_eq!(m.append(&bytes), 0);
        bytes.fill(128);
        m.finish(0);
        assert_eq!(m.append(&bytes), end as u64);
        assert_eq!(m.dirty.len(), 1);
        assert_eq!(m.dirty[0], 0..end);
    }
    #[test]
    fn sparse_patch_descriptors_reconstruct_the_stream_and_respect_device_limits() {
        let stride = BYTES_PER_WORKGROUP * 2;
        let mut gpu_bytes = vec![0; stride * (MIN_SCATTER_RANGES + 4)];
        let mut source = gpu_bytes.clone();
        let mut mirror = Mirror::default();
        mirror.append(&source);
        mirror.finish(0);
        for (i, chunk) in source.chunks_exact_mut(stride).enumerate() {
            if i == 1 {
                chunk.fill(0xa7);
            } else {
                chunk[0..4].copy_from_slice(&(i as u32 + 1).to_le_bytes());
            }
            mirror.append(chunk);
        }
        let size = source.len() as u64;
        let Plan::Scatter(layout) = upload_plan(&mirror.dirty, size, size, u32::MAX) else {
            panic!("many separated edits should share a compact upload");
        };
        assert!(layout.workgroups as usize > mirror.dirty.len());
        assert!(matches!(
            upload_plan(&mirror.dirty[..2], size, size, 1),
            Plan::Direct
        ));
        assert!(matches!(
            upload_plan(&mirror.dirty, size, size - 1, u32::MAX),
            Plan::Span
        ));
        assert!(matches!(
            upload_plan(&mirror.dirty, size, size, layout.workgroups - 1),
            Plan::Span
        ));
        let mut payload = Vec::new();
        mirror.pack_patches(layout, &mut payload);
        for header in payload[..layout.workgroups as usize * 12].chunks_exact(12) {
            let mut words = header
                .chunks_exact(4)
                .map(|v| 4 * u32::from_le_bytes(v.try_into().unwrap()) as usize);
            let dest = words.next().unwrap();
            let start = words.next().unwrap();
            let bytes = words.next().unwrap();
            assert!(bytes <= BYTES_PER_WORKGROUP);
            gpu_bytes[dest..dest + bytes].copy_from_slice(&payload[start..start + bytes]);
        }
        assert_eq!(gpu_bytes, source);
    }
    #[test]
    fn sparse_word_masks_replay_high_bits_and_fall_back_for_mixed_edits() {
        const DRAW: usize = 1024;
        const N: usize = MIN_SCATTER_RANGES;
        let initial = vec![0; DRAW * N];
        let mut updated = initial.clone();
        for (i, draw) in updated.chunks_exact_mut(DRAW).enumerate() {
            if i == 0 {
                draw[..256].fill(99); // All 64 lanes form one contiguous run.
            } else {
                for word in [0, 31, 32, 63] {
                    draw[word * 4] = i as u8;
                }
            }
        }
        let mut mirror = Mirror::default();
        mirror.append(&initial);
        mirror.finish(N as u32);
        let packed: u64 = updated.chunks_exact(DRAW).map(|d| mirror.append(d)).sum();
        assert_eq!(packed, (256 + (N - 1) * 16) as u64);
        let size = initial.len() as u64;
        let Plan::Scatter(layout) = mirror.plan(size, size, N as u32) else {
            panic!("expected sparse scatter")
        };
        assert!(layout.masked);
        assert_eq!(layout.bytes as u64, packed + (N * 16) as u64);
        let mut bytes = Vec::new();
        mirror.pack_patches(layout, &mut bytes);
        let mut gpu = initial.clone();
        for header in bytes[..N * 16].chunks_exact(16) {
            let word = |at: usize| u32::from_le_bytes(header[at..at + 4].try_into().unwrap());
            assert_ne!(word(0) & (1 << 31), 0);
            let destination = 4 * (word(0) & !(1 << 31)) as usize;
            let mut source = 4 * word(4) as usize;
            let bits = u64::from(word(12)) << 32 | u64::from(word(8));
            for lane in 0..64 {
                if bits & (1 << lane) != 0 {
                    let at = destination + lane * 4;
                    gpu[at..at + 4].copy_from_slice(&bytes[source..source + 4]);
                    source += 4;
                }
            }
        }
        assert_eq!(gpu, updated);

        // A too-small capture budget, then a large late edit, then a new tail:
        // prior exact copies and the remaining ranges must all reach the mirror.
        mirror.finish(1);
        for d in initial.chunks_exact(DRAW) {
            mirror.append(d);
        }
        let Plan::Scatter(layout) = mirror.plan(size, size, N as u32) else {
            panic!("expected sparse scatter")
        };
        assert!(!layout.masked);
        assert_eq!(mirror.bytes, initial);
        mirror.finish(N as u32);
        updated[DRAW * (N - 1) + 768] = 7;
        for d in updated.chunks_exact(DRAW) {
            mirror.append(d);
        }
        let Plan::Scatter(layout) = mirror.plan(size, size, N as u32) else {
            panic!("expected sparse scatter")
        };
        assert!(!layout.masked);
        assert_eq!(mirror.bytes, updated);
        mirror.finish(N as u32);
        let mut grown = updated.clone();
        grown[0] ^= 1;
        grown.extend_from_slice(&[77; 64]);
        for d in grown.chunks(DRAW) {
            mirror.append(d);
        }
        assert!(!mirror.words.enabled());
        assert_eq!(mirror.bytes, grown);
    }
}
