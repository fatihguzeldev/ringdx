//! D3D12_GRAPHICS_PIPELINE_STATE_DESC contains nested pointer-aligned structs.
//! The two guest layouts share every field after each alignment boundary.
use super::{pipeline::bytecode, *};
mod attachments;
mod output;
use crate::graphics::{
    Cull, SignedRect,
    modern::{Adjacency, InputTopology, Viewport},
    programmable::{Assembly, IndexWidth},
};

fn elements(h: &impl Host, p: u64, n: u32) -> Result<Vec<api::Element>> {
    if n > 32 {
        return Err(Error::INVALID_ARGUMENT);
    }
    if n == 0 {
        return Ok(Vec::new());
    }
    let width = memory::pointer_bytes(h);
    let stride = width + 24;
    let raw = memory::read_vec(h, p, n as usize * stride)?;
    let mut elements = Vec::with_capacity(n as usize);
    let mut next = [0u32; 32];
    for record in raw.chunks_exact(stride) {
        let word = |at| memory::at_u32(record, width + at);
        let slot = word(8) as usize;
        if slot >= 32 || word(16) > 1 || word(16) == 0 && word(20) != 0 {
            return Err(Error::INVALID_ARGUMENT);
        }
        let format =
            crate::graphics::modern::vertex_format_for_dxgi(word(4)).ok_or(Error::UNSUPPORTED)?;
        let offset = if word(12) == u32::MAX {
            next[slot]
                .checked_next_multiple_of(format.bytes().min(4))
                .ok_or(Error::INVALID_ARGUMENT)?
        } else {
            word(12)
        };
        next[slot] = offset
            .checked_add(format.bytes())
            .ok_or(Error::INVALID_ARGUMENT)?;
        let name = memory::at_pointer(h, record, 0);
        elements.push(api::Element {
            semantic: super::super::shaders::string(h, name)?,
            index: word(0),
            slot: word(8),
            instance_step: (word(16) != 0).then(|| word(20)),
            format,
            offset,
        });
    }
    Ok(elements)
}

pub(super) struct Layout {
    pub blend: usize,
    pub raster: usize,
    pub depth: usize,
    pub layout: usize,
    pub strip_cut: usize,
    pub cache: usize,
    pub len: usize,
}

impl Layout {
    pub fn new(width: usize) -> Self {
        let blend = if width == 8 { 120 } else { 64 };
        let raster = blend + 328 + 4;
        let depth = raster + 44;
        let layout = (depth + 52usize).next_multiple_of(width);
        let strip_cut = layout + width * 2;
        let cache = (strip_cut + 60).next_multiple_of(width);
        let len = (cache + width * 2 + 4).next_multiple_of(width);
        Self {
            blend,
            raster,
            depth,
            layout,
            strip_cut,
            cache,
            len,
        }
    }
}

impl Process {
    pub(super) fn create_graphics12(
        &mut self,
        h: &mut impl Host,
        device: api::Device,
        a: Arguments<'_>,
    ) -> Result<u64> {
        device.check_live()?;
        let width = memory::pointer_bytes(h);
        let raw = memory::read_vec(h, a[0], Layout::new(width).len)?;
        self.graphics_descriptor12(h, device, a, &raw)
    }

