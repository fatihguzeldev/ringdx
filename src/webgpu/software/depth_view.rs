use super::{OUTPUT, RASTER, depth_kind, depth_words, kernel, uniform};
use crate::{
    graphics::{
        Image, RenderError,
        modern::{TextureAspect, TextureView},
    },
    webgpu::{Renderer, Result, image},
};
use std::rc::{Rc, Weak};
use wgpu::{BindGroupEntry as Entry, BindingResource, TextureViewDimension as Dimension};

#[derive(Default)]
pub(super) struct State {
    kernels: [[Option<wgpu::ComputePipeline>; 3]; 2],
    views: Vec<Plane>,
}

struct Plane {
    owner: Weak<[Image]>,
    aspect: TextureAspect,
    revisions: Vec<u64>,
    texture: wgpu::TextureView,
}

impl State {
    pub(super) fn prune(&mut self) {
        self.views.retain(|plane| plane.owner.strong_count() != 0);
    }
}

impl Renderer {
    pub(in crate::webgpu) fn depth_shader_view(
        &mut self,
        view: &TextureView,
    ) -> Result<wgpu::TextureView> {
        let (index, format, entry) = match view.aspect {
            TextureAspect::Depth => (0, wgpu::TextureFormat::R32Float, "depth_view"),
            TextureAspect::Stencil => (1, wgpu::TextureFormat::Rgba8Uint, "stencil_view"),
            TextureAspect::Color => return Err(RenderError::InvalidCall),
        };
        if let Some(plane) = self.software.depth_view.views.iter().find(|plane| {
            plane.aspect == view.aspect
                && std::ptr::addr_eq(plane.owner.as_ptr(), Rc::as_ptr(&view.levels))
                && plane
                    .revisions
                    .iter()
                    .copied()
                    .eq(view.levels.iter().map(Image::revision))
        }) {
            return Ok(plane.texture.clone());
        }
        self.flush()?;
        let first = &view.levels[0];
        let samples = first.sample_count();
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("D3D11 depth/stencil shader plane"),
            size: wgpu::Extent3d {
                depth_or_array_layers: samples,
                ..image::extent(first.width(), first.height())
            },
            mip_level_count: view.levels.len() as u32,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        for (mip, level) in view.levels.iter().enumerate() {
            let kind = depth_kind(level.format()).ok_or(RenderError::InvalidCall)?;
            let packed = self.uses_packed_samples(level);
            let words = packed.then(|| self.software_surface(level)).transpose()?;
            let native = if packed {
                None
            } else {
                let resident = self.realize(level, false)?;
                Some(
                    resident
                        .gpu
                        .texture
                        .create_view(&wgpu::TextureViewDescriptor {
                            aspect: if index == 0 {
                                wgpu::TextureAspect::DepthOnly
                            } else {
                                wgpu::TextureAspect::StencilOnly
                            },
                            ..Default::default()
                        }),
                )
            };
            let plane = texture.create_view(&wgpu::TextureViewDescriptor {
                base_mip_level: mip as u32,
                mip_level_count: Some(1),
                dimension: Some(Dimension::D2Array),
                usage: Some(wgpu::TextureUsages::STORAGE_BINDING),
                ..Default::default()
            });
            let constants = uniform(
                &self.device,
                &[samples, kind, depth_words(level.format()), 0],
            );
            let shape = if packed {
                0
            } else if samples == 1 {
                1
            } else {
                2
            };
            let pipeline =
                self.software.depth_view.kernels[index][shape].get_or_insert_with(|| {
                    let format = include_str!("../normalized_color.wgsl");
                    let template = include_str!("depth_view.wgsl");
                    let source = if packed {
                        let read = include_str!("depth_view_words.wgsl");
                        [format, &template.replace("READ_DEPTH_VIEW_SOURCE", read)].join("\n")
                    } else {
                        let (depth, stencil, sample) = if samples == 1 {
                            ("texture_depth_2d", "texture_2d<u32>", "0")
                        } else {
                            (
                                "texture_depth_multisampled_2d",
                                "texture_multisampled_2d<u32>",
                                "i32(sample)",
                            )
                        };
                        let read = include_str!("depth_view_native.wgsl")
                            .replace("NATIVE_DEPTH_VIEW", depth)
                            .replace("NATIVE_STENCIL_VIEW", stencil)
                            .replace("NATIVE_SAMPLE", sample);
                        [
                            format,
                            RASTER,
                            OUTPUT,
                            &template.replace("READ_DEPTH_VIEW_SOURCE", &read),
                        ]
                        .join("\n")
                    };
                    kernel(
                        &self.device,
                        "D3D11 depth/stencil plane publication",
                        &source,
                        entry,
                    )
                });
            let (input, binding) = match (&words, &native) {
                (Some(words), _) => (words.as_entire_binding(), 0),
                (None, Some(native)) => (
                    BindingResource::TextureView(native),
                    if index == 0 { 0 } else { 4 },
                ),
                _ => unreachable!(),
            };
            let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("D3D11 depth/stencil plane publication"),
                layout: &pipeline.get_bind_group_layout(0),
                entries: &[
                    Entry {
                        binding,
                        resource: input,
                    },
                    Entry {
                        binding: if index == 0 { 1 } else { 2 },
                        resource: BindingResource::TextureView(&plane),
                    },
                    Entry {
                        binding: 3,
                        resource: constants.as_entire_binding(),
                    },
                ],
            });
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(level.width().div_ceil(8), level.height().div_ceil(8), 1);
        }
        self.queue.submit([encoder.finish()]);
        let texture = texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(if samples == 1 {
                Dimension::D2
            } else {
                Dimension::D2Array
            }),
            usage: Some(wgpu::TextureUsages::TEXTURE_BINDING),
            ..Default::default()
        });
        let state = &mut self.software.depth_view;
        state.prune();
        if let Some(index) = state.views.iter().position(|plane| {
            plane.aspect == view.aspect
                && std::ptr::addr_eq(plane.owner.as_ptr(), Rc::as_ptr(&view.levels))
        }) {
            state.views.swap_remove(index);
        } else if state.views.len() == 16 {
            state.views.remove(0);
        }
        state.views.push(Plane {
            owner: Rc::downgrade(&view.levels),
            aspect: view.aspect,
            revisions: view.levels.iter().map(Image::revision).collect(),
            texture: texture.clone(),
        });
        Ok(texture)
    }
}
