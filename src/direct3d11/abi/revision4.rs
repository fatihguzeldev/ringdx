use super::{
    Device, Error, Host, Interface, NO_INTERFACE, NOT_IMPLEMENTED, Object, Process, Result,
    memory::{self, Arguments},
};

use crate::{
    direct3d11::Fence,
    graphics::{
        BlitCompletion, Renderer,
        fence::{FenceBroker, FenceHandle, FenceToken},
    },
};
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct SharedFences {
    pub(super) retired: BlitCompletion,
    broker: FenceBroker,
    handles: HashMap<FenceToken, FenceHandle>,
}

impl Process {
    pub fn process_id(&self) -> u64 {
        self.process_id
    }

    pub fn fence_broker(&self) -> &FenceBroker {
        &self.fences.broker
    }

    pub fn close_shared_fence_handle(&mut self, handle: u64) -> Result<()> {
        self.fences
            .handles
            .remove(&FenceToken(handle))
            .ok_or(Error(0x8007_0006))?;
        Ok(())
    }

    pub(super) fn device4_call(
        &mut self,
        host: &mut impl Host,
        device: Device,
        slot: u32,
        args: Arguments<'_>,
    ) -> Result<u64> {
        match slot {
            65 => {
                args.count(2)?;
                if args[0] == 0 {
                    return Err(Error::INVALID_ARGUMENT);
                }
                memory::validate_output(host, args[1], 4)?;
                let event = host.dxgi_retain_queue_event(args[0])?;
                device.publish_removal_event(event, |cookie| {
                    memory::bytes(host, args[1], &cookie.to_le_bytes()).map(|_| ())
                })?;
                Ok(0)
            }
            66 => {
                args.count(1)?;
                device.unregister_device_removed(args.u32(0));
                Ok(0)
            }
            67 | 68 => {
                let iid = if slot == 67 { 1 } else { 2 };
                args.count(iid + 2)?;
                if memory::iid(host, args[iid])? != Interface::Fence {
                    return Err(NO_INTERFACE);
                }
                let output = args[iid + 1];
                if output != 0 {
                    memory::validate_output(host, output, memory::pointer_bytes(host))?;
                }
                let fence = if slot == 67 {
                    device.open_shared_fence(self.fence_broker(), FenceToken(args[0]))?
                } else {
                    device.create_fence(args[0], args.u32(1))?
                };
                if output == 0 {
                    return Ok(1);
                }
                self.output(host, output, Object::Fence(fence), Interface::Fence)?;
                Ok(0)
            }
            _ => Err(NOT_IMPLEMENTED),
        }
    }

    pub(super) async fn fence_call(
        &mut self,
        host: &mut impl Host,
        fence: Fence,
        slot: u32,
        args: Arguments<'_>,
    ) -> Result<u64> {
        match slot {
            3 => self.child_device(host, args, fence.device()),
            7 => {
                args.count(4)?;
                let size = memory::pointer_bytes(host);
                memory::validate_output(host, args[3], size)?;
                if args[0] != 0 || args[2] != 0 {
                    return Err(Error::UNSUPPORTED);
                }
                self.fences
                    .handles
                    .try_reserve(1)
                    .map_err(|_| Error::OUT_OF_MEMORY)?;
                let handle = fence.create_shared_handle(self.fence_broker(), args.u32(1))?;
                let token = handle.token();
                memory::bytes(host, args[3], &token.0.to_le_bytes()[..size])?;
                self.fences.handles.insert(token, handle);
                Ok(0)
            }
            8 => {
                args.count(0)?;
                Ok(fence.completed_value())
            }
            9 => {
                args.count(2)?;
                if args[1] == 0 {
                    fence.wait(args[0])?.wait().await?;
                } else {
                    let event = host.dxgi_retain_queue_event(args[1])?;
                    fence.set_event_on_completion(args[0], event)?;
                }
                Ok(0)
            }
            _ => Err(NOT_IMPLEMENTED),
        }
    }

    pub(super) fn context4_call(
        &self,
        host: &impl Host,
        renderer: &mut impl Renderer,
        context: Object,
        slot: u32,
        args: Arguments<'_>,
    ) -> Result<u64> {
        args.count(2)?;
        let Object::Immediate(context) = context else {
            return Err(Error::INVALID_ARGUMENT);
        };
        let Object::Fence(fence) = self
            .get(host, args[0], Interface::Fence)
            .map_err(|_| Error::INVALID_ARGUMENT)?
        else {
            return Err(Error::INVALID_ARGUMENT);
        };
        match slot {
            147 => context.signal(renderer, &fence, args[1])?,
            148 => context.wait(&fence, args[1])?,
            _ => return Err(NOT_IMPLEMENTED),
        }
        Ok(0)
    }
}

impl Drop for SharedFences {
    fn drop(&mut self) {
        self.retired.complete();
    }
}

impl Object {
    /// Bindings and queries about earlier work remain accessible while GPU commands wait.
    pub(super) fn dependent_queue(
        &self,
        interface: Interface,
        slot: u32,
    ) -> Option<super::ImmediateContext> {
        let context = match self {
            Self::Immediate(context)
                if context.1.queue.blocked()
                    && matches!(slot,
                        12..=15 | 20..=21 | 27..=28 | 34 | 37..=42 | 46..=55 | 57..=58 | 68 | 111
                        | 115..=118 | 132..=139 | 141..=144
                    ) =>
            {
                context.clone()
            }
            Self::SwapChain(chain)
                if matches!(slot, 8 | 22) && interface.derives(Interface::DxgiSwapChain) =>
            {
                let chain = chain.try_borrow().ok()?;
                if !chain.device().context_state().queue.blocked() {
                    return None;
                }
                chain.device().immediate_context()
            }
            _ => return None,
        };
        Some(context)
    }
}

pub(super) fn nonblocking(interface: Interface, slot: u32, arguments: &[u64]) -> bool {
    if interface.derives(Interface::DxgiSwapChain) {
        arguments.get(1).is_some_and(|flags| {
            *flags as u32 & (crate::dxgi::PRESENT_TEST | crate::dxgi::PRESENT_DO_NOT_WAIT) != 0
        })
    } else {
        slot == super::ContextMethod::Map as u32
            && arguments
                .get(3)
                .is_some_and(|flags| *flags as u32 & 0x10_0000 != 0)
    }
}
