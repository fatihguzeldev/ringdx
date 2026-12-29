use super::{Renderer, Resident, Result, image};
use crate::graphics::{Image, PixelFormat, RenderError, WeakImage};
use std::collections::HashMap;

struct Input {
    reservation: Option<crate::graphics::VideoReservation>,
    owner: WeakImage,
    revision: u64,
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    colors: Vec<u8>,
}

const RESOLVED_BYTE_LIMIT: u64 = 64 * 1024 * 1024;

struct Output {
    used: u64,
    image: Image,
    revisions: (u64, u64, u64),
    group: wgpu::BindGroup,
}

#[derive(Default)]
pub(super) struct Cache {
    pipeline: Option<wgpu::RenderPipeline>,
    inputs: HashMap<u64, Input>,
    outputs: HashMap<(u64, u64), Output>,
    tick: u64,
}

impl Cache {
    pub(super) fn images(&self) -> impl Iterator<Item = Image> + '_ {
        self.inputs
            .values()
            .filter_map(|input| input.owner.upgrade())
    }
    pub(super) fn evict_set(
        &mut self,
        queue: &crate::webgpu::Queue,
        ids: &std::collections::HashSet<u64>,
    ) {
        self.retire(queue, |key, _| ids.contains(key));
    }
    pub(super) fn resident(&self, image: &Image) -> bool {
        self.inputs
            .get(&image.id())
            .is_some_and(|input| input.revision == image.revision())
    }

    pub(super) fn cached_bytes(&self) -> u64 {
        self.outputs
            .values()
            .map(|o| u64::from(o.image.width()) * u64::from(o.image.height()) * 8)
            .sum()
    }
    // Reserve space for both the RGBA GPU allocation and a possible native readback.
    // An oversized result belongs to its caller and stays outside this reuse cache.
    fn make_room(&mut self, bytes: u64) {
        if bytes > RESOLVED_BYTE_LIMIT {
            return;
        }
        let mut used = self.cached_bytes();
        while used + bytes > RESOLVED_BYTE_LIMIT || self.outputs.len() >= 128 {
            let Some((&old, _)) = self.outputs.iter().min_by_key(|(_, o)| o.used) else {
                break;
            };
            let out = self.outputs.remove(&old).unwrap();
            used -= u64::from(out.image.width()) * u64::from(out.image.height()) * 8;
        }
    }
    pub(super) fn index_view(&self, id: u64) -> Option<wgpu::TextureView> {
        self.inputs.get(&id).map(|entry| entry.view.clone())
    }
    pub(super) fn prune(&mut self, queue: &crate::webgpu::Queue) {
        self.retire(queue, |_, i| i.owner.upgrade().is_none());
    }
    pub(super) fn release_all(&mut self, queue: &crate::webgpu::Queue) {
        self.retire(queue, |_, _| true);
    }
    pub(super) fn evict(&mut self, queue: &crate::webgpu::Queue, id: u64) {
        self.retire(queue, |k, _| *k == id);
    }
    fn retire(
        &mut self,
        queue: &crate::webgpu::Queue,
        mut remove: impl FnMut(&u64, &Input) -> bool,
    ) {
        let mut reservations = Vec::new();
        self.inputs.retain(|key, input| {
            if !remove(key, input) {
                return true;
            }
            if let Some(r) = input.reservation.take() {
                reservations.push(r);
            }
            false
        });
        if !reservations.is_empty() {
            queue.on_submitted_work_done(move || drop(reservations));
        }

        self.outputs
            .retain(|(src, pal), _| self.inputs.contains_key(src) && self.inputs.contains_key(pal));
    }

    pub(super) fn upload(
        &mut self,
        device: &wgpu::Device,
        queue: &crate::webgpu::Queue,
        image: &Image,
        colors: bool,
        reservation: Option<crate::graphics::VideoReservation>,
    ) -> Result<u64> {
        let id = image.id();
        if self
            .inputs
            .get(&id)
            .is_some_and(|i| i.revision == image.revision())
        {
            return Ok(0);
        }

        let input = self.inputs.entry(id).or_insert_with(|| {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some(if colors {
                    "palette colors"
                } else {
                    "surface indices"
                }),
                size: image::extent(image.width(), image.height()),
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: if colors {
                    image::COLOR
                } else {
                    wgpu::TextureFormat::R8Uint
                },
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            let view = texture.create_view(&Default::default());
            Input {
                reservation,
                owner: image.downgrade(),
                revision: u64::MAX,
                texture,
                view,
                colors: Vec::new(),
            }
        });
        let mut uploaded = 0;
        image
            .try_read(|bytes| {
                if colors {
                    let bytes = &bytes[..1024];
                    let mut dest = input.texture.as_image_copy();
                    let (mut first, mut last) = (0, 256usize);
                    if input.colors.len() == bytes.len() {
                        while first < last
                            && input.colors[first * 4..first * 4 + 4]
                                == bytes[first * 4..first * 4 + 4]
                        {
                            first += 1;
                        }
                        while first < last
                            && input.colors[last * 4 - 4..last * 4] == bytes[last * 4 - 4..last * 4]
                        {
                            last -= 1;
                        }
                    }
                    if last > first {
                        dest.origin.x = first as u32;
                        uploaded = ((last - first) * 4) as u64;
                        image::write(
                            queue,
                            dest,
                            &bytes[first * 4..last * 4],
                            ((last - first) * 4) as u32,
                            (last - first) as u32,
                            1,
                        );
                    }
                    input.colors.clear();
                    input.colors.extend_from_slice(bytes);
                } else {
                    let region = image
                        .changed_region((input.revision != u64::MAX).then_some(input.revision));
                    let pitch = image.pitch() as usize;
                    let start = region.top as usize * pitch + region.left as usize;
                    let width = region.right - region.left;
                    let height = region.bottom - region.top;
                    let end = start + (height - 1) as usize * pitch + width as usize;
                    uploaded = (end - start) as u64;
                    let mut dest = input.texture.as_image_copy();
                    dest.origin.x = region.left;
                    dest.origin.y = region.top;
                    image::write(
                        queue,
                        dest,
                        &bytes[start..end],
                        image.pitch(),
                        width,
                        height,
                    );
                }
            })
            .map_err(|_| RenderError::WouldBlock)?;
        input.revision = image.revision();
        image.record_upload(uploaded);
        image.uploaded();
        Ok(uploaded)
    }
}

