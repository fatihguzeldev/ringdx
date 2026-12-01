use std::ops::Range;

#[cfg(target_arch = "wasm32")]
#[derive(Default)]
pub(super) struct Stream<T> {
    pub(super) buffer: Option<wgpu::Buffer>,
    // Swap scratch after encoding so the last submitted bytes need no extra copy.
    previous: Vec<T>,
}

#[cfg(target_arch = "wasm32")]
impl<T: bytemuck::Pod> Stream<T> {
    pub(super) fn upload(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        values: &[T],
        usage: wgpu::BufferUsages,
    ) -> u64 {
        let data: &[u8] = bytemuck::cast_slice(values);
        if data.is_empty() {
            return 0;
        }
        let len = data.len() as u64;
        let changed = if self.buffer.as_ref().is_none_or(|buf| buf.size() < len) {
            self.buffer = Some(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("geometry stream"),
                size: len.next_power_of_two().min(device.limits().max_buffer_size),
                usage: usage | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
            0..data.len()
        } else {
            changed_range(bytemuck::cast_slice(&self.previous), data)
        };
        if !changed.is_empty() {
            queue.write_buffer(
                self.buffer.as_ref().unwrap(),
                changed.start as u64,
                &data[changed.clone()],
            );
        }
        changed.len() as u64
    }

    pub(super) fn recycle(&mut self, values: &mut Vec<T>) {
        if !values.is_empty() {
            std::mem::swap(&mut self.previous, values);
            values.clear();
        }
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
    use super::changed_range;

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
