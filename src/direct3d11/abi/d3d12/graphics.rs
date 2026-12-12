//! D3D12_GRAPHICS_PIPELINE_STATE_DESC contains nested pointer-aligned structs.
//! The two guest layouts share every field after each alignment boundary.
use super::{pipeline::bytecode, *};
mod attachments;
use crate::graphics::{
    Cull, PixelFormat, SignedRect,
    modern::Viewport,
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
    let mut next = 0;
    for record in raw.chunks_exact(stride) {
        let word = |at| memory::at_u32(record, width + at);
        if word(8) != 0 || word(16) != 0 || word(20) != 0 {
            return Err(Error::UNSUPPORTED);
        }
        let format =
            crate::direct3d11::shader::vertex_format_for_dxgi(word(4)).ok_or(Error::UNSUPPORTED)?;
        let offset = if word(12) == u32::MAX { next } else { word(12) };
        next = offset
            .checked_add(format.bytes())
            .ok_or(Error::INVALID_ARGUMENT)?;
        let name = memory::at_pointer(h, record, 0);
        elements.push(api::Element {
            semantic: super::super::shaders::string(h, name)?,
            index: word(0),
            format,
            offset,
        });
    }
    Ok(elements)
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
        let blend = if width == 8 { 120 } else { 64 };
        let raster = blend + 328 + 4;
        let depth = raster + 44;
        let layout = (depth + 52usize).next_multiple_of(width);
        let strip_cut = layout + width * 2;
        let cache = (strip_cut + 60).next_multiple_of(width);
        let len = (cache + width * 2 + 4).next_multiple_of(width);
        let raw = memory::read_vec(h, a[0], len)?;
        let word = |at| memory::at_u32(&raw, at);
        let ptr = |at| memory::at_pointer(h, &raw, at);
        let field = |index| ptr(index * width);
        if word(strip_cut + 56) > 1 || word(strip_cut + 8) > 8 {
            return Err(Error::INVALID_ARGUMENT);
        }
        // Reject unsupported stages, stream output, blending, depth/stencil,
        // multisampling and cached state before reading guest shader payloads.
        if [6, 8, 10].into_iter().any(|i| field(i) != 0)
            || word(12 * width) != 0
            || word(14 * width) != 0
            || [0, 4, 8, 12].into_iter().any(|off| word(blend + off) != 0)
            || word(raster) != 3
            || [12, 16, 20, 28, 32, 36, 40]
                .into_iter()
                .any(|off| word(raster + off) != 0)
            || word(depth) != 0
            || word(depth + 12) != 0
            || word(strip_cut) != 0
            || word(strip_cut + 8) != 1
            || word(strip_cut + 44) != 0
            || word(strip_cut + 48) != 1
            || word(strip_cut + 52) != 0
            || ptr(cache + width) != 0
            || word(cache + width * 2) != 0
        {
            return Err(Error::UNSUPPORTED);
        }
        let format = match word(strip_cut + 12) {
            28 => PixelFormat::Abgr8888,
            87 => PixelFormat::Argb8888,
            _ => return Err(Error::UNSUPPORTED),
        };
        let topology = match word(strip_cut + 4) {
            1 => Assembly::Points,
            2 => Assembly::Lines,
            3 => Assembly::Triangles,
            _ => return Err(Error::UNSUPPORTED),
        };
        let front_ccw = word(raster + 8) != 0;
        let cull = match (word(raster + 4), front_ccw) {
            (1, _) => Cull::None,
            (2, false) | (3, true) => Cull::Clockwise,
            (3, false) | (2, true) => Cull::CounterClockwise,
            _ => return Err(Error::INVALID_ARGUMENT),
        };
        let write_mask = raw[blend + 44];
        if write_mask > 15 {
            return Err(Error::INVALID_ARGUMENT);
        }
        let output = api::OutputState {
            format,
            cull,
            front_ccw,
            write_mask,
            depth_clip: word(raster + 24) != 0,
            sample_mask: word(raster - 4),
        };
        let elements = elements(h, ptr(layout), word(layout + width))?;
        let vs = bytecode(h, field(1), field(2))?;
        let ps = bytecode(h, field(3), field(4))?;
        let root = if field(0) == 0 {
            api::root::Signature::parse(&vs)?
        } else {
            self.root12(h, &device, field(0))?
        };
        let (vs, vs_bindings) = api::root::shader(&vs)?;
        let (ps, ps_bindings) = api::root::shader(&ps)?;
        let pso = device.named_graphics_pipeline(&vs, &ps, topology, &elements, output)?;
        let pipeline = api::root::Pipeline::graphics(root, pso, [vs_bindings, ps_bindings])?;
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
                1 => Some(Assembly::Points),
                2 => Some(Assembly::Lines),
                4 => Some(Assembly::Triangles),
                _ => return Err(Error::UNSUPPORTED),
            }
        }
        21 | 22 if a.u32(0) > 1 => return Err(Error::UNSUPPORTED),
        21 if a.u32(0) == 0 => list.viewport(None),
        22 if a.u32(0) == 0 => list.scissor(None),
        21 => {
            let raw = memory::read::<24>(h, a[1])?;
            let f = |at| f32::from_bits(memory::at_u32(&raw, at));
            list.viewport(Some(Viewport {
                x: f(0),
                y: f(4),
                width: f(8),
                height: f(12),
                near: f(16),
                far: f(20),
            }));
        }
        22 => {
            let raw = memory::read::<16>(h, a[1])?;
            let i = |at| memory::at_u32(&raw, at) as i32;
            list.scissor(Some(SignedRect::new(i(0), i(4), i(8), i(12))));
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
        44 if a.u32(1) == 0 => {}
        44 if a.u32(0) != 0 || a.u32(1) != 1 => return Err(Error::UNSUPPORTED),
        43 | 44 => {
            let address = if slot == 43 { a[0] } else { a[2] };
            if address == 0 {
                list.unbind_input(slot == 43);
                return Ok(());
            }
            let raw = memory::read::<16>(h, address)?;
            let base = u64::from_le_bytes(raw[..8].try_into().unwrap());
            let size = memory::at_u32(&raw, 8);
            if base == 0 && size == 0 {
                list.unbind_input(slot == 43);
                return Ok(());
            }
            let (buffer, offset) = device.buffer_address(base)?;
            // The renderer binds the remaining tail of the allocation.
            if size > buffer.size() - offset {
                return Err(Error::INVALID_ARGUMENT);
            }
            if size < buffer.size() - offset {
                return Err(Error::UNSUPPORTED);
            }
            let value = memory::at_u32(&raw, 12);
            if slot == 43 {
                let format = match value {
                    42 => IndexWidth::U32,
                    57 => IndexWidth::U16,
                    _ => return Err(Error::INVALID_ARGUMENT),
                };
                list.set_index_buffer(&buffer, offset, format);
            } else {
                list.set_vertex_buffer(&buffer, offset, value);
            }
        }
        _ => return Err(Error::UNSUPPORTED),
    }
    Ok(())
}
