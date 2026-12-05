use super::{Metadata, Renderer, Result, StorageTexture, StorageTextureUse, UAV_SLOTS};
use crate::{
    graphics::{
        RenderError,
        modern::{BufferMemory, Predicate},
        tiled::TILE_BYTES,
    },
    shaders::dxbc::STORAGE_TEXTURE_ATOMIC_MAX_BUFFERS,
    webgpu::tiled::{
        TileGuard, TileGuards,
        directory::{Directory, Edit},
    },
};
use std::collections::HashMap;

pub(in crate::webgpu::compute::typed) struct Plan {
    pub(in crate::webgpu::compute::typed) offset: [Option<u32>; UAV_SLOTS],
    pub(in crate::webgpu::compute::typed) sizes: Vec<u64>,
    words: Vec<u32>,
    pages: Vec<Page>,
    choices: Vec<Choice>,
    pages_per_bank: u32,
    table_pages: u32,
}

struct Page {
    memory: BufferMemory,
    writes: bool,
}

struct Choice {
    word: usize,
    page: u32,
    predicates: Vec<Predicate>,
}

impl Default for Plan {
    fn default() -> Self {
        Self {
            offset: [None; UAV_SLOTS],
            sizes: Vec::new(),
            words: Vec::new(),
            pages: Vec::new(),
            choices: Vec::new(),
            pages_per_bank: 0,
            table_pages: 0,
        }
    }
}

