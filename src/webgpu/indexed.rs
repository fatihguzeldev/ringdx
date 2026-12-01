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

struct Output {
    image: Image,
    revisions: (u64, u64, u64),
    group: wgpu::BindGroup,
}

#[derive(Default)]
pub(super) struct Cache {
    pipeline: Option<wgpu::RenderPipeline>,
    inputs: HashMap<u64, Input>,
    outputs: HashMap<(u64, u64), Output>,
}

impl Cache {
    pub(super) fn prune(&mut self, queue: &wgpu::Queue) {
        self.retire(queue, |_, i| i.owner.upgrade().is_none());
    }
    pub(super) fn release_all(&mut self, queue: &wgpu::Queue) {
        self.retire(queue, |_, _| true);
    }
    pub(super) fn evict(&mut self, queue: &wgpu::Queue, id: u64) {
        self.retire(queue, |k, _| *k == id);
    }
    fn retire(&mut self, queue: &wgpu::Queue, mut remove: impl FnMut(&u64, &Input) -> bool) {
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
        queue: &wgpu::Queue,
        image: &Image,
        colors: bool,
    ) -> Result<bool> {
        let id = image.id();
        if self
            .inputs
            .get(&id)
            .is_some_and(|i| i.revision == image.revision())
        {
            return Ok(false);
        }
        let reservation = image
            .reserve_video_memory()
            .map_err(|_| RenderError::OutOfMemory)?;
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
                    image::write(
                        queue,
                        input.texture.as_image_copy(),
                        bytes,
                        image.pitch(),
                        image.width(),
                        image.height(),
                    );
                }
            })
            .map_err(|_| RenderError::WouldBlock)?;
        input.revision = image.revision();
        Ok(true)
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
        let limit = self.device.limits().max_texture_dimension_2d;
        if indices.width() > limit || indices.height() > limit {
            return Err(RenderError::Unsupported);
        }
        let key = (indices.id(), palette.id());
        if let Some(out) = self.indexed.outputs.get(&key)
            && out.revisions == (indices.revision(), palette.revision(), out.image.revision())
            && self.images.contains_key(&out.image.id())
        {
            return Ok(out.image.clone());
        }
        self.flush()?;
        self.indexed.prune(&self.queue);
        for (input, colors) in [(indices, false), (palette, true)] {
            self.stats.texture_uploads +=
                u64::from(
                    self.indexed
                        .upload(&self.device, &self.queue, input, colors)?,
                );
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
                let image = Image::new(indices.width(), indices.height(), PixelFormat::Argb8888)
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
                    image,
                    revisions: (0, 0, 0),
                    group,
                })
            }
        };
        let image = &output.image;
        let record = self.images.entry(image.id()).or_insert_with(|| Resident {
            reservation: None,
            owner: image.downgrade(),
            gpu: image::GpuImage::new(
                &self.device,
                &self.shaders,
                image.width(),
                image.height(),
                image::COLOR,
            ),
            revision: image.revision(),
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
        record.revision = image.mark_gpu_write();
        output.revisions = (indices.revision(), palette.revision(), record.revision);
        Ok(image.clone())
    }
}
