use super::{
    Error, Host, Interface, Object, Process, Result, Value, Write,
    memory::{self, Arguments},
};
use crate::{
    dxgi,
    graphics::{Renderer, SignedRect},
};
use std::{cell::RefCell, rc::Rc};

struct RunningPresent<'a> {
    state: &'a RefCell<Option<dxgi::DecodeSwapChain>>,
    chain: Option<dxgi::DecodeSwapChain>,
}

impl<'a> RunningPresent<'a> {
    fn begin(state: &'a RefCell<Option<dxgi::DecodeSwapChain>>) -> Result<Self> {
        let chain = state
            .try_borrow_mut()
            .map_err(|_| Error::INVALID_CALL)?
            .take()
            .ok_or(Error::INVALID_CALL)?;
        Ok(Self {
            state,
            chain: Some(chain),
        })
    }
}

impl Drop for RunningPresent<'_> {
    fn drop(&mut self) {
        self.state.replace(self.chain.take());
    }
}

impl Process {
    pub(super) fn create_decode_swap_chain(
        &mut self,
        host: &mut impl Host,
        renderer: &mut impl Renderer,
        factory: &dxgi::Factory,
        args: Arguments<'_>,
    ) -> Result<u64> {
        args.count(6)?;
        memory::validate_output(host, args[5], memory::pointer_bytes(host))?;
        let Object::Device(device) = self.get(host, args[0], Interface::Unknown)? else {
            return Err(Error::INVALID_ARGUMENT);
        };
        let device = device.dxgi_device();
        let flags = u32::from_le_bytes(memory::read(host, args[2])?);
        let restricted_output = if args[4] == 0 {
            None
        } else {
            let Object::Monitor(output) = self.get(host, args[4], Interface::DxgiOutput)? else {
                return Err(Error::INVALID_ARGUMENT);
            };
            if !output.is_connected()
                || !output.adapter.same_session(device.adapter())
                || output.adapter.desc().luid != device.adapter().desc().luid
            {
                return Err(Error::INVALID_CALL);
            }
            Some(
                output
                    .presentation_restriction()
                    .ok_or(Error::INVALID_CALL)?,
            )
        };
        memory::span(host, args[3], memory::pointer_bytes(host))?;
        let lease = host.dxgi_composition_surface(args[1])?;
        let buffers = host.dxgi_decoded_buffers(args[3])?;
        let chain = dxgi::DecodeSwapChain::new_with_restriction(
            factory,
            device.clone(),
            renderer,
            buffers,
            lease,
            restricted_output,
            flags,
        )?;
        self.output(
            host,
            args[5],
            Object::DecodeSwapChain(Rc::new(RefCell::new(Some(chain)))),
            Interface::DxgiDecodeSwapChain,
        )?;
        Ok(0)
    }

    pub(super) async fn dxgi_decode_call(
        &self,
        host: &mut impl Host,
        renderer: &mut impl Renderer,
        state: &RefCell<Option<dxgi::DecodeSwapChain>>,
        slot: u32,
        args: Arguments<'_>,
    ) -> Result<u64> {
        if slot == 3 {
            args.count(3)?;
            let mut present = RunningPresent::begin(state)?;
            let status = present
                .chain
                .as_mut()
                .unwrap()
                .present(renderer, args.u32(0), args.u32(1), args.u32(2))
                .await?;
            return Ok(if status == dxgi::PresentStatus::Occluded {
                0x087a_0001
            } else {
                0
            });
        }
        let mut chain = state.try_borrow_mut().map_err(|_| Error::INVALID_CALL)?;
        let chain = chain.as_mut().ok_or(Error::INVALID_CALL)?;
        match slot {
            4 | 5 => {
                args.count(1)?;
                let bytes = memory::read::<16>(host, args[0])?;
                let field = |offset| memory::at_u32(&bytes, offset) as i32;
                let rect = SignedRect::new(field(0), field(4), field(8), field(12));
                if slot == 4 {
                    chain.set_source(rect)?;
                } else {
                    chain.set_target(rect)?;
                }
                Ok(0)
            }
            6 => {
                args.count(2)?;
                chain.set_extent([args.u32(0), args.u32(1)])?;
                Ok(0)
            }
            7 | 8 => {
                args.count(1)?;
                let rect = if slot == 7 {
                    chain.source()
                } else {
                    chain.target()
                };
                memory::bytes(
                    host,
                    args[0],
                    [rect.left, rect.top, rect.right, rect.bottom]
                        .map(i32::to_le_bytes)
                        .as_flattened(),
                )
            }
            9 => {
                args.count(2)?;
                memory::validate_output(host, args[0], 4)?;
                memory::validate_output(host, args[1], 4)?;
                let [width, height] = chain.extent();
                host.publish(&[
                    Write {
                        address: args[0],
                        value: Value::Bytes(&width.to_le_bytes()),
                    },
                    Write {
                        address: args[1],
                        value: Value::Bytes(&height.to_le_bytes()),
                    },
                ])?;
                Ok(0)
            }
            10 => {
                args.count(1)?;
                chain.set_color_space(args.u32(0))?;
                Ok(0)
            }
            11 => {
                args.count(0)?;
                Ok(u64::from(chain.color_space()))
            }
            _ => Err(Error::INVALID_CALL),
        }
    }
}
