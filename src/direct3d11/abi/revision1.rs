use super::{
    ContextMethod, Device, Error, Host, Interface, NOT_IMPLEMENTED, Object, Process, Result, Value,
    Write,
    memory::{self, Arguments},
};
use crate::direct3d11::{
    ConstantStage, ContextInterface, TextureResource, creation::SDK_VERSION,
    revision1::ClearTarget, revision1_discard::DiscardTarget,
};
use crate::graphics::{Renderer, SignedRect};
use std::{cell::RefCell, rc::Rc};

impl Process {
    pub(super) fn device1_call(
        &mut self,
        host: &mut impl Host,
        renderer: &impl Renderer,
        device: Device,
        slot: u32,
        args: Arguments<'_>,
    ) -> Result<u64> {
        match slot {
            43 | 44 => {
                self.versioned_context(host, &device, Interface::DeviceContext1, slot == 44, args)
            }
            45 | 46 => self.create_output_state1(host, &device, slot, args),
            47 => self.create_device_context_state(host, renderer, &device, args),
            _ => Err(NOT_IMPLEMENTED),
        }
    }

    pub(super) fn versioned_context(
        &mut self,
        host: &mut impl Host,
        device: &Device,
        interface: Interface,
        deferred: bool,
        args: Arguments<'_>,
    ) -> Result<u64> {
        let (output, context) = if deferred {
            args.count(2)?;
            if args.u32(0) != 0 {
                return Err(Error::INVALID_ARGUMENT);
            }
            let context = device.create_deferred_context()?;
            if args[1] == 0 {
                return Ok(1);
            }
            (args[1], Object::Deferred(Rc::new(RefCell::new(context))))
        } else {
            args.count(1)?;
            (args[0], Object::Immediate(device.immediate_context()))
        };
        self.output(host, output, context, interface)?;
        Ok(0)
    }

    pub(super) fn context1_call(
        &mut self,
        host: &mut impl Host,
        renderer: &mut impl Renderer,
        context: Object,
        slot: u32,
        args: Arguments<'_>,
    ) -> Result<u64> {
        match slot {
            115 => self.transfer1(
                host,
                renderer,
                &context,
                ContextMethod::CopySubresourceRegion,
                args,
            ),
            116 => self.transfer1(
                host,
                renderer,
                &context,
                ContextMethod::UpdateSubresource,
                args,
            ),
            117 | 118 | 133 => self.discard1(host, renderer, &context, slot, args),
            119..=130 => self.context1_constants(host, &context, slot, args),
            131 => self.swap_device_context_state(host, context, args),
            132 => self.clear_view1(host, renderer, &context, args),
            _ => Err(NOT_IMPLEMENTED),
        }
    }

    fn clear_view1(
        &self,
        host: &impl Host,
        renderer: &mut impl Renderer,
        context: &Object,
        args: Arguments<'_>,
    ) -> Result<u64> {
        args.count(4)?;
        let view = match self.get(host, args[0], Interface::View)? {
            Object::RenderTarget(view) => ClearTarget::Color(view),
            Object::DepthStencil(view) => ClearTarget::Depth(view),
            Object::BufferUav(view) => ClearTarget::Buffer(view),
            Object::TextureUav(view) => ClearTarget::Texture(view),
            _ => return Err(Error::INVALID_ARGUMENT),
        };
        let color: [u8; 16] = memory::read(host, args[1])?;
        let color = std::array::from_fn(|index| f32::from_bits(memory::at_u32(&color, index * 4)));
        let rects = rectangles(host, args[2], args.u32(3))?;
        let state = super::bindings::immediate_view(context);
        state.device().dxgi_device().check_renderer(renderer)?;
        view.validate(&state.device())?;
        match context {
            Object::Immediate(context) => view.clear(context, renderer, color, rects.as_deref())?,
            Object::Deferred(context) => context
                .borrow_mut()
                .clear_versioned_view(view, color, rects)?,
            _ => unreachable!(),
        }
        Ok(0)
    }

