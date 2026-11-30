mod mesh;

use std::sync::Arc;

use super::{Error, Handle, Primitive, Result, Session, device::STREAMS};
use crate::{
    graphics::{Graphics, IndexFormat, ProgramIndices, ProgramStream},
    shaders::{PatchMethod, VertexElement, VertexFormat},
};
use mesh::Topology;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct RectPatchInfo {
    pub start_vertex_offset_width: u32,
    pub start_vertex_offset_height: u32,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub basis: u32,
    pub degree: u32,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct TriPatchInfo {
    pub start_vertex_offset: u32,
    pub num_vertices: u32,
    pub basis: u32,
    pub degree: u32,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum PatchInfo {
    Rect(RectPatchInfo),
    Tri(TriPatchInfo),
}

#[derive(Clone)]
struct ControlElement {
    method: PatchMethod,
    element: VertexElement,
    values: Vec<[f32; 4]>,
}

#[derive(Clone)]
pub(super) struct Patch {
    info: PatchInfo,
    vertex: (Option<Handle>, Option<Handle>, Option<u32>),
    controls: Arc<[ControlElement]>,
    segments: [f32; 4],
    continuous: bool,
    streams: Vec<ProgramStream>,
    indices: ProgramIndices,
    count: u32,
}

impl PatchInfo {
    fn control_indices(self) -> Result<Vec<u32>> {
        match self {
            Self::Rect(r) => {
                if !matches!(r.degree, 1 | 3 | 5)
                    || r.width != r.height
                    || r.width <= r.degree
                    || r.start_vertex_offset_width
                        .checked_add(r.width)
                        .is_none_or(|end| end > r.stride)
                    || r.width.checked_mul(r.height).is_none_or(|n| n > 65536)
                    || !match r.basis {
                        0 => r.width == r.degree + 1,
                        1 => true,
                        2 => r.degree == 3,
                        _ => false,
                    }
                {
                    return Err(Error::INVALID_CALL);
                }
                let mut rows = Vec::with_capacity((r.width * r.height) as usize);
                for y in 0..r.height {
                    let start = r
                        .start_vertex_offset_height
                        .checked_add(y)
                        .and_then(|v| v.checked_mul(r.stride))
                        .and_then(|v| v.checked_add(r.start_vertex_offset_width))
                        .ok_or(Error::INVALID_CALL)?;
                    let end = start.checked_add(r.width).ok_or(Error::INVALID_CALL)?;
                    rows.extend(start..end);
                }
                Ok(rows)
            }
            Self::Tri(t) => {
                if t.basis != 0
                    || !matches!(t.degree, 1 | 3 | 5)
                    || t.num_vertices != (t.degree + 1) * (t.degree + 2) / 2
                {
                    return Err(Error::INVALID_CALL);
                }
                let end = t
                    .start_vertex_offset
                    .checked_add(t.num_vertices)
                    .ok_or(Error::INVALID_CALL)?;
                Ok((t.start_vertex_offset..end).collect())
            }
        }
    }
}

impl Session {
    pub(super) fn draw_patch(
        &mut self,
        graphics: &mut Graphics,
        owner: Handle,
        handle: u32,
        triangle: bool,
        segments: Option<[f32; 4]>,
        info: Option<PatchInfo>,
    ) -> Result<()> {
        let Some(mut draw) = self.draw_context(graphics, owner, Primitive::TriangleList)? else {
            return Ok(());
        };
        let device = self.device(owner)?;
        let bindings = &device.bindings;
        let vertex = (bindings.vertex_shader, bindings.declaration, bindings.fvf);
        let cached = device
            .patches
            .get(&handle)
            .filter(|p| matches!(p.info, PatchInfo::Tri(_)) == triangle && p.vertex == vertex);
        let continuous = bindings.patch_continuous;
        let mut edges =
            segments.unwrap_or_else(|| cached.map_or([bindings.patch_segments; 4], |p| p.segments));
        if triangle {
            edges[3] = 1.;
        }
        if !edges.iter().all(|e| (1.0..=64.0).contains(e)) {
            return Err(Error::INVALID_CALL);
        }
        let patch = if info.is_none()
            && cached.is_some_and(|p| p.segments == edges && p.continuous == continuous)
        {
            cached.unwrap().clone()
        } else {
            let (info, controls) = if let Some(info) = info {
                let indices = info.control_indices()?;
                let layout = if let Some(h) = bindings.declaration {
                    self.declaration(owner, h)?
                } else {
                    device
                        .fvf_declarations
                        .get(&bindings.fvf.ok_or(Error::INVALID_CALL)?)
                        .ok_or(Error::INVALID_CALL)?
                };
                let mut controls = Vec::with_capacity(layout.elements().len());
                for &element in layout.elements() {
                    let (method, source) = layout.patch_method(element);
                    let Some(source) = source else {
                        controls.push(ControlElement {
                            element,
                            method,
                            values: Vec::new(),
                        });
                        continue;
                    };
                    if triangle && matches!(method, PatchMethod::PartialU | PatchMethod::PartialV) {
                        return Err(Error::INVALID_CALL);
                    }
                    if source.format as u8 > VertexFormat::Short4 as u8 {
                        return Err(Error::INVALID_CALL);
                    }
                    let stream = bindings
                        .streams
                        .get(source.stream as usize)
                        .copied()
                        .flatten()
                        .ok_or(Error::INVALID_CALL)?;
                    let width = source.format.size();
                    if source.offset + width > stream.stride {
                        return Err(Error::INVALID_CALL);
                    }
                    let bytes = self.buffer(stream.buffer, owner)?.vertex_bytes()?;
                    let mut values = Vec::with_capacity(indices.len());
                    for &i in &indices {
                        let start = i
                            .checked_mul(stream.stride)
                            .and_then(|v| v.checked_add(stream.offset))
                            .and_then(|v| v.checked_add(source.offset))
                            .ok_or(Error::INVALID_CALL)?;
                        let end = start.checked_add(width).ok_or(Error::INVALID_CALL)?;
                        let value = bytes
                            .get(start as usize..end as usize)
                            .ok_or(Error::INVALID_CALL)?;
                        values.push(read_attribute(source.format, value));
                    }
                    controls.push(ControlElement {
                        method,
                        element,
                        values,
                    });
                }
                (info, Arc::from(controls))
            } else {
                let patch = cached.ok_or(Error::INVALID_CALL)?;
                (patch.info, Arc::clone(&patch.controls))
            };
            let topo = Topology::new(info, edges, continuous);
            let mut strides = [0u32; STREAMS];
            for control in controls.iter() {
                let e = control.element;
                strides[e.stream as usize] =
                    strides[e.stream as usize].max(e.offset + e.format.size());
            }
            let mut output = strides.map(|stride| vec![0; stride as usize * topo.uv.len()]);
            for (i, uv) in topo.uv.iter().enumerate() {
                let weights = mesh::weights(info, *uv);
                for control in controls.iter() {
                    let e = control.element;
                    let sum = match control.method {
                        PatchMethod::Interpolate => weighted_value(&control.values, &weights),
                        PatchMethod::Uv => [uv[0], uv[1], 0., 1.],
                        method => {
                            let (du, dv) = mesh::derivatives(info, *uv, &control.values);
                            match method {
                                PatchMethod::PartialU => du,
                                PatchMethod::PartialV => dv,
                                PatchMethod::CrossUv => [
                                    du[1] * dv[2] - du[2] * dv[1],
                                    du[2] * dv[0] - du[0] * dv[2],
                                    du[0] * dv[1] - du[1] * dv[0],
                                    0.,
                                ],
                                _ => unreachable!(),
                            }
                        }
                    };
                    let slot = e.stream as usize;
                    let start = i * strides[slot] as usize + e.offset as usize;
                    write_attribute(
                        e.format,
                        sum,
                        &mut output[slot][start..start + e.format.size() as usize],
                    );
                }
            }
            let indices = graphics.create_buffer(topo.indices.len() as u32 * 4)?;
            let mut streams = Vec::new();
            for (slot, bytes) in output.iter().enumerate().filter(|(_, b)| !b.is_empty()) {
                streams.push(ProgramStream {
                    slot: slot as u32,
                    buffer: graphics.create_buffer(bytes.len() as u32)?,
                    offset: 0,
                    stride: strides[slot],
                    per_instance: false,
                });
            }
            for stream in &streams {
                graphics.upload_buffer(
                    &stream.buffer,
                    0,
                    std::mem::take(&mut output[stream.slot as usize]),
                )?;
            }
            let count = topo.indices.len() as u32;
            graphics.upload_buffer(
                &indices,
                0,
                topo.indices
                    .into_iter()
                    .flat_map(u32::to_le_bytes)
                    .collect(),
            )?;
            Patch {
                info,
                vertex,
                controls,
                segments: edges,
                continuous,
                streams,
                indices: ProgramIndices {
                    buffer: indices,
                    offset: 0,
                    format: IndexFormat::Uint32,
                },
                count,
            }
        };
        draw.streams = patch
            .streams
            .iter()
            .filter(|s| draw.program.attributes().iter().any(|a| a.stream == s.slot))
            .cloned()
            .collect();
        draw.indices = Some(patch.indices.clone());
        draw.range = 0..patch.count;
        self.publish_draw(graphics, owner, draw, Vec::new())?;
        if handle != 0 {
            self.device_mut(owner)?.patches.insert(handle, patch);
        }
        Ok(())
    }
}

fn weighted_value(values: &[[f32; 4]], weights: &[(usize, f32)]) -> [f32; 4] {
    let mut sum = [0.; 4];
    for &(index, weight) in weights {
        for (dst, input) in sum.iter_mut().zip(values[index]) {
            *dst += input * weight;
        }
    }
    sum
}

fn read_attribute(format: VertexFormat, bytes: &[u8]) -> [f32; 4] {
    let mut result = [0.; 4];
    match format {
        VertexFormat::Color | VertexFormat::UByte4 => {
            for (o, v) in result.iter_mut().zip(bytes) {
                *o = f32::from(*v);
            }
        }
        VertexFormat::Short2 | VertexFormat::Short4 => {
            for (o, v) in result.iter_mut().zip(bytes.chunks_exact(2)) {
                *o = i16::from_le_bytes(v.try_into().unwrap()) as f32;
            }
        }
        _ => {
            for (o, v) in result.iter_mut().zip(bytes.chunks_exact(4)) {
                *o = f32::from_le_bytes(v.try_into().unwrap());
            }
        }
    }
    result
}

fn write_attribute(format: VertexFormat, value: [f32; 4], bytes: &mut [u8]) {
    match format {
        VertexFormat::Color | VertexFormat::UByte4 => {
            for (o, v) in bytes.iter_mut().zip(value) {
                *o = v.round() as u8;
            }
        }
        VertexFormat::Short2 | VertexFormat::Short4 => {
            for (o, v) in bytes.chunks_exact_mut(2).zip(value) {
                o.copy_from_slice(&(v.round() as i16).to_le_bytes());
            }
        }
        _ => {
            for (o, v) in bytes.chunks_exact_mut(4).zip(value) {
                o.copy_from_slice(&v.to_le_bytes());
            }
        }
    }
}
