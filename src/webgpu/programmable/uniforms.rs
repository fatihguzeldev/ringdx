use super::{
    Result,
    upload::{Slice, UploadPages},
};
use crate::graphics::{
    RenderError,
    programmable::{FixedBindings, MatrixPalette, PointSize, Viewport},
};
use crate::shaders::{FixedUniforms, ShaderUniforms};
use std::{
    collections::HashMap,
    rc::{Rc, Weak},
};
use wgpu::util::DeviceExt;

struct Last {
    banks: [wgpu::Buffer; 2],
    fixed: wgpu::Buffer,
    palette: wgpu::Buffer,
    viewport: Viewport,
    points: Option<PointSize>,
    group: wgpu::BindGroup,
}

type BufferMap<T> = HashMap<*const T, (Weak<T>, Slice)>;
fn snapshot<T, U: bytemuck::Pod>(
    map: &mut BufferMap<T>,
    pages: &mut UploadPages,
    device: &wgpu::Device,
    bank: &Rc<T>,
    data: impl FnOnce(&T) -> &U,
) -> Result<Slice> {
    use std::collections::hash_map::Entry;
    let value = match map.entry(Rc::as_ptr(bank)) {
        Entry::Occupied(e) => e.into_mut(),
        Entry::Vacant(e) => {
            let slice = pages.put(device, bytemuck::bytes_of(data(bank)))?;
            e.insert((Rc::downgrade(bank), slice))
        }
    };
    Ok(value.1.clone())
}
pub(super) struct Uniforms {
    pub layout: wgpu::BindGroupLayout,
    banks: BufferMap<ShaderUniforms>,
    fixed: BufferMap<FixedBindings>,
    pages: UploadPages,
    palettes: HashMap<*const MatrixPalette, (Weak<MatrixPalette>, wgpu::Buffer)>,
    unused_palette: wgpu::Buffer,
    identity: Slice,
    raster: Option<(Viewport, wgpu::Buffer)>,
    point: Option<(Option<PointSize>, wgpu::Buffer)>,
    last: Option<Last>,
}

