use super::{
    ContextMethod, Error, Host, Interface, Object, POINTER, Process, Result, Value, Write,
    memory::{self, Arguments},
};
use crate::{
    direct3d11::{Buffer, DeferredContext, ImmediateContext},
    graphics::{
        SignedRect,
        modern::{RASTER_REGION_SLOTS, Viewport},
    },
    shaders::ShaderStage,
};

const RASTER_REGION_BYTES: usize = RASTER_REGION_SLOTS * 24;

#[derive(Clone, Copy)]
enum Stage {
    Vertex,
    Pixel,
    Geometry,
    Hull,
    Domain,
    Compute,
}

impl Stage {
    fn set(self, context: &Object, slot: u32, buffer: Option<&Buffer>) -> Result<()> {
        macro_rules! call {
            ($method:ident($($arg:expr),*)) => {
                match context {
                    Object::Immediate(ctx) => ctx.$method($($arg),*),
                    Object::Deferred(ctx) => ctx.borrow_mut().$method($($arg),*),
                    _ => unreachable!(),
                }
            };
        }
        match self {
            Self::Vertex => call!(set_constant_buffer(ShaderStage::Vertex, slot, buffer)),
            Self::Pixel => call!(set_constant_buffer(ShaderStage::Pixel, slot, buffer)),
            Self::Geometry => call!(set_geometry_constant_buffer(slot, buffer)),
            Self::Hull => call!(set_hull_constant_buffer(slot, buffer)),
            Self::Domain => call!(set_domain_constant_buffer(slot, buffer)),
            Self::Compute => call!(set_compute_constant_buffer(slot, buffer)),
        }
    }

    fn get(self, context: &ImmediateContext, slot: u32) -> Option<Buffer> {
        match self {
            Self::Vertex => context.constant_buffer(ShaderStage::Vertex, slot),
            Self::Pixel => context.constant_buffer(ShaderStage::Pixel, slot),
            Self::Geometry => context.geometry_constant_buffer(slot),
            Self::Hull => context.hull_constant_buffer(slot),
            Self::Domain => context.domain_constant_buffer(slot),
            Self::Compute => context.compute_constant_buffer(slot),
        }
    }
}

impl Process {
    pub(super) fn constant_buffers(
        &mut self,
        host: &mut impl Host,
        context: &Object,
        method: ContextMethod,
        args: Arguments<'_>,
    ) -> Result<u64> {
        use ContextMethod::*;
        use Stage::*;
        let (stage, set) = match method {
            VSSetConstantBuffers => (Vertex, true),
            PSSetConstantBuffers => (Pixel, true),
            GSSetConstantBuffers => (Geometry, true),
            HSSetConstantBuffers => (Hull, true),
            DSSetConstantBuffers => (Domain, true),
            CSSetConstantBuffers => (Compute, true),
            VSGetConstantBuffers => (Vertex, false),
            PSGetConstantBuffers => (Pixel, false),
            GSGetConstantBuffers => (Geometry, false),
            HSGetConstantBuffers => (Hull, false),
            DSGetConstantBuffers => (Domain, false),
            CSGetConstantBuffers => (Compute, false),
            _ => unreachable!(),
        };
        args.count(3)?;
        let start = args.u32(0);
        let count = args.u32(1) as usize;
        let end = start
            .checked_add(count as u32)
            .ok_or(Error::INVALID_ARGUMENT)?;
        if end > 14 {
            return Err(Error::INVALID_ARGUMENT);
        }
        if count == 0 {
            return Ok(0);
        }
        let pointer = memory::pointer_bytes(host);
        memory::span(host, args[2], pointer * count)?;
        if set {
            let mut buffers: [Option<Buffer>; 14] = Default::default();
            let device = immediate_view(context).device();
            for (index, slot) in buffers[..count].iter_mut().enumerate() {
                let address = memory::pointer(host, args[2] + (pointer * index) as u64)?;
                let buffer = self.buffer(host, address)?;
                if buffer.as_ref().is_some_and(|buffer| {
                    !buffer.device().same_object(&device)
                        || !buffer
                            .desc()
                            .bind
                            .contains(crate::direct3d11::BufferBind::CONSTANT)
                }) {
                    return Err(Error::INVALID_ARGUMENT);
                }
                *slot = buffer;
            }
            for (slot, buffer) in (start..end).zip(&buffers[..count]) {
                stage.set(context, slot, buffer.as_ref())?;
            }
            return Ok(0);
        }
        let context = immediate_view(context);
        let entries = (start..end).map(|slot| {
            let address = args[2] + (pointer * (slot - start) as usize) as u64;
            (
                address,
                stage.get(&context, slot).map(Object::Buffer),
                Interface::Buffer,
            )
        });
        self.output_array(host, entries)
    }

