use std::ops::Range;

// The mirror and GPU buffer use the same offsets, including across shorter batches.
#[derive(Default)]
pub(super) struct Mirror {
    bytes: Vec<u8>,
    used: usize,
    dirty: Vec<Range<usize>>,
}

impl Mirror {
    #[cfg(target_arch = "wasm32")]
    pub(super) fn reserve(&mut self, end: usize) -> super::Result<()> {
        self.bytes
            .try_reserve(end.saturating_sub(self.bytes.len()))
            .map_err(|_| super::RenderError::OutOfMemory)
    }

    fn append(&mut self, next: &[u8]) -> u64 {
        let start = self.used;
        self.used += next.len();
        let shared = self.used.min(self.bytes.len());
        let changed = changed_range(&self.bytes[start..shared], next);
        if !changed.is_empty() {
            let range = start + changed.start..start + changed.end;
            let overlap = shared - start;
            if changed.start < overlap {
                let copy = changed.start..changed.end.min(overlap);
                self.bytes[start + copy.start..start + copy.end].copy_from_slice(&next[copy]);
            }
            self.bytes.extend_from_slice(&next[overlap..]);
            // The cursor moves forward. Keep distant edits separate while
            // bounding queue calls for dense or highly fragmented updates.
            let at_limit = self.dirty.len() >= 16;
            if let Some(last) = self.dirty.last_mut()
                && (range.start - last.end <= 256 || at_limit)
            {
                last.end = range.end;
            } else {
                self.dirty.push(range);
            }
        }
        changed.len() as u64
    }

    fn finish(&mut self) {
        self.used = 0;
        self.dirty.clear();
    }
}

#[cfg(target_arch = "wasm32")]
#[derive(Default)]
pub(super) struct Stream {
    pub(super) buffer: Option<wgpu::Buffer>,
    mirror: Mirror,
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

    pub(super) fn upload(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        usage: wgpu::BufferUsages,
    ) -> u64 {
        let len = self.mirror.used as u64;
        if len == 0 {
            return 0;
        }
        if self.buffer.as_ref().is_none_or(|buf| buf.size() < len) {
            self.buffer = Some(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("geometry stream"),
                size: len.next_power_of_two().min(device.limits().max_buffer_size),
                usage: usage | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
            self.mirror.dirty.clear();
            self.mirror.dirty.push(0..self.mirror.used);
        }
        let buffer = self.buffer.as_ref().unwrap();
        let mut uploaded = 0;
        for range in &self.mirror.dirty {
            queue.write_buffer(
                buffer,
                range.start as u64,
                &self.mirror.bytes[range.clone()],
            );
            uploaded += range.len() as u64;
        }
        uploaded
    }

    pub(super) fn rewind(&mut self) {
        self.mirror.finish();
    }
}

// Both geometry streams consist of 4-byte words. Compare only bytes at the
// same buffer offset, including when a batch grows or shrinks between frames.
fn changed_range(previous: &[u8], next: &[u8]) -> Range<usize> {
    let common = previous.len().min(next.len());
    let before = &previous[..common];
    let after = &next[..common];
    if before == after {
        return common..next.len();
    }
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
    use super::{Mirror, changed_range};

    #[test]
    fn mirror_reuses_draw_offsets_and_keeps_the_gpu_tail_across_short_batches() {
        let mut mirror = Mirror::default();
        assert_eq!(mirror.append(&[1; 16]), 16);
        assert_eq!(mirror.append(&[2; 8]), 8);
        mirror.finish();
        assert_eq!(mirror.append(&[1; 8]), 0);
        assert!(mirror.dirty.is_empty());
        mirror.finish();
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
}