impl Uniforms {
    pub fn new(device: &wgpu::Device) -> Self {
        let entries = std::array::from_fn::<_, 6, _>(|i| wgpu::BindGroupLayoutEntry {
            binding: i as u32,
            visibility: [
                wgpu::ShaderStages::VERTEX,
                wgpu::ShaderStages::FRAGMENT,
                wgpu::ShaderStages::VERTEX_FRAGMENT,
                wgpu::ShaderStages::VERTEX,
                wgpu::ShaderStages::VERTEX_FRAGMENT,
                wgpu::ShaderStages::VERTEX,
            ][i],
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: matches!(i, 0 | 1 | 4),
                min_binding_size: None,
            },
            count: None,
        });
        let pages = UploadPages::new(
            wgpu::BufferUsages::UNIFORM,
            device.limits().min_uniform_buffer_offset_alignment,
        );
        let identity = Slice {
            buffer: Rc::new(uniform(
                device,
                bytemuck::bytes_of(&FixedUniforms::default()),
            )),
            offset: 0,
        };
        Self {
            layout: device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("Direct3D shader constants"),
                entries: &entries,
            }),
            banks: Default::default(),
            fixed: Default::default(),
            palettes: Default::default(),
            unused_palette: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("unused matrix palette"),
                size: std::mem::size_of::<MatrixPalette>() as u64,
                usage: wgpu::BufferUsages::UNIFORM,
                mapped_at_creation: false,
            }),
            pages,
            identity,
            raster: None,
            point: None,
            last: None,
        }
    }
    pub fn bind(
        &mut self,
        device: &wgpu::Device,
        registers: [&Rc<ShaderUniforms>; 2],
        viewport: Viewport,
        points: Option<PointSize>,
        fixed: Option<&Rc<FixedBindings>>,
    ) -> Result<(wgpu::BindGroup, [u32; 3])> {
        if !viewport.near.is_finite() || !viewport.far.is_finite() {
            return Err(RenderError::InvalidCall);
        }
        let [vs, ps] =
            registers.map(|bank| snapshot(&mut self.banks, &mut self.pages, device, bank, |v| v));
        let banks = [vs?, ps?];
        let palette = fixed.and_then(|v| v.palette.as_ref()).map_or_else(
            || self.unused_palette.clone(),
            |p| {
                self.palettes
                    .entry(Rc::as_ptr(p))
                    .or_insert_with(|| {
                        (
                            Rc::downgrade(p),
                            uniform(device, bytemuck::bytes_of(p.as_ref())),
                        )
                    })
                    .1
                    .clone()
            },
        );
        let fixed = match fixed {
            Some(bank) => snapshot(&mut self.fixed, &mut self.pages, device, bank, |v| {
                &v.uniforms
            })?,
            None => self.identity.clone(),
        };
        let offsets = [banks[0].offset, banks[1].offset, fixed.offset];
        let banks = banks.map(|s| (*s.buffer).clone());
        let fixed = (*fixed.buffer).clone();
        if let Some(last) = &self.last
            && last.banks == banks
            && last.fixed == fixed
            && last.palette == palette
            && last.viewport == viewport
            && last.points == points
        {
            return Ok((last.group.clone(), offsets));
        }
        let raster = cached_uniform(&mut self.raster, device, viewport, || {
            [
                viewport.x as f32,
                viewport.y as f32,
                viewport.width as f32,
                viewport.height as f32,
                viewport.near,
                viewport.far,
                0.,
                0.,
            ]
        });
        let point = cached_uniform(&mut self.point, device, points, || {
            points.map_or([1., 1., 1., 0.], |p| [p.size, p.min, p.max, 0.])
        });
        let range = |buffer, len| {
            wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                buffer,
                offset: 0,
                size: wgpu::BufferSize::new(len as u64),
            })
        };
        let bank_size = size_of::<ShaderUniforms>();
        let entries = [
            range(&banks[0], bank_size),
            range(&banks[1], bank_size),
            raster.as_entire_binding(),
            point.as_entire_binding(),
            range(&fixed, size_of::<FixedUniforms>()),
            palette.as_entire_binding(),
        ];
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Direct3D draw constants"),
            layout: &self.layout,
            entries: &std::array::from_fn::<_, 6, _>(|i| wgpu::BindGroupEntry {
                binding: i as u32,
                resource: entries[i].clone(),
            }),
        });
        self.last = Some(Last {
            banks,
            fixed,
            palette,
            viewport,
            points,
            group: group.clone(),
        });
        Ok((group, offsets))
    }
    pub fn discard_uploads(&mut self) {
        self.last = None;
        self.banks.clear();
        self.fixed.clear();
        self.palettes.clear();
        self.pages.clear();
    }
    pub fn flush(&mut self, queue: &crate::webgpu::Queue) {
        self.pages.flush(queue);
    }
    pub fn retire(&mut self) {
        self.palettes
            .retain(|_, (owner, _)| owner.strong_count() != 0);
        self.fixed.retain(|_, (owner, _)| owner.strong_count() != 0);
        self.banks.retain(|_, (owner, _)| owner.strong_count() != 0);
        self.pages.retire();
    }
}

fn uniform(device: &wgpu::Device, bytes: &[u8]) -> wgpu::Buffer {
    device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("Direct3D uniform snapshot"),
        contents: bytes,
        usage: wgpu::BufferUsages::UNIFORM,
    })
}

fn cached_uniform<'a, K: PartialEq, const N: usize>(
    slot: &'a mut Option<(K, wgpu::Buffer)>,
    device: &wgpu::Device,
    key: K,
    make: impl FnOnce() -> [f32; N],
) -> &'a wgpu::Buffer {
    if slot.as_ref().is_none_or(|(k, _)| *k != key) {
        *slot = Some((key, uniform(device, bytemuck::cast_slice(&make()))));
    }
    &slot.as_ref().unwrap().1
}
