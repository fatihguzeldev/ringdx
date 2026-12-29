use super::{
    Device, Error, Host, Interface, NO_INTERFACE, NOT_IMPLEMENTED, Object, Process, Result,
    memory::{self, Arguments},
};

use crate::{
    direct3d11::Fence,
    graphics::{
        Renderer,
        fence::{FenceBroker, FenceHandle, FenceToken},
    },
};
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct SharedFences {
    broker: FenceBroker,
    pub(super) handles: HashMap<FenceToken, FenceHandle>,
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

fn depends_on_gpu(slot: u32) -> bool {
    use super::ContextMethod::*;
    match super::ContextMethod::from_slot(slot) {
        Some(method) => matches!(
            method,
            DrawIndexed
                | Draw
                | Map
                | Unmap
                | DrawIndexedInstanced
                | DrawInstanced
                | Begin
                | End
                | OMSetRenderTargetsAndUnorderedAccessViews
                | SOSetTargets
                | DrawAuto
                | DrawIndexedInstancedIndirect
                | DrawInstancedIndirect
                | Dispatch
                | DispatchIndirect
                | CopySubresourceRegion
                | CopyResource
                | UpdateSubresource
                | CopyStructureCount
                | ClearRenderTargetView
                | ClearUnorderedAccessViewUint
                | ClearUnorderedAccessViewFloat
                | ClearDepthStencilView
                | GenerateMips
                | SetResourceMinLOD
                | ResolveSubresource
                | ExecuteCommandList
                | CSSetUnorderedAccessViews
                | Flush
        ),
        // Context1 transfers, discards and ClearView, Context2 tiles and annotations.
        None => matches!(slot, 115..=118 | 132..=139 | 141..=143),
    }
}

impl Object {
    /// Bindings and queries about earlier work remain accessible while GPU commands wait.
    pub(super) fn dependent_queue(
        &self,
        interface: Interface,
        slot: u32,
    ) -> Option<super::ImmediateContext> {
        let pending = |device: &Device| {
            device
                .context_state()
                .queue
                .blocked()
                .then(|| device.immediate_context())
        };
        match self {
            Self::Immediate(context) if interface.derives(Interface::VideoContext) => {
                (slot == 53 && context.1.queue.blocked()).then(|| context.clone())
            }
            Self::Immediate(context) if context.1.queue.blocked() && depends_on_gpu(slot) => {
                Some(context.clone())
            }
            Self::SwapChain(chain)
                if matches!(slot, 8 | 22) && interface.derives(Interface::DxgiSwapChain) =>
            {
                pending(chain.try_borrow().ok()?.immediate_device()?)
            }
            // OfferResources and OfferResources1 flush the immediate queue.
            Self::Device(device)
                if matches!(slot, 14 | 18) && interface.derives(Interface::DxgiDevice2) =>
            {
                pending(device)
            }
            Self::Texture2D(texture)
                if (matches!(slot, 9 | 11) && interface.derives(Interface::DxgiSurface))
                    || (slot == 9 && interface == Interface::DxgiKeyedMutex) =>
            {
                pending(&texture.device())
            }
            Self::SubresourceSurface(view) if matches!(slot, 9 | 11) => {
                pending(&view.texture.device())
            }
            _ => None,
        }
    }
}

pub(super) fn nonblocking(interface: Interface, slot: u32, arguments: &[u64]) -> bool {
    if interface.derives(Interface::DxgiSwapChain) {
        arguments.get(1).is_some_and(|flags| {
            *flags as u32 & (crate::dxgi::PRESENT_TEST | crate::dxgi::PRESENT_DO_NOT_WAIT) != 0
        })
    } else {
        slot == super::ContextMethod::Map as u32
            && interface.derives(Interface::DeviceContext)
            && arguments
                .get(3)
                .is_some_and(|flags| *flags as u32 & 0x10_0000 != 0)
    }
}