    pub(super) fn graphics_descriptor12(
        &mut self,
        h: &mut impl Host,
        device: api::Device,
        a: Arguments<'_>,
        raw: &[u8],
    ) -> Result<u64> {
        let width = memory::pointer_bytes(h);
        let Layout {
            blend,
            raster,
            depth,
            layout,
            strip_cut,
            cache,
            ..
        } = Layout::new(width);
        let word = |at| memory::at_u32(raw, at);
        let ptr = |at| memory::at_pointer(h, raw, at);
        let field = |index| ptr(index * width);
        if word(strip_cut + 56) > 1 || word(strip_cut + 8) > 8 {
            return Err(Error::INVALID_ARGUMENT);
        }
        if ptr(cache + width) != 0 || word(cache + width * 2) != 0 {
            return Err(Error::UNSUPPORTED);
        }
        let topology = match word(strip_cut + 4) {
            1 => InputTopology::Regular(Assembly::Points),
            2 => InputTopology::Regular(Assembly::Lines),
            3 => InputTopology::Regular(Assembly::Triangles),
            4 => InputTopology::Patch(0),
            _ => return Err(Error::UNSUPPORTED),
        };
        let output = output::output(raw, blend, raster, depth, strip_cut)?;
        let elements = elements(h, ptr(layout), word(layout + width))?;
        let vs = bytecode(h, field(1), field(2))?;
        let optional = |index: usize| {
            if field(index + 1) == 0 {
                Ok(Vec::new())
            } else {
                bytecode(h, field(index), field(index + 1))
            }
        };
        let ps = optional(3)?;
        let gs = optional(9)?;
        let hs = optional(7)?;
        let ds = optional(5)?;
        let root = if field(0) == 0 {
            api::root::Signature::parse(&device, &vs)?
        } else {
            self.root12(h, &device, field(0))?
        };
        use crate::shaders::dxbc::{RegisterLink, ResourceStage};
        let mut link = RegisterLink::default();
        let (vs, vs_bindings) = root.shader(&mut link, ResourceStage::Vertex, &vs)?;
        let (ps, ps_bindings) = root.shader(&mut link, ResourceStage::Pixel, &ps)?;
        let (gs, gs_bindings) = root.shader(&mut link, ResourceStage::Geometry, &gs)?;
        let (hs, hs_bindings) = root.shader(&mut link, ResourceStage::Hull, &hs)?;
        let (ds, ds_bindings) = root.shader(&mut link, ResourceStage::Domain, &ds)?;
        let bindings = [
            vs_bindings,
            ps_bindings,
            gs_bindings,
            hs_bindings,
            ds_bindings,
        ];
        let pso = super::super::shaders::with_stream_output(
            h,
            field(11),
            word(12 * width),
            field(13),
            word(14 * width),
            word(14 * width + 4),
            |outputs, strides, rasterized| {
                if outputs.is_empty() && !strides.is_empty() {
                    return Err(Error::INVALID_ARGUMENT);
                }
                Ok(device.linked_graphics_pipeline(
                    api::ShaderSet {
                        vertex: &vs,
                        pixel: &ps,
                        geometry: &gs,
                        hull: &hs,
                        domain: &ds,
                        outputs,
                        strides,
                        rasterized,
                    },
                    topology,
                    &elements,
                    output,
                    bindings.each_ref().map(|b| b.binding_model()),
                )?)
            },
        )?;
        let pipeline = api::root::Pipeline::graphics(root, pso, bindings)?;
        self.publish12(
            h,
            a[1],
            a[2],
            Object::Pipeline(Child::new(device, pipeline)),
        )
    }
}

