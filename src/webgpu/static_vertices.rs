use super::{DrawVertex, RenderError, Result};
use std::{
    collections::HashMap,
    rc::{Rc, Weak},
};

const MAX_ENTRIES: usize = 128;
const MAX_BYTES: u64 = 64 * 1024 * 1024;

struct Entry {
    owner: Weak<[DrawVertex]>,
    buffer: wgpu::Buffer,
    used: u64,
}

#[derive(Default)]
pub(super) struct Cache {
    entries: HashMap<usize, Entry>,
    bytes: u64,
    clock: u64,
}

impl Cache {
    pub(super) fn prune(&mut self) {
        self.entries.retain(|_, entry| {
            if entry.owner.strong_count() == 0 {
                self.bytes -= entry.buffer.size();
                false
            } else {
                true
            }
        });
    }

    pub(super) fn get(
        &mut self,
        device: &wgpu::Device,
        queue: &crate::webgpu::Queue,
        storage: &Rc<[DrawVertex]>,
        limit: u64,
    ) -> Result<Option<(wgpu::Buffer, u64)>> {
        let key = storage.as_ptr() as usize;
        self.clock = self.clock.wrapping_add(1);
        if let Some(entry) = self.entries.get_mut(&key) {
            // The weak handle keeps this allocation's address from being reused.
            entry.used = self.clock;
            return Ok(Some((entry.buffer.clone(), 0)));
        }
        let size = size_of_val(storage.as_ref()) as u64;
        if size > MAX_BYTES.min(limit) {
            return Ok(None);
        }
        self.prune();
        while self.entries.len() >= MAX_ENTRIES || self.bytes + size > MAX_BYTES {
            let victim = *self.entries.iter().min_by_key(|(_, e)| e.used).unwrap().0;
            self.bytes -= self.entries.remove(&victim).unwrap().buffer.size();
        }
        self.entries
            .try_reserve(1)
            .map_err(|_| RenderError::OutOfMemory)?;
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("immutable legacy vertices"),
            size,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&buffer, 0, bytemuck::cast_slice(storage.as_ref()));
        self.entries.insert(
            key,
            Entry {
                owner: Rc::downgrade(storage),
                buffer: buffer.clone(),
                used: self.clock,
            },
        );
        self.bytes += size;
        Ok(Some((buffer, size)))
    }
}
