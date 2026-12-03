use super::Result;
use crate::graphics::RenderError;
use std::rc::Rc;

#[derive(Clone)]
pub(in crate::webgpu) struct Slice {
    pub buffer: Rc<wgpu::Buffer>,
    pub offset: u32,
}

struct Page {
    buffer: Rc<wgpu::Buffer>,
    start: u32,
    pending: Vec<u8>,
}

/// Queue writes precede the batch that consumes them. A page can start over after
/// submission once every cached logical slice has released its reference.
pub(in crate::webgpu) struct UploadPages {
    pages: Vec<Page>,
    usage: wgpu::BufferUsages,
    alignment: u32,
}

impl UploadPages {
    pub fn new(usage: wgpu::BufferUsages, alignment: u32) -> Self {
        Self {
            pages: Vec::new(),
            usage,
            alignment,
        }
    }

    pub fn put(&mut self, device: &wgpu::Device, bytes: &[u8]) -> Result<Slice> {
        let size = bytes.len() as u64;
        let alignment = u64::from(self.alignment);
        let page = match self.pages.last_mut() {
            Some(page)
                if (u64::from(page.start) + page.pending.len() as u64)
                    .next_multiple_of(alignment)
                    + size
                    <= page.buffer.size() =>
            {
                page
            }
            _ => {
                // Small snapshots share pages. A larger payload gets only the space it needs.
                let capacity = size.max(64 * 1024).next_multiple_of(alignment);
                if capacity > u64::from(u32::MAX) || capacity > device.limits().max_buffer_size {
                    return Err(RenderError::OutOfMemory);
                }
                self.pages
                    .try_reserve(1)
                    .map_err(|_| RenderError::OutOfMemory)?;
                self.pages.push(Page {
                    buffer: Rc::new(device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("Direct3D draw upload page"),
                        size: capacity,
                        usage: self.usage | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    })),
                    start: 0,
                    pending: Vec::new(),
                });
                self.pages.last_mut().unwrap()
            }
        };
        let end = page.start + page.pending.len() as u32;
        let offset = end.next_multiple_of(self.alignment);
        let gap = (offset - end) as usize;
        page.pending
            .try_reserve(gap + bytes.len().next_multiple_of(4))
            .map_err(|_| RenderError::OutOfMemory)?;
        page.pending.resize((offset - page.start) as usize, 0);
        page.pending.extend_from_slice(bytes);
        Ok(Slice {
            buffer: page.buffer.clone(),
            offset,
        })
    }

    pub fn clear(&mut self) {
        self.pages.clear();
    }

    pub fn flush(&mut self, queue: &crate::webgpu::Queue) {
        for page in &mut self.pages {
            if !page.pending.is_empty() {
                page.pending
                    .resize(page.pending.len().next_multiple_of(4), 0);
                queue.write_buffer(&page.buffer, u64::from(page.start), &page.pending);
                page.start += page.pending.len() as u32;
                page.pending.clear();
            }
        }
    }

    pub fn retire(&mut self) {
        let mut spare = None;
        let mut kept = 0;
        self.pages.retain_mut(|page| {
            if Rc::strong_count(&page.buffer) == 1 && page.pending.is_empty() {
                // Keep a single ordinary-sized spare, even after a large transient burst.
                if spare.is_some() || page.buffer.size() != 64 * 1024 {
                    return false;
                }
                page.start = 0;
                spare = Some(kept);
            }
            kept += 1;
            true
        });
        if let Some(i) = spare {
            self.pages.swap(i, kept - 1);
        }
    }
}
