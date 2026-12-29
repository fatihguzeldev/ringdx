use super::{
    draw::{Geometry, IndexedRange, Primitive},
    state::{Member, State},
    *,
};
use crate::graphics::{self as g, programmable as gpu};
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
fn bindings(
    layout: Option<&Declaration>,
    shaders: &[Option<Shader>; 2],
) -> Option<(u64, [u64; 2])> {
    Some((
        layout?.id(),
        shaders.each_ref().map(|s| s.as_ref().map_or(0, Shader::id)),
    ))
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
        let (layout, shaders) = bindings(state.layout.as_ref(), &state.shaders)?;
        Some(Self {
            primitive,
            count,
            first: *first,
            index: *index,
            layout,
            shaders,
        })
    }
}
#[derive(Clone)]
struct Slot {
    record: Rc<Record>,
    bound: bool,
}
#[derive(Clone, Default)]
pub(super) struct Replay {
    // Two adjacent variants cover alternating fixed/programmable stages without retaining unbounded logical resources.
    slots: [Option<Slot>; 2],
    next: usize,
}
impl Replay {
    pub(super) fn bind(&mut self, layout: Option<&Declaration>, shaders: &[Option<Shader>; 2]) {
        let current = bindings(layout, shaders);
        for slot in self.slots.iter_mut().flatten() {
            let key = &slot.record.key;
            slot.bound = Some((key.layout, key.shaders)) == current;
        }
    }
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
    pub(super) fn find(
        &self,
        kind: Primitive,
        count: u32,
        source: &Geometry,
    ) -> Option<(&Record, Range<u32>)> {
        let Geometry::Bound { first, index } = *source else {
            return None;
        };
        if count == 0 {
            return None;
        }
        self.slots.iter().flatten().find_map(|slot| {
            let v = &slot.record;
            if !slot.bound || v.key.primitive != kind {
                return None;
            }
            let range = if let Some(limit) = v.vertex_limit {
                if index.is_some() {
                    return None;
                }
                let n = if count == v.key.count {
                    v.range.end - v.range.start
                } else {
                    kind.shape(count).ok()?.1
                };
                let end = first.checked_add(n)?;
                if u64::from(end) > limit {
                    return None;
                }
                first..end
            } else if (first, count, index) == (v.key.first, v.key.count, v.key.index) {
                v.range.clone()
            } else {
                return None;
            };
            if v.managed_lods
                .iter()
                .any(|(texture, level)| texture.lod() != *level)
            {
                return None;
            }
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
            .position(|old| old.as_ref().is_some_and(|s| s.record.key == value.key))
            .unwrap_or(self.next);
        self.slots[pos] = Some(Slot {
            record: Rc::new(value),
            bound: true,
        });
        self.next = 1 - pos;
    }
}
pub(super) struct Record {
    key: BoundDraw,
    vertex_limit: Option<u64>,
    buffers: Vec<(Buffer, Rc<[u8]>)>,
    managed_lods: Vec<(Texture, u32)>,
    leased_images: Vec<g::Image>,
    prepared: Rc<gpu::PreparedDraw>,
    range: Range<u32>,
}
impl Record {
    pub(super) fn capture(key: BoundDraw, state: &State, d: &gpu::Draw) -> Option<Self> {
        let mut buffers = Vec::with_capacity(d.streams.len() + usize::from(key.index.is_some()));
        for s in d.streams {
            let b = &state.streams[s.slot as usize].as_ref()?.buffer;
            buffers.push((b.retained(), b.snapshot().ok()?))
        }
        let mut managed_lods = Vec::new();
        let mut leased_images: Vec<_> = d.colors.iter().flatten().chain(d.depth).cloned().collect();
        for (module_slot, samples) in d.shader.textures().iter().zip(d.textures) {
            let i = usize::from(module_slot.register)
                + if module_slot.stage == crate::shaders::ShaderStage::Vertex {
                    16
                } else {
                    0
                };
            match &state.textures[i] {
                Some(TextureBinding::Mono(m)) => {
                    buffers.push((m.backing.retained(), m.backing.snapshot().ok()?))
                }
                Some(TextureBinding::Color(t)) => {
                    if t.levels[0][0].image.format() == g::PixelFormat::Index8 {
                        return None;
                    }
                    if t.pool() == Pool::Managed && t.level_count() > 1 {
                        managed_lods.push((t.reference(false), t.lod()));
                    }
                    leased_images.extend(t.levels.iter().flatten().map(|s| s.image.clone()));
                    continue;
                }
                None => (),
            }
            leased_images.extend_from_slice(&samples.images);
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
                    let available = (s.data.size() as u64).saturating_sub(u64::from(s.byte_offset));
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
            managed_lods,
            leased_images,
            prepared: Rc::new(gpu::PreparedDraw::capture(d)),
            range: d.range.clone(),
        })
    }
    pub(super) fn submit(
        &self,
        state: &State,
        range: Range<u32>,
        b: &mut impl gpu::Backend,
    ) -> Result<()> {
        if self.leased_images.iter().any(g::Image::leased) {
            return Err(Error::INVALID_CALL);
        }
        b.draw_prepared(&self.prepared, range, [&state.banks[0], &state.banks[1]])?;
        Ok(())
    }
}