    pub(super) fn output_array(
        &mut self,
        host: &mut impl Host,
        objects: impl IntoIterator<Item = (u64, Option<Object>, Interface)>,
    ) -> Result<u64> {
        self.output_array_with(host, objects, [])
    }

    pub(super) fn output_array_with<'a>(
        &mut self,
        host: &mut impl Host,
        objects: impl IntoIterator<Item = (u64, Option<Object>, Interface)>,
        values: impl IntoIterator<Item = Write<'a>>,
    ) -> Result<u64> {
        let iterator = objects.into_iter();
        let values = values.into_iter();
        let mut writes = Vec::new();
        writes
            .try_reserve(iterator.size_hint().0.saturating_add(values.size_hint().0))
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        let pointer = memory::pointer_bytes(host);
        for (address, object, interface) in iterator {
            let reference = match memory::span(host, address, pointer).and_then(|_| {
                object
                    .map(|object| self.export(object, interface))
                    .transpose()
            }) {
                Ok(reference) => reference,
                Err(error) => {
                    for write in writes {
                        if let Write {
                            value: Value::Interface(Some(reference)),
                            ..
                        } = write
                        {
                            self.release(reference)?;
                        }
                    }
                    return Err(error);
                }
            };
            writes.push(Write {
                address,
                value: Value::Interface(reference),
            });
        }
        writes.extend(values);
        self.publish(host, &writes)?;
        Ok(0)
    }

    pub(super) fn ia_get_index_buffer(
        &mut self,
        host: &mut impl Host,
        context: &Object,
        args: Arguments<'_>,
    ) -> Result<u64> {
        args.count(3)?;
        let state = immediate_view(context).index_buffer();
        let format = state
            .as_ref()
            .map_or(0u32, |(_, width, _)| match width {
                crate::graphics::programmable::IndexWidth::U16 => 57,
                crate::graphics::programmable::IndexWidth::U32 => 42,
            })
            .to_le_bytes();
        let offset = state
            .as_ref()
            .map_or(0, |(_, _, offset)| *offset)
            .to_le_bytes();
        let mut writes = Vec::with_capacity(3);
        for (address, bytes) in [(args[1], &format), (args[2], &offset)] {
            if address != 0 {
                memory::span(host, address, 4)?;
                writes.push(Write {
                    address,
                    value: Value::Bytes(bytes),
                });
            }
        }
        if args[0] != 0 {
            memory::span(host, args[0], memory::pointer_bytes(host))?;
            let buffer = state
                .map(|(buffer, _, _)| self.export(Object::Buffer(buffer), Interface::Buffer))
                .transpose()?;
            writes.push(Write {
                address: args[0],
                value: Value::Interface(buffer),
            });
        }
        self.publish(host, &writes)?;
        Ok(0)
    }

    pub(super) fn ia_get_vertex_buffers(
        &mut self,
        host: &mut impl Host,
        context: &Object,
        args: Arguments<'_>,
    ) -> Result<u64> {
        args.count(5)?;
        let context = immediate_view(context);
        let slots = context
            .device()
            .feature_level()
            .map_or(32, |level| level.minimum_limits().streams);
        let start = args.u32(0);
        let count = args.u32(1);
        let end = start
            .checked_add(count)
            .filter(|&end| end <= slots)
            .ok_or(Error::INVALID_ARGUMENT)?;
        if count == 0 {
            return Ok(0);
        }
        let pointer = memory::pointer_bytes(host);
        for (address, width) in [(args[2], pointer), (args[3], 4), (args[4], 4)] {
            if address != 0 {
                memory::span(host, address, count as usize * width)?;
            }
        }
        let mut objects = Vec::with_capacity(if args[2] != 0 { count as usize } else { 0 });
        let mut strides = [0u8; 32 * 4];
        let mut offsets = [0u8; 32 * 4];
        for (index, slot) in (start..end).enumerate() {
            let current = context.vertex_buffer(slot);
            if let Some((_, stride, offset)) = &current {
                strides[index * 4..index * 4 + 4].copy_from_slice(&stride.to_le_bytes());
                offsets[index * 4..index * 4 + 4].copy_from_slice(&offset.to_le_bytes());
            }
            if args[2] != 0 {
                objects.push((
                    args[2] + (index * pointer) as u64,
                    current.map(|(buffer, _, _)| Object::Buffer(buffer)),
                    Interface::Buffer,
                ));
            }
        }
        let size = count as usize * 4;
        let values = [(args[3], &strides[..size]), (args[4], &offsets[..size])]
            .into_iter()
            .filter_map(|(address, bytes)| {
                (address != 0).then_some(Write {
                    address,
                    value: Value::Bytes(bytes),
                })
            });
        self.output_array_with(host, objects, values)
    }

    pub(super) fn viewport_state(
        &self,
        host: &mut impl Host,
        context: &Object,
        method: ContextMethod,
        args: Arguments<'_>,
    ) -> Result<u64> {
        args.count(2)?;
        match method {
            ContextMethod::RSSetViewports => {
                let (values, len) = read_raster_array::<6, _>(host, args, |words| {
                    let [x, y, width, height, near, far] = words.map(f32::from_bits);
                    Viewport {
                        x,
                        y,
                        width,
                        height,
                        near,
                        far,
                    }
                })?;
                let values = &values[..len];
                immediate_or_deferred(
                    context,
                    |ctx| ctx.set_viewports(values),
                    |ctx| ctx.set_viewports(values),
                )
            }
            ContextMethod::RSSetScissorRects => {
                let (values, len) = read_raster_array::<4, _>(host, args, |words| {
                    let [left, top, right, bottom] = words.map(|coord| coord as i32);
                    SignedRect::new(left, top, right, bottom)
                })?;
                let values = &values[..len];
                immediate_or_deferred(
                    context,
                    |ctx| ctx.set_scissor_rects(values),
                    |ctx| ctx.set_scissor_rects(values),
                )
            }
            ContextMethod::RSGetViewports => write_raster_array(
                host,
                args,
                &immediate_view(context).viewports(),
                |viewport| viewport.bits(),
            ),
            ContextMethod::RSGetScissorRects => write_raster_array(
                host,
                args,
                &immediate_view(context).scissor_rects(),
                |rect| [rect.left, rect.top, rect.right, rect.bottom].map(|coord| coord as u32),
            ),
            _ => unreachable!(),
        }?;
        Ok(0)
    }

    pub(super) fn set_stream_output(
        &mut self,
        host: &impl Host,
        context: &Object,
        args: Arguments<'_>,
    ) -> Result<u64> {
        args.count(3)?;
        let count = args.u32(0) as usize;
        if count > 4 {
            return Err(Error::INVALID_ARGUMENT);
        }
        let mut buffers: [Option<Buffer>; 4] = Default::default();
        let mut offsets = [0u32; 4];
        let pointer = memory::pointer_bytes(host);
        let legacy = self.d3d10_projection;
        let input_count = if legacy && args[1] == 0 { 0 } else { count };
        for index in 0..input_count {
            let offset = (index * pointer) as u64;
            let address = memory::pointer(host, args[1].checked_add(offset).ok_or(POINTER)?)?;
            buffers[index] = self.buffer(host, address)?;
            if args[2] != 0 || !legacy {
                offsets[index] = u32::from_le_bytes(memory::read(
                    host,
                    args[2].checked_add((index * 4) as u64).ok_or(POINTER)?,
                )?);
            }
        }
        let targets: [Option<crate::direct3d11::StreamOutputTarget<'_>>; 4] =
            std::array::from_fn(|slot| {
                buffers[slot]
                    .as_ref()
                    .map(|buffer| crate::direct3d11::StreamOutputTarget {
                        buffer,
                        offset: offsets[slot],
                    })
            });
        immediate_or_deferred(
            context,
            |ctx| ctx.set_stream_output_targets(&targets[..count]),
            |ctx| ctx.set_stream_output_targets(&targets[..count]),
        )?;
        if legacy {
            let device = immediate_view(context).device();
            device
                .2
                .d3d10
                .as_ref()
                .unwrap()
                .stream_output_offsets
                .set(offsets);
        }
        Ok(0)
    }

    pub(super) fn get_stream_output(
        &mut self,
        host: &mut impl Host,
        context: &Object,
        args: Arguments<'_>,
    ) -> Result<u64> {
        args.count(2)?;
        let count = args.u32(0) as usize;
        if count > 4 {
            return Err(Error::INVALID_ARGUMENT);
        }
        if count == 0 || args[1] == 0 {
            return Ok(0);
        }
        let pointer = memory::pointer_bytes(host);
        memory::span(host, args[1], count * pointer)?;
        let targets = immediate_view(context).stream_output_targets();
        self.output_array(
            host,
            targets
                .into_iter()
                .take(count)
                .enumerate()
                .map(|(index, target)| {
                    (
                        args[1] + (index * pointer) as u64,
                        target.map(Object::Buffer),
                        Interface::Buffer,
                    )
                }),
        )
    }
}

