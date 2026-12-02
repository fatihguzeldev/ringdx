use super::{
    ContextMethod, Error, Host, Interface, Object, POINTER, Process, Result, Value, Write,
    memory::{self, Arguments},
};
use crate::{
    direct3d11::{Buffer, DeferredContext, ImmediateContext},
    shaders::ShaderStage,
};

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
        let iterator = objects.into_iter();
        let mut writes = Vec::new();
        writes
            .try_reserve(iterator.size_hint().0)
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

    pub(super) fn viewport_state(
        &self,
        host: &mut impl Host,
        context: &Object,
        method: ContextMethod,
        args: Arguments<'_>,
    ) -> Result<u64> {
        use crate::graphics::{SignedRect, modern::Viewport};
        args.count(2)?;
        match method {
            ContextMethod::RSSetViewports => {
                let value = match args.u32(0) {
                    0 => None,
                    1 => {
                        let bytes = memory::read::<24>(host, args[1])?;
                        let float = |index| f32::from_bits(memory::at_u32(&bytes, index));
                        Some(Viewport {
                            x: float(0),
                            y: float(4),
                            width: float(8),
                            height: float(12),
                            near: float(16),
                            far: float(20),
                        })
                    }
                    _ => return Err(Error::UNSUPPORTED),
                };
                immediate_or_deferred(
                    context,
                    |ctx| ctx.set_viewport(value),
                    |ctx| ctx.set_viewport(value),
                )?;
            }
            ContextMethod::RSSetScissorRects => {
                let value = match args.u32(0) {
                    0 => None,
                    1 => {
                        let bytes = memory::read::<16>(host, args[1])?;
                        let coord = |index| memory::at_u32(&bytes, index) as i32;
                        Some(SignedRect {
                            left: coord(0),
                            top: coord(4),
                            right: coord(8),
                            bottom: coord(12),
                        })
                    }
                    _ => return Err(Error::UNSUPPORTED),
                };
                immediate_or_deferred(
                    context,
                    |ctx| ctx.set_scissor_rect(value),
                    |ctx| ctx.set_scissor_rect(value),
                )?;
            }
            ContextMethod::RSGetViewports | ContextMethod::RSGetScissorRects => {
                let context = immediate_view(context);
                let buffer = match method {
                    ContextMethod::RSGetViewports => context.viewport().map(|v| {
                        [v.x, v.y, v.width, v.height, v.near, v.far]
                            .map(f32::to_le_bytes)
                            .concat()
                    }),
                    _ => context.scissor_rect().map(|rect| {
                        [rect.left, rect.top, rect.right, rect.bottom]
                            .map(i32::to_le_bytes)
                            .concat()
                    }),
                };
                let count = u32::from(buffer.is_some()).to_le_bytes();
                memory::span(host, args[0], 4)?;
                let mut writes = vec![Write {
                    address: args[0],
                    value: Value::Bytes(&count),
                }];
                if args[1] != 0 {
                    let expected = u32::from_le_bytes(memory::read(host, args[0])?);
                    if expected > 16 {
                        return Err(Error::INVALID_ARGUMENT);
                    }
                    if expected != 0 {
                        let item_size = if method == ContextMethod::RSGetViewports {
                            24
                        } else {
                            16
                        };
                        let length = expected as usize * item_size;
                        memory::span(host, args[1], length)?;
                        let mut bytes = [0; 384];
                        if let Some(buffer) = buffer {
                            bytes[..item_size].copy_from_slice(&buffer);
                        }
                        writes.push(Write {
                            address: args[1],
                            value: Value::Bytes(&bytes[..length]),
                        });
                        host.publish(&writes)?;
                        return Ok(0);
                    }
                }
                host.publish(&writes)?;
            }
            _ => unreachable!(),
        }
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
        for index in 0..count {
            let offset = (index * pointer) as u64;
            let address = memory::pointer(host, args[1].checked_add(offset).ok_or(POINTER)?)?;
            buffers[index] = self.buffer(host, address)?;
            offsets[index] = u32::from_le_bytes(memory::read(
                host,
                args[2].checked_add((index * 4) as u64).ok_or(POINTER)?,
            )?);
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
        Ok(0)
    }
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
