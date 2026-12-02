use crate::{
    graphics::{
        RenderError,
        modern::{ConstantBuffer, Draw},
    },
    shaders::ShaderStage,
};
use std::{
    collections::HashMap,
    num::NonZeroU64,
    rc::{Rc, Weak},
};
use wgpu::util::DeviceExt;

type Result<T> = std::result::Result<T, RenderError>;

fn stage(stage: ShaderStage) -> usize {
    match stage {
        ShaderStage::Vertex => 0,
        ShaderStage::Pixel => 1,
    }
}

fn data<'a>(draw: &'a Draw<'_>, buffer: ConstantBuffer) -> Option<&'a Rc<[u8]>> {
    draw.constants[stage(buffer.stage)]
        .get(buffer.slot as usize)?
        .as_ref()
}

fn bytes(buffer: ConstantBuffer) -> u64 {
    u64::from(buffer.registers) * 16
}

pub(super) fn validate(draw: &Draw<'_>, limits: &wgpu::Limits) -> Result<()> {
    let mut slots = [0u16; 2];
    for &buffer in &draw.pipeline.constants {
        if buffer.slot >= 14
            || !(1..=4096).contains(&buffer.registers)
            || bytes(buffer) > limits.max_uniform_buffer_binding_size
        {
            return Err(RenderError::Unsupported);
        }
        let used = &mut slots[stage(buffer.stage)];
        let mask = 1 << buffer.slot;
        if *used & mask != 0 {
            return Err(RenderError::InvalidCall);
        }
        *used |= mask;
    }
    let ids = draw.pipeline.uses_vertex_id() || draw.pipeline.uses_instance_id();
    if slots[0].count_ones() + u32::from(ids) > limits.max_uniform_buffers_per_shader_stage
        || slots[1].count_ones() > limits.max_uniform_buffers_per_shader_stage
        || ids
            && (limits.max_bind_groups < 2
                || limits.max_dynamic_uniform_buffers_per_pipeline_layout == 0)
    {
        return Err(RenderError::Unsupported);
    }
    Ok(())
}

pub(super) fn layout(
    device: &wgpu::Device,
    declarations: &[ConstantBuffer],
) -> Option<wgpu::BindGroupLayout> {
    if declarations.is_empty() {
        return None;
    }
    let entries: Vec<_> = declarations
        .iter()
        .map(|&buffer| wgpu::BindGroupLayoutEntry {
            binding: buffer.binding(),
            visibility: match buffer.stage {
                ShaderStage::Vertex => wgpu::ShaderStages::VERTEX,
                ShaderStage::Pixel => wgpu::ShaderStages::FRAGMENT,
            },
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: NonZeroU64::new(bytes(buffer)),
            },
            count: None,
        })
        .collect();
    Some(
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Direct3D constant buffers"),
            entries: &entries,
        }),
    )
}

struct Upload {
    owner: Weak<[u8]>,
    buffer: wgpu::Buffer,
}

#[derive(Default)]
pub(super) struct Cache {
    buffers: HashMap<(*const u8, u64), Upload>,
    zeros: Option<wgpu::Buffer>,
    groups: [Option<(wgpu::BindGroupLayout, Rc<Bindings>)>; 2],
}

pub(super) struct Bindings {
    pub group: wgpu::BindGroup,
    bound: Vec<Option<Weak<[u8]>>>,
}

impl Bindings {
    pub(super) fn live(&self) -> bool {
        self.bound
            .iter()
            .flatten()
            .all(|source| source.strong_count() != 0)
    }

    pub(super) fn matches(&self, draw: &Draw<'_>) -> bool {
        self.bound
            .iter()
            .zip(&draw.pipeline.constants)
            .all(|(old, &buffer)| match (old, data(draw, buffer)) {
                (None, None) => true,
                (Some(old), Some(new)) => std::ptr::addr_eq(old.as_ptr(), Rc::as_ptr(new)),
                _ => false,
            })
    }
}

impl Cache {
    pub(super) fn prune_bindings(&mut self) {
        for entry in &mut self.groups {
            if entry.as_ref().is_some_and(|(_, binding)| !binding.live()) {
                *entry = None;
            }
        }
    }

    pub(super) fn bind(
        &mut self,
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        draw: &Draw<'_>,
        uploaded: &mut u64,
    ) -> Result<Rc<Bindings>> {
        if let Some((_, bindings)) = self
            .groups
            .iter()
            .flatten()
            .find(|(previous, bindings)| previous == layout && bindings.matches(draw))
        {
            return Ok(bindings.clone());
        }
        let buffers = draw
            .pipeline
            .constants
            .iter()
            .map(|&binding| {
                let size = bytes(binding);
                match data(draw, binding) {
                    Some(bytes) => self.upload(device, bytes, size, uploaded),
                    None => {
                        if self
                            .zeros
                            .as_ref()
                            .is_none_or(|buffer| buffer.size() < size)
                        {
                            self.zeros = Some(device.create_buffer(&wgpu::BufferDescriptor {
                                label: Some("unbound Direct3D constants"),
                                size,
                                usage: wgpu::BufferUsages::UNIFORM,
                                mapped_at_creation: false,
                            }));
                        }
                        Ok(self.zeros.as_ref().unwrap().clone())
                    }
                }
            })
            .collect::<Result<Vec<_>>>()?;
        let entries: Vec<_> = draw
            .pipeline
            .constants
            .iter()
            .zip(&buffers)
            .map(|(&binding, buffer)| wgpu::BindGroupEntry {
                binding: binding.binding(),
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer,
                    offset: 0,
                    size: NonZeroU64::new(bytes(binding)),
                }),
            })
            .collect();
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Direct3D constant buffer bindings"),
            layout,
            entries: &entries,
        });
        let bound = draw
            .pipeline
            .constants
            .iter()
            .map(|&binding| data(draw, binding).map(Rc::downgrade))
            .collect();
        let bindings = Rc::new(Bindings { group, bound });
        self.groups.rotate_right(1);
        self.groups[0] = Some((layout.clone(), bindings.clone()));
        Ok(bindings)
    }

    fn upload(
        &mut self,
        device: &wgpu::Device,
        data: &Rc<[u8]>,
        size: u64,
        uploaded: &mut u64,
    ) -> Result<wgpu::Buffer> {
        let key = (data.as_ptr(), size);
        if let Some(upload) = self.buffers.get(&key) {
            return Ok(upload.buffer.clone());
        }
        if self.buffers.len() == self.buffers.capacity() {
            self.buffers
                .retain(|_, entry| entry.owner.strong_count() != 0);
            self.buffers
                .try_reserve(1)
                .map_err(|_| RenderError::OutOfMemory)?;
        }
        let mut padded = Vec::new();
        let size = size as usize;
        let contents = if let Some(contents) = data.get(..size) {
            contents
        } else {
            padded
                .try_reserve_exact(size)
                .map_err(|_| RenderError::OutOfMemory)?;
            padded.extend_from_slice(data);
            padded.resize(size, 0);
            &padded
        };
        let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Direct3D constant data"),
            contents,
            usage: wgpu::BufferUsages::UNIFORM,
        });
        *uploaded += size as u64;
        self.buffers.insert(
            key,
            Upload {
                owner: Rc::downgrade(data),
                buffer: buffer.clone(),
            },
        );
        Ok(buffer)
    }
}