impl Renderer {
    pub(super) fn indexed_image(&mut self, indices: &Image, palette: &Image) -> Result<Image> {
        self.live()?;
        if indices.format() != PixelFormat::Index8
            || palette.format() != PixelFormat::Argb8888
            || palette.width() != 256
            || palette.height() != 1
        {
            return Err(RenderError::InvalidCall);
        }
        if indices.leased() || palette.leased() {
            return Err(RenderError::WouldBlock);
        }
        let limit = self.limits.max_texture_dimension_2d;
        if indices.width() > limit || indices.height() > limit {
            return Err(RenderError::Unsupported);
        }
        let key = (indices.id(), palette.id());
        self.indexed.tick = self.indexed.tick.wrapping_add(1);
        let tick = self.indexed.tick;
        if let Some(out) = self.indexed.outputs.get_mut(&key)
            && out.revisions == (indices.revision(), palette.revision(), out.image.revision())
            && self.images.contains_key(&out.image.id())
        {
            out.used = tick;
            return Ok(out.image.clone());
        }
        self.flush()?;
        self.indexed.prune(&self.queue);
        for (input, colors) in [(indices, false), (palette, true)] {
            let reservation = self.reserve_upload(input)?;
            let bytes =
                self.indexed
                    .upload(&self.device, &self.queue, input, colors, reservation)?;
            self.stats.texture_uploads += u64::from(bytes != 0);
            self.stats.texture_bytes_uploaded += bytes;
        }
        let bytes = u64::from(indices.width()) * u64::from(indices.height()) * 8;
        if !self.indexed.outputs.contains_key(&key) {
            self.indexed.make_room(bytes);
            self.retire_images(|_, r| r.owner.upgrade().is_none());
        }
        let pipeline = self.indexed.pipeline.get_or_insert_with(|| {
            let shader = self
                .device
                .create_shader_module(wgpu::include_wgsl!("indexed.wgsl"));
            self.device
                .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some("resolve palette indices"),
                    layout: None,
                    vertex: wgpu::VertexState {
                        module: &shader,
                        entry_point: Some("vs"),
                        compilation_options: Default::default(),
                        buffers: &[],
                    },
                    primitive: Default::default(),
                    depth_stencil: None,
                    multisample: Default::default(),
                    fragment: Some(wgpu::FragmentState {
                        module: &shader,
                        entry_point: Some("fs"),
                        compilation_options: Default::default(),
                        targets: &[Some(wgpu::ColorTargetState {
                            format: image::COLOR,
                            blend: None,
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                    }),
                    multiview_mask: None,
                    cache: None,
                })
        });
        let output = match self.indexed.outputs.entry(key) {
            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::hash_map::Entry::Vacant(e) => {
                let image = Image::gpu_color(indices.width(), indices.height())
                    .map_err(|_| RenderError::OutOfMemory)?;
                let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("indices and palette"),
                    layout: &pipeline.get_bind_group_layout(0),
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(
                                &self.indexed.inputs[&key.0].view,
                            ),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(
                                &self.indexed.inputs[&key.1].view,
                            ),
                        },
                    ],
                });
                e.insert(Output {
                    used: tick,
                    image,
                    revisions: (0, 0, 0),
                    group,
                })
            }
        };
        output.used = tick;
        let image = &output.image;
        let record = self.images.entry(image.id()).or_insert_with(|| {
            std::rc::Rc::new(Resident {
                unused: Default::default(),
                srgb_view: None,
                reservation: None,
                owner: image.downgrade(),
                multisampled_color: None,
                gpu: image::GpuImage::new(
                    &self.device,
                    &self.shaders,
                    image.width(),
                    image.height(),
                    image::COLOR,
                ),
                revision: std::cell::Cell::new(image.revision()),
            })
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(super::attachment(
                    &record.gpu.view,
                    Some(wgpu::Color::BLACK),
                ))],
                ..Default::default()
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &output.group, &[]);
            pass.draw(0..3, 0..1);
        }
        self.queue.submit([encoder.finish()]);
        record.revision.set(image.mark_gpu_write());
        output.revisions = (
            indices.revision(),
            palette.revision(),
            record.revision.get(),
        );
        let result = image.clone();
        if bytes > RESOLVED_BYTE_LIMIT {
            self.indexed.outputs.remove(&key);
        }
        Ok(result)
    }
}