impl Plan {
    pub(in crate::webgpu::compute::typed) fn new(
        views: &[Option<StorageTexture<'_>>; UAV_SLOTS],
        bindings: &[StorageTextureUse],
        slots: u64,
        limit: u64,
    ) -> Result<Self> {
        if slots == 0 {
            return Ok(Self::default());
        }
        let mut plan = Self {
            pages_per_bank: (limit.min(u64::from(u32::MAX)) as u32) / TILE_BYTES,
            ..Self::default()
        };
        let mut pages = HashMap::new();
        for binding in bindings
            .iter()
            .filter(|binding| slots & (1 << binding.slot) != 0)
        {
            let slot = binding.slot as usize;
            let storage = views[slot].ok_or(RenderError::InvalidCall)?;
            plan.offset[slot] = Some(plan.words.len() as u32);
            let header = plan.words.len();
            let descriptor_words = storage.images.len() * 5;
            plan.words
                .try_reserve(descriptor_words)
                .map_err(|_| RenderError::OutOfMemory)?;
            plan.words.resize(header + descriptor_words, 0);
            for (index, image) in storage.images.iter().enumerate() {
                let tile = image.tiled_resource().ok_or(RenderError::InvalidCall)?;
                let layout = tile.memory.layout();
                let info = layout
                    .subresource_tiling(tile.subresource)
                    .ok_or(RenderError::InvalidCall)?;
                let (first, offset) = layout
                    .address(tile.subresource, [0, 0, tile.z])
                    .ok_or(RenderError::InvalidCall)?;
                let packed = info.first_tile == u32::MAX;
                let [tile_width, tile_height, _] =
                    if packed { [0; 3] } else { layout.tile_shape() };
                let table = plan.words.len();
                let pages_in_slice = if packed {
                    let bytes = u64::from(image.width())
                        * u64::from(image.height())
                        * u64::from(image.format().block_bytes());
                    u32::try_from((u64::from(offset) + bytes).div_ceil(u64::from(TILE_BYTES)))
                        .map_err(|_| RenderError::Unsupported)?
                } else {
                    info.size[0] * info.size[1]
                };
                if (table as u64 + u64::from(pages_in_slice)) * 4 > limit {
                    return Err(RenderError::Unsupported);
                }
                plan.words
                    .try_reserve(pages_in_slice as usize)
                    .map_err(|_| RenderError::OutOfMemory)?;
                plan.words.resize(table + pages_in_slice as usize, 0);
                let descriptor = header + index * 5;
                plan.words[descriptor..descriptor + 5].copy_from_slice(&[
                    table as u32,
                    offset,
                    tile_width,
                    tile_height,
                    info.size[0],
                ]);
                for slice_tile in 0..pages_in_slice {
                    for access in tile.memory.accesses(first + slice_tile) {
                        let Some(memory) = access.memory else {
                            continue;
                        };
                        let page = if let Some(&index) = pages.get(&memory.id()) {
                            index
                        } else {
                            let index = plan.pages.len();
                            pages.try_reserve(1).map_err(|_| RenderError::OutOfMemory)?;
                            plan.pages
                                .try_reserve(1)
                                .map_err(|_| RenderError::OutOfMemory)?;
                            pages.insert(memory.id(), index);
                            plan.pages.push(Page {
                                memory,
                                writes: false,
                            });
                            index
                        };
                        plan.pages[page].writes |= binding.write;
                        plan.choices
                            .try_reserve(1)
                            .map_err(|_| RenderError::OutOfMemory)?;
                        plan.choices.push(Choice {
                            word: table + slice_tile as usize,
                            page: page as u32,
                            predicates: access.predicates,
                        });
                    }
                }
            }
        }
        let table_bytes = plan.words.len() as u64 * 4;
        if plan.pages_per_bank == 0 || table_bytes > limit {
            return Err(RenderError::Unsupported);
        }
        plan.table_pages = table_bytes.div_ceil(u64::from(TILE_BYTES)) as u32;
        let count = plan.table_pages + plan.pages.len() as u32;
        let banks = count.div_ceil(plan.pages_per_bank);
        if banks as usize > STORAGE_TEXTURE_ATOMIC_MAX_BUFFERS {
            return Err(RenderError::Unsupported);
        }
        plan.sizes.extend((0..banks).map(|bank| {
            u64::from((count - bank * plan.pages_per_bank).min(plan.pages_per_bank))
                * u64::from(TILE_BYTES)
        }));
        Ok(plan)
    }

    pub(in crate::webgpu::compute::typed) fn set_metadata(
        &self,
        views: &[Option<StorageTexture<'_>>; UAV_SLOTS],
        metadata: &mut Metadata,
    ) {
        for (slot, offset) in self.offset.iter().copied().enumerate() {
            let Some(offset) = offset else {
                continue;
            };
            let view = views[slot].unwrap();
            let image = &view.images[0];
            metadata[2 * slot] = [image.width(), image.height(), view.images.len() as u32, 0];
            metadata[2 * slot + 1] = [offset, self.pages_per_bank, 0, 0];
        }
    }
}

pub(super) struct Access {
    table: Directory,
    pages: Vec<BoundPage>,
}

struct BoundPage {
    buffer: wgpu::Buffer,
    memory: BufferMemory,
    bank: usize,
    offset: u64,
    writes: bool,
}

impl Access {
    pub(super) fn new(renderer: &mut Renderer, plan: &Plan) -> Result<Option<Self>> {
        if plan.words.is_empty() {
            return Ok(None);
        }
        let mut words = plan.words.clone();
        for choice in &plan.choices {
            if choice.predicates.is_empty() {
                words[choice.word] = 1 + plan.table_pages + choice.page;
            }
        }
        let prepared = plan
            .pages
            .iter()
            .enumerate()
            .map(|(index, page)| {
                let position = plan.table_pages + index as u32;
                Ok(BoundPage {
                    buffer: renderer.realize_buffer_memory(&page.memory)?,
                    memory: page.memory.clone(),
                    bank: (position / plan.pages_per_bank) as usize,
                    offset: u64::from(position % plan.pages_per_bank) * u64::from(TILE_BYTES),
                    writes: page.writes,
                })
            })
            .collect::<Result<_>>()?;
        let mut guards = TileGuards::default();
        let mut edits = Vec::new();
        for choice in plan
            .choices
            .iter()
            .filter(|choice| !choice.predicates.is_empty())
        {
            let value = 1 + plan.table_pages + choice.page;
            match guards.evaluate(renderer, choice.predicates.iter())? {
                TileGuard::Skip => {}
                TileGuard::Always => words[choice.word] = value,
                TileGuard::Test(predicate) => {
                    edits.try_reserve(1).map_err(|_| RenderError::OutOfMemory)?;
                    edits.push(Edit {
                        word: choice.word as u32,
                        value,
                        predicate,
                    });
                }
            }
        }
        let table = Directory::prepare(renderer, &words, edits)?;
        Ok(Some(Self {
            table,
            pages: prepared,
        }))
    }

    pub(super) fn copy(
        &self,
        banks: &[wgpu::Buffer],
        encoder: &mut wgpu::CommandEncoder,
        gather: bool,
    ) {
        if gather {
            self.table.gather(encoder, &banks[0], 0);
        }
        for page in &self.pages {
            let size = u64::from(TILE_BYTES);
            let bank = &banks[page.bank];
            if gather {
                encoder.copy_buffer_to_buffer(&page.buffer, 0, bank, page.offset, size);
            } else if page.writes {
                encoder.copy_buffer_to_buffer(bank, page.offset, &page.buffer, 0, size);
            }
        }
    }

    pub(super) fn publish(&self, renderer: &mut Renderer) {
        for page in &self.pages {
            if page.writes {
                renderer.mark_buffer_memory_written(&page.memory);
            }
        }
    }
}
