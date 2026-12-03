use super::{
    ContextMethod, Error, Host, Interface, Object, POINTER, Process, Result,
    bindings::immediate_view,
    memory::{self, Arguments},
};
use crate::direct3d11::{DepthStencilView, OutputUav, OutputUavSlot, RenderTargetView};
use crate::graphics::modern::COLOR_TARGET_SLOTS;

const SLOTS: u32 = COLOR_TARGET_SLOTS as u32;
const KEEP: u32 = u32::MAX;

impl Process {
    pub(super) fn set_output_resources(
        &self,
        host: &impl Host,
        context: &Object,
        method: ContextMethod,
        args: Arguments<'_>,
    ) -> Result<u64> {
        let with_uavs = method == ContextMethod::OMSetRenderTargetsAndUnorderedAccessViews;
        args.count(if with_uavs { 7 } else { 3 })?;
        let target_count = args.u32(0);
        let (start, count) = if with_uavs {
            (args.u32(3), args.u32(4))
        } else {
            (0, KEEP)
        };
        let keep_targets = with_uavs && target_count == KEEP;
        if (!keep_targets && target_count > SLOTS)
            || (count != KEEP
                && (start
                    .checked_add(count)
                    .is_none_or(|end| end > immediate_view(context).uav_slots() as u32)
                    || !keep_targets && start < target_count))
        {
            return Ok(0);
        }
        let mut targets: [Option<RenderTargetView>; COLOR_TARGET_SLOTS] = Default::default();
        let mut depth: Option<DepthStencilView> = None;
        let pointer = memory::pointer_bytes(host) as u64;
        if !keep_targets {
            let len = target_count as usize * pointer as usize;
            if len != 0 {
                memory::span(host, args[1], len)?;
            }
            for (index, target) in targets.iter_mut().take(target_count as usize).enumerate() {
                let address = memory::pointer(host, args[1] + index as u64 * pointer)?;
                if address != 0 {
                    let Object::RenderTarget(view) =
                        self.get(host, address, Interface::RenderTargetView)?
                    else {
                        return Err(Error::INVALID_ARGUMENT);
                    };
                    *target = Some(view);
                }
            }
            if args[2] != 0 {
                let Object::DepthStencil(view) =
                    self.get(host, args[2], Interface::DepthStencilView)?
                else {
                    return Err(Error::INVALID_ARGUMENT);
                };
                depth = Some(view);
            }
        }
        let mut views: [Option<Object>; crate::shaders::dxbc::UAV_SLOTS] =
            std::array::from_fn(|_| None);
        if count != KEEP {
            let len = count as usize * pointer as usize;
            if len != 0 {
                memory::span(host, args[5], len)?;
            }
            for (index, target) in views.iter_mut().take(count as usize).enumerate() {
                let address = memory::pointer(host, args[5] + index as u64 * pointer)?;
                if address != 0 {
                    *target = Some(self.get(host, address, Interface::UnorderedAccessView)?);
                }
            }
        }

        let mut uavs = [OutputUavSlot {
            view: None,
            initial_count: u32::MAX,
        }; crate::shaders::dxbc::UAV_SLOTS];
        for (index, view) in views.iter().enumerate() {
            let Some(view) = view else {
                continue;
            };
            let (view, has_counter) = match view {
                Object::BufferUav(view) => (OutputUav::Buffer(view), view.counter_mode().is_some()),
                Object::TextureUav(view) => (OutputUav::Texture(view), false),
                _ => return Err(Error::INVALID_ARGUMENT),
            };
            let initial_count = if args[6] != 0 && has_counter {
                let address = args[6].checked_add(index as u64 * 4).ok_or(POINTER)?;
                u32::from_le_bytes(memory::read(host, address)?)
            } else {
                u32::MAX
            };
            uavs[index] = OutputUavSlot {
                view: Some(view),
                initial_count,
            };
        }
        let target_refs = targets.each_ref().map(Option::as_ref);
        let targets =
            (!keep_targets).then(|| (&target_refs[..target_count as usize], depth.as_ref()));
        let uavs = (count != KEEP).then(|| (start, &uavs[..count as usize]));
        let outcome = match context {
            Object::Immediate(context) => context.set_output_merger(targets, uavs),
            Object::Deferred(context) => context.borrow_mut().set_output_merger(targets, uavs),
            _ => unreachable!(),
        };
        match outcome {
            Ok(()) | Err(Error::INVALID_ARGUMENT) => Ok(0),
            Err(error) => Err(error),
        }
    }

    pub(super) fn get_output_resources(
        &mut self,
        host: &mut impl Host,
        context: &Object,
        method: ContextMethod,
        args: Arguments<'_>,
    ) -> Result<u64> {
        let with_uavs = method == ContextMethod::OMGetRenderTargetsAndUnorderedAccessViews;
        args.count(if with_uavs { 6 } else { 3 })?;
        let target_count = args.u32(0);
        let (start, count) = if with_uavs {
            (args.u32(3), args.u32(4))
        } else {
            (0, 0)
        };
        let Some(end) = start
            .checked_add(count)
            .filter(|&end| end <= immediate_view(context).uav_slots() as u32)
        else {
            return Ok(0);
        };
        if target_count > SLOTS {
            return Ok(0);
        }
        let size = memory::pointer_bytes(host);
        for (address, count) in [
            (args[1], target_count),
            (args[2], 1),
            (if with_uavs { args[5] } else { 0 }, count),
        ] {
            if address != 0 && count != 0 {
                memory::span(host, address, count as usize * size)?;
            }
        }
        let context = immediate_view(context);
        let (targets, depth) = context.render_target_slots();
        let mut objects = Vec::with_capacity(COLOR_TARGET_SLOTS * 2 + 1);
        if args[1] != 0 {
            for (index, target) in targets.into_iter().take(target_count as usize).enumerate() {
                objects.push((
                    args[1] + (index * size) as u64,
                    target.map(Object::RenderTarget),
                    Interface::RenderTargetView,
                ));
            }
        }
        if args[2] != 0 {
            objects.push((
                args[2],
                depth.map(Object::DepthStencil),
                Interface::DepthStencilView,
            ));
        }
        if with_uavs && args[5] != 0 {
            for slot in start..end {
                let view = context
                    .output_buffer_unordered_access_view(slot)
                    .map(Object::BufferUav)
                    .or_else(|| {
                        context
                            .output_texture_unordered_access_view(slot)
                            .map(Object::TextureUav)
                    });
                objects.push((
                    args[5] + ((slot - start) as usize * size) as u64,
                    view,
                    Interface::UnorderedAccessView,
                ));
            }
        }
        self.output_array(host, objects)
    }
}
