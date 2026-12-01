use super::{
    draw::{Geometry, IndexedRange, Primitive},
    state::{Member, State},
    *,
};
use crate::{
    graphics::{self as g, programmable as gpu},
    shaders::{FixedUniforms, PipelineShader},
};
use std::{ops::Range, rc::Rc};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct BoundDraw {
    primitive: Primitive,
    count: u32,
    first: u32,
    index: Option<IndexedRange>,
    layout: u64,
    shaders: [u64; 2],
}
impl BoundDraw {
    pub(super) fn new(
        state: &State,
        primitive: Primitive,
        count: u32,
        source: &Geometry,
    ) -> Option<Self> {
        let Geometry::Bound { first, index } = source else {
            return None;
        };
        Some(Self {
            primitive,
            count,
            first: *first,
            index: *index,
            layout: state.layout.as_ref()?.id(),
            shaders: state
                .shaders
                .each_ref()
                .map(|s| s.as_ref().map_or(0, Shader::id)),
        })
    }
}
#[derive(Clone, Default)]
pub(super) struct Replay {
    // Two adjacent variants cover alternating fixed/programmable stages without retaining unbounded logical resources.
    slots: [Option<Rc<Record>>; 2],
    next: usize,
}
impl Replay {
    pub(super) fn invalidate(&mut self, member: Member) {
        if !matches!(
            member,
            Member::Shader(_)
                | Member::Layout
                | Member::Float(..)
                | Member::Int(..)
                | Member::Bool(..)
        ) {
            self.clear()
        }
    }
    pub(super) fn clear(&mut self) {
        self.slots = Default::default()
    }
    pub(super) fn find(&self, key: BoundDraw) -> Option<(&Record, Range<u32>)> {
        self.slots.iter().flatten().find_map(|v| {
            let range = if v.key == key {
                v.range.clone()
            } else if let Some(limit) = v.vertex_limit {
                if key.index.is_some()
                    || (key.layout, key.primitive, key.shaders)
                        != (v.key.layout, v.key.primitive, v.key.shaders)
                {
                    return None;
                }
                let (_, n) = key.primitive.shape(key.count).ok()?;
                let end = key.first.checked_add(n)?;
                if u64::from(end) > limit {
                    return None;
                }
                key.first..end
            } else {
                return None;
            };
            v.buffers
                .iter()
                .all(|(buf, version)| buf.matches(version))
                .then_some((v.as_ref(), range))
        })
    }
    pub(super) fn remember(&mut self, value: Record) {
        let pos = self
            .slots
            .iter()
            .position(|old| old.as_ref().is_some_and(|r| r.key == value.key))
            .unwrap_or(self.next);
        self.slots[pos] = Some(Rc::new(value));
        self.next = 1 - pos;
    }
}
pub(super) struct Record {
    key: BoundDraw,
    vertex_limit: Option<u64>,
    buffers: Vec<(Buffer, Rc<[u8]>)>,
    colors: Vec<Option<g::Image>>,
    depth: Option<g::Image>,
    shader: Rc<PipelineShader>,
    fixed: Option<Rc<FixedUniforms>>,
    streams: Vec<gpu::Stream>,
    indices: Option<gpu::Elements>,
    textures: Vec<gpu::Samples>,
    primitive: gpu::Assembly,
    range: Range<u32>,
    base_vertex: i32,
    instances: u32,
    points: Option<gpu::PointSize>,
    raster: gpu::Raster,
    viewport: Option<gpu::Viewport>,
    scissor: Option<g::Rect>,
    stencil_reference: u32,
    blend_constant: Option<u32>,
}
impl Record {
    pub(super) fn capture(key: BoundDraw, state: &State, d: &gpu::Draw) -> Option<Self> {
        if d.shader.textures().iter().any(|s| {
            let slot = s.register as usize
                + usize::from(s.stage == crate::shaders::ShaderStage::Vertex) * 16;
            state
                .textures
                .get(slot)
                .and_then(Option::as_ref)
                .is_some_and(|t| matches!(t, TextureBinding::Color(t) if t.levels[0][0].image.format() == g::PixelFormat::Index8))
        }) {
            return None;
        }
        let mut buffers = Vec::with_capacity(d.streams.len() + usize::from(key.index.is_some()));
        for s in d.streams {
            let b = &state.streams[s.slot as usize].as_ref()?.buffer;
            buffers.push((b.retained(), b.snapshot().ok()?))
        }
        for module_slot in d.shader.textures() {
            let i = usize::from(module_slot.register)
                + if module_slot.stage == crate::shaders::ShaderStage::Vertex {
                    16
                } else {
                    0
                };
            if let Some(TextureBinding::Mono(m)) = &state.textures[i] {
                buffers.push((m.backing.retained(), m.backing.snapshot().ok()?));
            }
        }
        if key.index.is_some() {
            let b = &state.indices.as_ref()?.0;
            buffers.push((b.retained(), b.snapshot().ok()?))
        }
        let vertex_limit = if key.index.is_none()
            && key.primitive != Primitive::TriangleFan
            && d.streams
                .iter()
                .all(|s| state.frequency[s.slot as usize] == 1)
        {
            let layout = state.layout.as_ref()?.layout();
            d.streams
                .iter()
                .map(|s| {
                    let extent = layout.stride(s.slot as u8);
                    let available = (s.data.len() as u64).saturating_sub(u64::from(s.byte_offset));
                    if available < u64::from(extent) {
                        0
                    } else if s.stride == 0 {
                        u64::MAX
                    } else {
                        1 + (available - u64::from(extent)) / u64::from(s.stride)
                    }
                })
                .min()
        } else {
            None
        };
        Some(Self {
            key,
            vertex_limit,
            buffers,
            colors: d.colors.to_vec(),
            depth: d.depth.cloned(),
            shader: d.shader.clone(),
            fixed: d.fixed.cloned(),
            streams: d.streams.to_vec(),
            indices: d.indices.cloned(),
            textures: d.textures.to_vec(),
            primitive: d.primitive,
            range: d.range.clone(),
            base_vertex: d.base_vertex,
            instances: d.instances,
            points: d.points,
            raster: d.raster.clone(),
            viewport: d.viewport,
            scissor: d.scissor,
            stencil_reference: d.stencil_reference,
            blend_constant: d.blend_constant,
        })
    }
    pub(super) fn submit(
        &self,
        state: &State,
        range: Range<u32>,
        b: &mut impl gpu::Backend,
    ) -> Result<()> {
        if self
            .colors
            .iter()
            .flatten()
            .chain(self.depth.iter())
            .chain(self.textures.iter().flat_map(|t| &t.images))
            .any(g::Image::leased)
        {
            return Err(Error::INVALID_CALL);
        }
        b.draw(&gpu::Draw {
            colors: &self.colors,
            depth: self.depth.as_ref(),
            shader: &self.shader,
            fixed: self.fixed.as_ref(),
            registers: [&state.banks[0], &state.banks[1]],
            streams: &self.streams,
            indices: self.indices.as_ref(),
            primitive: self.primitive,
            range,
            base_vertex: self.base_vertex,
            instances: self.instances,
            points: self.points,
            textures: &self.textures,
            raster: self.raster.clone(),
            viewport: self.viewport,
            scissor: self.scissor,
            stencil_reference: self.stencil_reference,
            blend_constant: self.blend_constant,
        })?;
        Ok(())
    }
}
