use super::{depth_kind, depth_words, kernel, uniform};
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
    kernels: [Option<wgpu::ComputePipeline>; 2],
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
            let words = if self.uses_packed_samples(level) {
                self.software_surface(level)?
            } else {
                let native = self.software_native_depth(level)?;
                native.read(&mut self.software.native_depth, &self.device, &mut encoder);
                native.words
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
            let pipeline = self.software.depth_view.kernels[index].get_or_insert_with(|| {
                kernel(
                    &self.device,
                    "D3D11 depth/stencil plane publication",
                    concat!(
                        include_str!("../normalized_color.wgsl"),
                        include_str!("depth_view.wgsl")
                    ),
                    entry,
                )
            });
            let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("D3D11 depth/stencil plane publication"),
                layout: &pipeline.get_bind_group_layout(0),
                entries: &[
                    Entry {
                        binding: 0,
                        resource: words.as_entire_binding(),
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
