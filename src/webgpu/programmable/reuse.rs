use super::{Command, Draw};
use crate::{
    graphics::programmable::{Assembly, Elements, PreparedDraw, Raster, Stream},
    shaders::{PipelineShader, ShaderUniforms},
};
use std::{
    ops::Range,
    rc::{Rc, Weak},
};

/// One fully checked untextured binding set in the current pass. The retained snapshots
/// distinguish renamed buffers and constants even when allocator addresses are recycled.
pub(super) struct Reuse {
    pub command: usize,
    pub prepared: Weak<PreparedDraw>,
    shader: Rc<PipelineShader>,
    banks: [Rc<ShaderUniforms>; 2],
    fixed: Option<Rc<crate::graphics::programmable::FixedBindings>>,
    raster: Raster,
    assembly: Assembly,
    streams: Vec<Stream>,
    indices: Option<Elements>,
    vertices: u64,
    resident: bool,
}
impl Reuse {
    pub fn new(draw: &Draw, command: usize, resident: bool) -> Self {
        let vertices = draw
            .shader
            .inputs()
            .iter()
            .filter_map(|a| {
                let s = draw
                    .streams
                    .iter()
                    .find(|s| s.slot == u32::from(a.field.stream))
                    .unwrap();
                if s.per_instance || s.stride == 0 {
                    return None;
                }
                let first_end = u64::from(s.byte_offset)
                    + u64::from(a.field.offset)
                    + u64::from(a.field.format.bytes());
                Some((s.data.size() as u64 - first_end) / u64::from(s.stride) + 1)
            })
            .min()
            .unwrap_or(u64::MAX);
        Self {
            command,
            prepared: Weak::new(),
            shader: draw.shader.clone(),
            banks: draw.registers.map(Rc::clone),
            fixed: draw.fixed.cloned(),
            raster: draw.raster.clone(),
            assembly: draw.primitive,
            streams: draw.streams.to_vec(),
            indices: draw.indices.cloned(),
            vertices,
            resident,
        }
    }
    pub fn matches_prepared(
        &self,
        prepared: &Rc<PreparedDraw>,
        registers: [&Rc<ShaderUniforms>; 2],
        range: &Range<u32>,
        original: &Command,
    ) -> bool {
        std::ptr::eq(self.prepared.as_ptr(), Rc::as_ptr(prepared))
            && Rc::ptr_eq(&self.banks[0], registers[0])
            && Rc::ptr_eq(&self.banks[1], registers[1])
            && self.covers(range, original)
    }
    fn covers(&self, range: &Range<u32>, original: &Command) -> bool {
        if range.is_empty() {
            return false;
        }
        if self.indices.is_some() {
            return *range == original.range;
        }
        u64::from(range.end) <= self.vertices
            && (self.resident
                || (range.start >= original.range.start && range.end <= original.range.end))
    }
    pub fn matches(&self, draw: &Draw, original: &Command) -> bool {
        if !self.covers(&draw.range, original)
            || !Rc::ptr_eq(&self.shader, draw.shader)
            || self.assembly != draw.primitive
            || self.raster != draw.raster
            || original.instances != draw.instances
            || original.base_vertex != draw.base_vertex
            || original.stencil != draw.stencil_reference
            || original.blend_constant != draw.blend_constant
        {
            return false;
        }
        let same_indices = match (&self.indices, draw.indices) {
            (None, None) => true,
            (Some(old), Some(new)) => {
                old.format == new.format
                    && old.byte_offset == new.byte_offset
                    && old
                        .data
                        .host()
                        .zip(new.data.host())
                        .is_some_and(|(a, b)| Rc::ptr_eq(a, b))
            }
            _ => false,
        };
        same_indices
            && self.streams.len() == draw.streams.len()
            && self.streams.iter().zip(draw.streams).all(|(a, b)| {
                a.slot == b.slot
                    && a.stride == b.stride
                    && a.byte_offset == b.byte_offset
                    && a.per_instance == b.per_instance
                    && a.data
                        .host()
                        .zip(b.data.host())
                        .is_some_and(|(a, b)| Rc::ptr_eq(a, b))
            })
            && self
                .banks
                .iter()
                .zip(draw.registers)
                .all(|(a, b)| Rc::ptr_eq(a, b))
            && match (&self.fixed, draw.fixed) {
                (None, None) => true,
                (Some(a), Some(b)) => Rc::ptr_eq(a, b),
                _ => false,
            }
    }
}
