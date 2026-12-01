use super::{Command, Draw};
use crate::{
    graphics::programmable::{Assembly, Elements, Raster, Stream},
    shaders::{PipelineShader, ShaderUniforms},
};
use std::rc::Rc;

/// One fully checked untextured binding set in the current pass. The retained snapshots
/// distinguish renamed buffers and constants even when allocator addresses are recycled.
pub(super) struct Reuse {
    pub command: usize,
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
                Some((s.data.len() as u64 - first_end) / u64::from(s.stride) + 1)
            })
            .min()
            .unwrap_or(u64::MAX);
        Self {
            command,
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
    pub fn matches(&self, draw: &Draw, original: &Command) -> bool {
        if draw.range.end < draw.range.start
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
        let range_ok = match (&self.indices, draw.indices) {
            (None, None) => {
                u64::from(draw.range.end) <= self.vertices
                    && (self.resident
                        || (draw.range.start >= original.range.start
                            && draw.range.end <= original.range.end))
            }
            (Some(old), Some(new)) => {
                old.format == new.format
                    && old.byte_offset == new.byte_offset
                    && Rc::ptr_eq(&old.data, &new.data)
                    && original.range == draw.range
            }
            _ => false,
        };
        range_ok
            && self.streams.len() == draw.streams.len()
            && self.streams.iter().zip(draw.streams).all(|(a, b)| {
                a.slot == b.slot
                    && a.stride == b.stride
                    && a.byte_offset == b.byte_offset
                    && a.per_instance == b.per_instance
                    && Rc::ptr_eq(&a.data, &b.data)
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
