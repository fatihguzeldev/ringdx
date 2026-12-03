use super::{
    ContextMethod, Device, Error, Host, Interface, NOT_IMPLEMENTED, Object, Process, Result, Value,
    Write,
    memory::{self, Arguments},
};
use crate::direct3d11::{ConstantStage, ContextInterface, creation::SDK_VERSION};
use crate::graphics::Renderer;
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
            43 => {
                args.count(1)?;
                self.output(
                    host,
                    args[0],
                    Object::Immediate(device.immediate_context()),
                    Interface::DeviceContext1,
                )?;
            }
            44 => {
                args.count(2)?;
                if args.u32(0) != 0 {
                    return Err(Error::INVALID_ARGUMENT);
                }
                let context = device.create_deferred_context()?;
                if args[1] == 0 {
                    return Ok(1);
                }
                self.output(
                    host,
                    args[1],
                    Object::Deferred(Rc::new(RefCell::new(context))),
                    Interface::DeviceContext1,
                )?;
            }
            47 => return self.create_device_context_state(host, renderer, &device, args),
            _ => return Err(NOT_IMPLEMENTED),
        }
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
            119..=130 => self.context1_constants(host, &context, slot, args),
            131 => self.swap_device_context_state(host, context, args),
            _ => Err(NOT_IMPLEMENTED),
        }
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