fn read_raster_array<const WORDS: usize, T: Copy>(
    host: &impl Host,
    args: Arguments<'_>,
    decode: impl Fn([u32; WORDS]) -> T,
) -> Result<([T; RASTER_REGION_SLOTS], usize)> {
    let count = args.u32(0) as usize;
    if count > RASTER_REGION_SLOTS {
        return Err(Error::INVALID_ARGUMENT);
    }
    let mut records = [decode([0; WORDS]); RASTER_REGION_SLOTS];
    if count != 0 {
        let mut bytes = [0; RASTER_REGION_BYTES];
        let bytes = &mut bytes[..count * WORDS * 4];
        memory::span(host, args[1], bytes.len())?;
        host.read(args[1], bytes)?;
        for (target, record) in records.iter_mut().zip(bytes.chunks_exact(WORDS * 4)) {
            *target = decode(std::array::from_fn(|word| memory::at_u32(record, word * 4)));
        }
    }
    Ok((records, count))
}

fn write_raster_array<const WORDS: usize, T>(
    host: &mut impl Host,
    args: Arguments<'_>,
    records: &[T],
    encode: impl Fn(&T) -> [u32; WORDS],
) -> Result<()> {
    let count = (records.len() as u32).to_le_bytes();
    let capacity = if args[1] == 0 {
        0
    } else {
        u32::from_le_bytes(memory::read(host, args[0])?) as usize
    };
    if capacity > RASTER_REGION_SLOTS {
        return Err(Error::INVALID_ARGUMENT);
    }
    memory::span(host, args[0], count.len())?;
    let count = Write {
        address: args[0],
        value: Value::Bytes(&count),
    };
    if capacity == 0 {
        return host.publish(&[count]);
    }
    let mut bytes = [0; RASTER_REGION_BYTES];
    let bytes = &mut bytes[..capacity * WORDS * 4];
    memory::span(host, args[1], bytes.len())?;
    let words = records.iter().flat_map(encode);
    for (bytes, word) in bytes.chunks_exact_mut(4).zip(words) {
        bytes.copy_from_slice(&word.to_le_bytes());
    }
    host.publish(&[
        count,
        Write {
            address: args[1],
            value: Value::Bytes(bytes),
        },
    ])
}

pub(super) fn immediate_view(context: &Object) -> ImmediateContext {
    match context {
        Object::Immediate(ctx) => ctx.clone(),
        Object::Deferred(ctx) => ctx.borrow().state_context().clone(),
        _ => unreachable!(),
    }
}

fn immediate_or_deferred<T>(
    context: &Object,
    immediate: impl FnOnce(&ImmediateContext) -> T,
    deferred: impl FnOnce(&mut DeferredContext) -> T,
) -> T {
    match context {
        Object::Immediate(context) => immediate(context),
        Object::Deferred(context) => deferred(&mut context.borrow_mut()),
        _ => unreachable!(),
    }
}