pub(super) fn record(
    h: &impl Host,
    device: &api::Device,
    list: &mut api::CommandList,
    state: &mut api::root::State,
    slot: u32,
    a: Arguments<'_>,
) -> Result<()> {
    if !matches!(list.kind(), api::QueueType::Direct | api::QueueType::Bundle) {
        return Err(Error::INVALID_ARGUMENT);
    }
    match slot {
        20 => {
            state.topology = match a.u32(0) {
                0 => None,
                1 => Some(InputTopology::Regular(Assembly::Points)),
                2 => Some(InputTopology::Regular(Assembly::Lines)),
                3 => Some(InputTopology::Regular(Assembly::LineStrip)),
                4 => Some(InputTopology::Regular(Assembly::Triangles)),
                5 => Some(InputTopology::Regular(Assembly::TriangleStrip)),
                10 => Some(InputTopology::Adjacency(Adjacency::LineList)),
                11 => Some(InputTopology::Adjacency(Adjacency::LineStrip)),
                12 => Some(InputTopology::Adjacency(Adjacency::TriangleList)),
                13 => Some(InputTopology::Adjacency(Adjacency::TriangleStrip)),
                n @ 33..=64 => Some(InputTopology::Patch((n - 32) as u8)),
                _ => return Err(Error::INVALID_ARGUMENT),
            };
            list.set_topology(state.topology);
        }
        21 | 22 => {
            let count = a.u32(0) as usize;
            if count > crate::graphics::modern::RASTER_REGION_SLOTS {
                return Err(Error::INVALID_ARGUMENT);
            }
            let stride = if slot == 21 { 24 } else { 16 };
            let raw = if count == 0 {
                Vec::new()
            } else {
                memory::read_vec(h, a[1], count * stride)?
            };
            if slot == 21 {
                let views = raw
                    .chunks_exact(stride)
                    .map(|record| {
                        let f = |at| f32::from_bits(memory::at_u32(record, at));
                        Viewport {
                            x: f(0),
                            y: f(4),
                            width: f(8),
                            height: f(12),
                            near: f(16),
                            far: f(20),
                        }
                    })
                    .collect::<Vec<_>>();
                list.set_viewports(&views);
            } else {
                let scissors = raw
                    .chunks_exact(stride)
                    .map(|record| {
                        let i = |at| memory::at_u32(record, at) as i32;
                        SignedRect::new(i(0), i(4), i(8), i(12))
                    })
                    .collect::<Vec<_>>();
                list.set_scissor_rects(&scissors);
            }
        }
        23 => {
            let factor = if a[0] == 0 {
                [1.; 4]
            } else {
                let raw = memory::read::<16>(h, a[0])?;
                std::array::from_fn(|i| f32::from_bits(memory::at_u32(&raw, i * 4)))
            };
            list.set_blend_factor(factor);
        }
        24 => list.set_stencil_reference(a.u32(0)),
        63 => {
            let (samples, pixels, ptr) = (a.u32(0), a.u32(1), a[2]);
            if (samples, pixels, ptr) == (0, 0, 0) {
                list.set_sample_positions(0, 0, &[]);
                return Ok(());
            }
            let count = crate::graphics::modern::SamplePositions::len_for(samples, pixels)
                .ok_or(Error::INVALID_ARGUMENT)?;
            let mut bytes = [0; 32];
            memory::span(h, ptr, count * 2)?;
            h.read(ptr, &mut bytes[..count * 2])?;
            let table: [[i8; 2]; 16] =
                std::array::from_fn(|i| [bytes[2 * i] as i8, bytes[2 * i + 1] as i8]);
            list.set_sample_positions(samples, pixels, &table[..count]);
        }
        45 => {
            let start = a.u32(0);
            let count = a.u32(1);
            if start > 4 || count > 4 - start || list.kind() != api::QueueType::Direct {
                return Err(Error::INVALID_ARGUMENT);
            }
            if count == 0 {
                return Ok(());
            }
            let raw = memory::read_vec(h, a[2], count as usize * 24)?;
            for (slot, view) in (start..).zip(raw.chunks_exact(24)) {
                let word = |at| u64::from_le_bytes(view[at..at + 8].try_into().unwrap());
                if word(0) == 0 && word(8) == 0 && word(16) == 0 {
                    list.unbind_stream_output(slot);
                    continue;
                }
                let size = u32::try_from(word(8)).map_err(|_| Error::INVALID_ARGUMENT)?;
                let (data, offset) = device.buffer_view_at(word(0), size, false)?;
                let (cursor, byte) = device.buffer_view_at(word(16), 4, false)?;
                list.set_stream_output(slot, &data, offset, size, &cursor, byte);
            }
        }
        43 | 44 => {
            let indexed = slot == 43;
            let (start, count, ptr) = if indexed {
                (0, 1, a[0])
            } else {
                (a.u32(0), a.u32(1), a[2])
            };
            if start > 32 || count > 32 - start {
                return Err(Error::INVALID_ARGUMENT);
            }
            if count == 0 {
                return Ok(());
            }
            if ptr == 0 && indexed {
                list.unbind_index_buffer();
                return Ok(());
            }
            let raw = memory::read_vec(h, ptr, count as usize * 16)?;
            for (n, view) in (start..).zip(raw.chunks_exact(16)) {
                let base = u64::from_le_bytes(view[..8].try_into().unwrap());
                let size = memory::at_u32(view, 8);
                if base == 0 && size == 0 {
                    if indexed {
                        list.unbind_index_buffer();
                    } else {
                        list.unbind_vertex_buffer(n);
                    }
                    continue;
                }
                let (buffer, offset) = device.buffer_view_at(base, size, false)?;
                let value = memory::at_u32(view, 12);
                if indexed {
                    let format = match value {
                        42 => IndexWidth::U32,
                        57 => IndexWidth::U16,
                        _ => return Err(Error::INVALID_ARGUMENT),
                    };
                    list.set_index_buffer_view(&buffer, offset, size, format);
                } else {
                    list.set_vertex_buffer_view(n, &buffer, offset, size, value);
                }
            }
        }
        _ => return Err(Error::UNSUPPORTED),
    }
    Ok(())
}
