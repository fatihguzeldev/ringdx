use super::Result;
use crate::graphics::{
    RenderError,
    programmable::{PointSize, Viewport},
};
use crate::shaders::ShaderUniforms;
use std::{
    collections::HashMap,
    rc::{Rc, Weak},
};
use wgpu::util::DeviceExt;

struct Last {
    banks: [wgpu::Buffer; 2],
    viewport: Viewport,
    points: Option<PointSize>,
    group: wgpu::BindGroup,
}

pub(super) struct Uniforms {
    pub layout: wgpu::BindGroupLayout,
    banks: HashMap<*const ShaderUniforms, (Weak<ShaderUniforms>, wgpu::Buffer)>,
    last: Option<Last>,
}

impl Uniforms {
    pub fn new(device: &wgpu::Device) -> Self {
        let entries = std::array::from_fn::<_, 4, _>(|i| wgpu::BindGroupLayoutEntry {
            binding: i as u32,
            visibility: [
                wgpu::ShaderStages::VERTEX,
                wgpu::ShaderStages::FRAGMENT,
                wgpu::ShaderStages::VERTEX_FRAGMENT,
                wgpu::ShaderStages::VERTEX,
            ][i],
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        });
        Self {
            layout: device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("Direct3D shader constants"),
                entries: &entries,
            }),
            banks: Default::default(),
            last: None,
        }
    }
    pub fn bind(
        &mut self,
        device: &wgpu::Device,
        registers: [&Rc<ShaderUniforms>; 2],
        viewport: Viewport,
        points: Option<PointSize>,
    ) -> Result<wgpu::BindGroup> {
        if !viewport.near.is_finite() || !viewport.far.is_finite() {
            return Err(RenderError::InvalidCall);
        }
        let banks = registers.map(|bank| {
            self.banks
                .entry(Rc::as_ptr(bank))
                .or_insert_with(|| {
                    (
                        Rc::downgrade(bank),
                        uniform(device, bytemuck::bytes_of(bank.as_ref())),
                    )
                })
                .1
                .clone()
        });
        if let Some(last) = &self.last
            && last.banks == banks
            && last.viewport == viewport
            && last.points == points
        {
            return Ok(last.group.clone());
        }
        let rect = [
            viewport.x as f32,
            viewport.y as f32,
            viewport.width as f32,
            viewport.height as f32,
            viewport.near,
            viewport.far,
            0.,
            0.,
        ];
        let raster = uniform(device, bytemuck::cast_slice(&rect));
        let point_data = points.map_or([1., 1., 1., 0.], |p| [p.size, p.min, p.max, 0.]);
        let point = uniform(device, bytemuck::cast_slice(&point_data));
        let entries = [&banks[0], &banks[1], &raster, &point].map(|b| b.as_entire_binding());
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Direct3D draw constants"),
            layout: &self.layout,
            entries: &std::array::from_fn::<_, 4, _>(|i| wgpu::BindGroupEntry {
                binding: i as u32,
                resource: entries[i].clone(),
            }),
        });
        self.last = Some(Last {
            banks,
            viewport,
            points,
            group: group.clone(),
        });
        Ok(group)
    }
    pub fn retire(&mut self) {
        self.banks.retain(|_, (owner, _)| owner.strong_count() != 0);
    }
}

fn uniform(device: &wgpu::Device, bytes: &[u8]) -> wgpu::Buffer {
    device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("Direct3D uniform snapshot"),
        contents: bytes,
        usage: wgpu::BufferUsages::UNIFORM,
    })
}
