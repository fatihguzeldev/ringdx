mod lattice;
mod mesh;
use super::{Declaration, Device, Error, Result};
use crate::graphics::programmable::{Backend, BufferData, Gather};
use std::{collections::HashMap, rc::Rc};

pub const MAX_SEGMENTS: u32 = 64;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum Basis {
    Bezier,
    BSpline,
    Interpolate,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RectPatchInfo {
    pub start: [u32; 2],
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub basis: Basis,
    pub degree: u32,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TriPatchInfo {
    pub start: u32,
    pub vertices: u32,
    pub basis: Basis,
    pub degree: u32,
}
#[derive(Clone, Copy, Debug)]
enum Shape {
    Rectangle(RectPatchInfo),
    Triangle(TriPatchInfo),
}
impl Shape {
    fn grid(self) -> Result<(usize, Basis, usize, usize, u32, u32)> {
        let (d, basis, cols, rows, row_stride, first) = match self {
            Self::Rectangle(r) => {
                if r.start[0]
                    .checked_add(r.width)
                    .is_none_or(|end| end > r.stride)
                    || r.width != r.height
                    || r.width <= r.degree
                    || r.basis == Basis::Bezier && r.width != r.degree.saturating_add(1)
                    || r.basis == Basis::Interpolate && r.degree != 3
                {
                    return Err(Error::INVALID_CALL);
                }
                let first = r.start[1]
                    .checked_mul(r.stride)
                    .and_then(|i| i.checked_add(r.start[0]))
                    .ok_or(Error::INVALID_CALL)?;
                (r.degree, r.basis, r.width, r.height, r.stride, first)
            }
            Self::Triangle(t) => {
                let count = match t.degree {
                    1 => 3,
                    3 => 10,
                    5 => 21,
                    _ => return Err(Error::INVALID_CALL),
                };
                if t.vertices != count || t.basis != Basis::Bezier {
                    return Err(Error::INVALID_CALL);
                }
                (t.degree, t.basis, 0, 0, 0, t.start)
            }
        };
        if !matches!(d, 1 | 3 | 5) {
            return Err(Error::INVALID_CALL);
        }
        Ok((
            d as usize,
            basis,
            cols as usize,
            rows as usize,
            row_stride,
            first,
        ))
    }
}
#[derive(Clone)]
struct InputStream {
    bytes: BufferData,
    stride: u32,
    offset: u32,
}

#[derive(Clone)]
struct Controls {
    shape: Shape,
    layout: Declaration,
    shader: Option<u64>,
    streams: [Option<InputStream>; 16],
    physical: Declaration,
}
#[derive(Clone)]
struct Patch {
    controls: Controls,
    edges: [f32; 4],
    state_segments: bool,
    continuous: bool,
    mesh: mesh::Mesh,
}
#[derive(Default)]
pub(super) struct PatchCache {
    handles: HashMap<u32, Patch>,
    physical: Option<(u64, Declaration)>,
}

impl Device {
    pub fn delete_patch(&mut self, handle: u32) -> Result<()> {
        self.patches
            .handles
            .remove(&handle)
            .map(|_| ())
            .ok_or(Error::INVALID_CALL)
    }
    pub fn draw_rect_patch(
        &mut self,
        backend: &mut impl Backend,
        handle: u32,
        segments: Option<[f32; 4]>,
        info: Option<RectPatchInfo>,
    ) -> Result<()> {
        self.draw_patch(backend, handle, info.map(Shape::Rectangle), segments, false)
    }
    pub fn draw_tri_patch(
        &mut self,
        backend: &mut impl Backend,
        handle: u32,
        segments: Option<[f32; 3]>,
        info: Option<TriPatchInfo>,
    ) -> Result<()> {
        self.draw_patch(
            backend,
            handle,
            info.map(Shape::Triangle),
            segments.map(|[a, b, c]| [a, b, c, 1.]),
            true,
        )
    }
    fn draw_patch(
        &mut self,
        backend: &mut impl Backend,
        handle: u32,
        info: Option<Shape>,
        segments: Option<[f32; 4]>,
        triangle: bool,
    ) -> Result<()> {
        self.live()?;
        let layout = self.vertex_declaration().ok_or(Error::INVALID_CALL)?;
        let shader = self.state.shaders[0].as_ref().map(|s| s.id());
        let previous = self.patches.handles.get(&handle);
        let segments = segments.or_else(|| {
            previous
                .filter(|patch| {
                    !patch.state_segments
                        && (info.is_none() || self.version != super::Version::D3d8)
                })
                .map(|patch| patch.edges)
        });
        let edges = match segments {
            Some(edges) => edges,
            None if self.version == super::Version::D3d8 => {
                [f32::from_bits(self.render_state(164)?); 4]
            }
            None => return Err(Error::INVALID_CALL),
        };
        if edges
            .iter()
            .any(|&n| !(1.0..=MAX_SEGMENTS as f32).contains(&n))
        {
            return Err(Error::INVALID_CALL);
        }
        let continuous = match self.render_state(163)? {
            0 => false,
            1 => true,
            _ => return Err(Error::INVALID_CALL),
        };
        let controls = match info {
            Some(shape) => {
                let mut streams: [Option<InputStream>; 16] = std::array::from_fn(|_| None);
                for f in layout.layout().attributes() {
                    if triangle
                        && (matches!(f.method, 1 | 2)
                            || f.method == 4 && self.version != super::Version::D3d8)
                        || f.format as u8 > 7
                        || shader.is_none()
                            && match f.method {
                                1..=3 => {
                                    f.format != crate::shaders::AttributeFormat::Float3
                                        || !matches!(f.usage, 0 | 1 | 3 | 5)
                                }
                                4 => !matches!(f.usage, 1 | 5),
                                _ => false,
                            }
                    {
                        return Err(Error::INVALID_CALL);
                    }
                    if f.method == 4 || streams[usize::from(f.stream)].is_some() {
                        continue;
                    }
                    let slot = usize::from(f.stream);
                    let stream = self.stream(slot)?.ok_or(Error::INVALID_CALL)?;
                    self.validate(stream.buffer.life())?;
                    let mut bytes = stream.buffer.geometry()?;
                    // A saved handle can be retessellated with different segment
                    // counts after the application overwrites its control net.
                    if handle != 0
                        && let BufferData::Device(memory) = &bytes
                    {
                        bytes = BufferData::Device(backend.gather(
                            memory,
                            Gather::Repeat {
                                offset: 0,
                                stride: 4,
                                bytes: 4,
                                count: memory.size() / 4,
                                divisor: 1,
                            },
                        )?);
                    }
                    streams[slot] = Some(InputStream {
                        bytes,
                        stride: stream.stride,
                        offset: stream.offset,
                    });
                }
                let physical = match &self.patches.physical {
                    Some((id, d)) if *id == layout.id() => d.clone(),
                    _ => {
                        let d = Declaration {
                            owner: self.owner,
                            object: super::new_id()?,
                            inner: Rc::new(layout.layout().tessellated()),
                        };
                        self.patches.physical = Some((layout.id(), d.clone()));
                        d
                    }
                };
                Controls {
                    shape,
                    layout,
                    shader,
                    streams,
                    physical,
                }
            }
            None => {
                let last = previous.ok_or(Error::INVALID_CALL)?;
                if matches!(last.controls.shape, Shape::Triangle(_)) != triangle
                    || last.controls.layout.id() != layout.id()
                    || last.controls.shader != shader
                {
                    return Err(Error::INVALID_CALL);
                }
                if last.edges == edges
                    && last.continuous == continuous
                    && last.state_segments == segments.is_none()
                {
                    let m = last.mesh.clone();
                    let physical = last.controls.physical.clone();
                    return self
                        .draw_patch_mesh(backend, &physical, m.vertices, m.stride, m.indices);
                }
                last.controls.clone()
            }
        };
        let mesh = mesh::build(backend, &controls, edges, continuous)?;
        if handle != 0 {
            self.patches
                .handles
                .try_reserve(1)
                .map_err(|_| Error::OUT_OF_MEMORY)?;
        }
        self.draw_patch_mesh(
            backend,
            &controls.physical,
            mesh.vertices.clone(),
            mesh.stride,
            mesh.indices.clone(),
        )?;
        if handle != 0 {
            self.patches.handles.insert(
                handle,
                Patch {
                    controls,
                    edges,
                    state_segments: segments.is_none(),
                    continuous,
                    mesh,
                },
            );
        }
        Ok(())
    }
}