    fn discard1(
        &self,
        host: &impl Host,
        renderer: &mut impl Renderer,
        context: &Object,
        slot: u32,
        args: Arguments<'_>,
    ) -> Result<u64> {
        args.count(if slot == 133 { 3 } else { 1 })?;
        let target = if slot == 117 {
            DiscardTarget::Resource(match self.get(host, args[0], Interface::Resource)? {
                Object::Buffer(b) => TextureResource::Buffer(b),
                Object::Texture2D(t) => TextureResource::Texture2D(t),
                Object::Texture3D(t) => TextureResource::Texture3D(t),
                _ => return Err(Error::INVALID_ARGUMENT),
            })
        } else {
            match self.get(host, args[0], Interface::View)? {
                Object::RenderTarget(v) => DiscardTarget::Color(v),
                Object::DepthStencil(v) => DiscardTarget::Depth(v),
                Object::TextureSrv(v) => DiscardTarget::Sampled(v),
                Object::TextureUav(v) => DiscardTarget::Storage(v),
                Object::BufferSrv(v) => {
                    DiscardTarget::buffer(v.resource(), v.elements(), v.typed_format())?
                }
                Object::BufferUav(v) => {
                    DiscardTarget::buffer(v.resource(), v.elements(), v.typed_format())?
                }
                _ => return Err(Error::INVALID_ARGUMENT),
            }
        };
        let rects = if slot == 133 && args.u32(2) != 0 {
            rectangles(host, args[1], args.u32(2))?
        } else {
            None
        };
        let device = super::bindings::immediate_view(context).device();
        device.dxgi_device().check_renderer(renderer)?;
        match context {
            Object::Deferred(ctx) => {
                target.validate(&device)?;
                ctx.borrow_mut().record_discard_hint(target, rects)?;
            }
            Object::Immediate(_) => target.execute(&device, renderer, rects.as_deref())?,
            _ => unreachable!(),
        }
        Ok(0)
    }

    fn context1_constants(
        &mut self,
        host: &mut impl Host,
        context: &Object,
        slot: u32,
        args: Arguments<'_>,
    ) -> Result<u64> {
        use ConstantStage::{Compute, Domain, Geometry, Hull, Pixel, Vertex};
        const STAGES: [ConstantStage; 6] = [Vertex, Hull, Domain, Geometry, Pixel, Compute];
        const SLOTS: usize = crate::direct3d11::context::CONSTANT_SLOTS;
        args.count(5)?;
        let stage = STAGES[((slot - 119) % 6) as usize];
        let start = args.u32(0);
        let count = args.u32(1);
        let end = start
            .checked_add(count)
            .filter(|end| *end <= SLOTS as u32)
            .ok_or(Error::INVALID_ARGUMENT)?;
        if count == 0 {
            return Ok(0);
        }
        let pointer = memory::pointer_bytes(host);
        let state = super::bindings::immediate_view(context);
        if slot <= 124 {
            if (args[3] == 0) != (args[4] == 0) {
                return Err(Error::INVALID_ARGUMENT);
            }
            for (base, stride) in [(args[2], pointer), (args[3], 4), (args[4], 4)] {
                if base != 0 {
                    memory::span(host, base, stride * count as usize)?;
                }
            }
            let mut requested = std::array::from_fn::<_, SLOTS, _>(|_| (None, None));
            for (index, slot) in (start..end).enumerate() {
                let buffer = if args[2] == 0 {
                    None
                } else {
                    self.buffer(
                        host,
                        memory::pointer(host, args[2] + (pointer * index) as u64)?,
                    )?
                };
                let range = if args[3] == 0 {
                    None
                } else {
                    let first =
                        u32::from_le_bytes(memory::read(host, args[3] + (index * 4) as u64)?);
                    let count =
                        u32::from_le_bytes(memory::read(host, args[4] + (index * 4) as u64)?);
                    Some([first, count])
                };
                state.check_constant_buffer_range(stage, slot, buffer.as_ref(), range)?;
                requested[index] = (buffer, range);
            }
            for (slot, (buffer, range)) in (start..end).zip(requested) {
                match context {
                    Object::Immediate(context) => {
                        context.set_constant_buffer_range(stage, slot, buffer.as_ref(), range)?
                    }
                    Object::Deferred(context) => context.borrow_mut().set_constant_buffer_range(
                        stage,
                        slot,
                        buffer.as_ref(),
                        range,
                    )?,
                    _ => unreachable!(),
                }
            }
            return Ok(0);
        }
        for (base, stride) in [(args[2], pointer), (args[3], 4), (args[4], 4)] {
            if base != 0 {
                memory::validate_output(host, base, stride * count as usize)?;
            }
        }
        let mut objects = Vec::with_capacity(count as usize);
        let mut ranges = [[[0u8; 4]; 2]; SLOTS];
        for (index, slot) in (start..end).enumerate() {
            let (buffer, range) = state
                .constant_buffer_range(stage, slot)
                .map_or((None, [0; 2]), |(buffer, range)| {
                    (Some(Object::Buffer(buffer)), range)
                });
            ranges[index] = range.map(u32::to_le_bytes);
            if args[2] != 0 {
                objects.push((
                    args[2] + (pointer * index) as u64,
                    buffer,
                    Interface::Buffer,
                ));
            }
        }
        let values = ranges[..count as usize]
            .iter()
            .enumerate()
            .flat_map(|(index, range)| {
                [args[3], args[4]]
                    .into_iter()
                    .zip(range)
                    .filter(|(address, _)| *address != 0)
                    .map(move |(address, value)| Write {
                        address: address + (index * 4) as u64,
                        value: Value::Bytes(value),
                    })
            });
        self.output_array_with(host, objects, values)
    }

    fn create_device_context_state(
        &mut self,
        host: &mut impl Host,
        renderer: &impl Renderer,
        device: &Device,
        args: Arguments<'_>,
    ) -> Result<u64> {
        args.count(7)?;
        let pointer = memory::pointer_bytes(host);
        if args[5] != 0 {
            memory::validate_output(host, args[5], 4)?;
        }
        if args[6] != 0 {
            memory::validate_output(host, args[6], pointer)?;
        }
        if args[5] != 0
            && args[6] != 0
            && u128::from(args[5]) < u128::from(args[6]) + pointer as u128
            && u128::from(args[6]) < u128::from(args[5]) + 4
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let prepared = (|| {
            if args.u32(3) != SDK_VERSION || args.u32(2) == 0 {
                return Err(Error::INVALID_ARGUMENT);
            }
            let levels = super::creation::feature_levels(host, args[1], args.u32(2))?
                .ok_or(Error::INVALID_ARGUMENT)?;
            let interface = match memory::iid(host, args[4]).map_err(|_| Error::INVALID_ARGUMENT)? {
                Interface::Device => ContextInterface::Direct3D11,
                Interface::Device1 => ContextInterface::Direct3D11_1,
                _ => return Err(Error::INVALID_ARGUMENT),
            };
            device.prepare_context_state(renderer, args.u32(0), &levels, interface)
        })();
        let state = match prepared {
            Ok(state) => state,
            Err(error) => {
                if args[5] != 0 {
                    memory::bytes(host, args[5], &[0; 4])?;
                }
                return Err(error);
            }
        };
        let level = state
            .feature_level()
            .map_or(0, |level| level as u32)
            .to_le_bytes();
        let values = (args[5] != 0).then_some(Write {
            address: args[5],
            value: Value::Bytes(&level),
        });
        let publishes_state = args[6] != 0;
        let object = publishes_state.then(|| {
            (
                args[6],
                Some(Object::DeviceContextState(state.clone())),
                Interface::DeviceContextState,
            )
        });
        self.output_array_with(host, object, values)?;
        if publishes_state {
            device.publish_context_state(&state);
        }
        Ok(u64::from(!publishes_state))
    }

    fn swap_device_context_state(
        &mut self,
        host: &mut impl Host,
        context: Object,
        args: Arguments<'_>,
    ) -> Result<u64> {
        args.count(2)?;
        let Object::Immediate(context) = context else {
            return Err(Error::INVALID_CALL);
        };
        if args[0] == 0 {
            return Ok(0);
        }
        let Object::DeviceContextState(state) =
            self.get(host, args[0], Interface::DeviceContextState)?
        else {
            return Err(Error::INVALID_ARGUMENT);
        };
        let previous = context.prepare_context_state_swap(&state)?;
        if args[1] != 0 {
            self.output(
                host,
                args[1],
                Object::DeviceContextState(previous.clone()),
                Interface::DeviceContextState,
            )?;
        }
        context.apply_context_state_swap(&state, previous);
        Ok(0)
    }
}

fn rectangles(host: &impl Host, base: u64, count: u32) -> Result<Option<Box<[SignedRect]>>> {
    if base == 0 {
        return Ok(None);
    }
    let len = (count as usize)
        .checked_mul(16)
        .ok_or(Error::INVALID_ARGUMENT)?;
    let bytes = memory::read_vec(host, base, len)?;
    let mut rects = Vec::new();
    rects
        .try_reserve_exact(count as usize)
        .map_err(|_| Error::OUT_OF_MEMORY)?;
    rects.extend(bytes.chunks_exact(16).map(|bytes| {
        let word = |offset| memory::at_u32(bytes, offset) as i32;
        SignedRect::new(word(0), word(4), word(8), word(12))
    }));
    Ok(Some(rects.into_boxed_slice()))
}
