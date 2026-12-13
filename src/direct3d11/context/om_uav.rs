use super::{DepthStencilView, Error, ImmediateContext, RenderTargetView, Result, replace};
use crate::{
    direct3d11::{
        BufferUnorderedAccessView, TextureUnorderedAccessView,
        compute::{TypedView, UavBinding},
        resources::BufferStorage,
        texture::ViewState,
        uav_slots::UavSlots,
    },
    graphics::modern::{BufferMemory, StorageTextureView, StorageView},
    shaders::dxbc::{CounterUse, LEGACY_UAV_SLOTS, StorageUse},
};
use std::rc::Rc;

pub(super) use crate::shaders::dxbc::UAV_SLOTS;

#[derive(Clone, Copy)]
pub enum OutputUav<'a> {
    Buffer(&'a BufferUnorderedAccessView),
    Texture(&'a TextureUnorderedAccessView),
}

#[derive(Clone, Copy)]
pub struct OutputUavSlot<'a> {
    pub view: Option<OutputUav<'a>>,
    pub initial_count: u32,
}

pub(in crate::direct3d11) type OutputTargets<'a> = (
    &'a [Option<&'a RenderTargetView>],
    Option<&'a DepthStencilView>,
);
pub(in crate::direct3d11) type OutputUavRange<'a> = (u32, &'a [OutputUavSlot<'a>]);
type Counters = [Option<(BufferMemory, u32)>; UAV_SLOTS];

#[derive(Clone, Default)]
pub(in crate::direct3d11) struct OutputUavs(UavSlots<UavBinding>);

impl ImmediateContext {
    pub(in crate::direct3d11) fn uav_slots(&self) -> usize {
        if self
            .execution_feature_level()
            .is_none_or(|level| level >= crate::direct3d11::FeatureLevel::Level11_1)
        {
            UAV_SLOTS
        } else {
            LEGACY_UAV_SLOTS
        }
    }
}

impl OutputUavs {
    pub(super) fn inaccessible(&self, used: impl Fn(usize) -> bool) -> bool {
        self.0
            .iter()
            .enumerate()
            .any(|(slot, view)| used(slot) && view.as_ref().is_some_and(UavBinding::is_offered))
    }

    pub(super) fn unbind_offered(&mut self) {
        for slot in self.0.iter_mut() {
            if slot.as_ref().is_some_and(UavBinding::is_offered) {
                *slot = None;
            }
        }
    }

    pub(in crate::direct3d11) fn unbind_buffer(&mut self, resource: &Rc<BufferStorage>) -> bool {
        let mut changed = false;
        for slot in self.0.iter_mut() {
            if slot
                .as_ref()
                .and_then(UavBinding::buffer_storage)
                .is_some_and(|buffer| buffer.same_backing(resource))
            {
                *slot = None;
                changed = true;
            }
        }
        changed
    }

    pub(in crate::direct3d11) fn unbind_texture(&mut self, view: &TypedView) -> bool {
        let mut changed = false;
        for slot in self.0.iter_mut() {
            if matches!(slot, Some(UavBinding::Texture(bound)) if view.overlaps(bound)) {
                *slot = None;
                changed = true;
            }
        }
        changed
    }

    pub(in crate::direct3d11) fn unbind_texture_image(
        &mut self,
        image: &crate::graphics::Image,
    ) -> bool {
        let mut changed = false;
        for slot in self.0.iter_mut() {
            if matches!(slot, Some(UavBinding::Texture(bound)) if bound.covers(image)) {
                *slot = None;
                changed = true;
            }
        }
        changed
    }

    pub(super) fn buffer_packet(
        &self,
        usage: StorageUse,
        counter: Option<CounterUse>,
    ) -> Result<Option<StorageView>> {
        match self.0.get(usage.slot as usize).and_then(Option::as_ref) {
            Some(UavBinding::Buffer(view)) => view.packet(usage.kind, counter).map(Some),
            Some(UavBinding::Texture(_)) => Err(Error::INVALID_CALL),
            None => Ok(None),
        }
    }

    pub(super) fn texture_packet(&self, slot: u32) -> Result<Option<StorageTextureView>> {
        match self.0.get(slot as usize).and_then(Option::as_ref) {
            Some(UavBinding::Texture(view)) => Ok(Some(view.packet())),
            Some(UavBinding::Buffer(_)) => Err(Error::INVALID_CALL),
            None => Ok(None),
        }
    }

    pub(super) fn keyed_texture(&self, slot: usize) -> Option<&Rc<crate::dxgi::KeyedState>> {
        match self.0.get(slot)?.as_ref()? {
            UavBinding::Texture(view) => view.keyed_state(),
            UavBinding::Buffer(_) => None,
        }
    }

    pub(in crate::direct3d11) fn writes_buffer(&self, resource: &Rc<BufferStorage>) -> bool {
        self.0
            .iter()
            .flatten()
            .filter_map(UavBinding::buffer_storage)
            .any(|bound| bound.same_backing(resource))
    }

    pub(in crate::direct3d11) fn writes_texture(&self, resource: &ViewState) -> bool {
        self.0
            .iter()
            .flatten()
            .any(|bound| bound.covers_srv(resource))
    }
}

impl ImmediateContext {
    pub fn set_output_merger(
        &self,
        targets: Option<OutputTargets<'_>>,
        uavs: Option<OutputUavRange<'_>>,
    ) -> Result<()> {
        self.bind_output_merger(targets, uavs, |counters| {
            for (counter, value) in counters.into_iter().flatten() {
                counter.replace_cpu_contents(Rc::from(value.to_le_bytes()));
            }
            Ok(())
        })
    }

    pub fn output_buffer_unordered_access_view(
        &self,
        slot: u32,
    ) -> Option<BufferUnorderedAccessView> {
        let state = self.context_state().bindings.borrow();
        state.om.0.get(slot as usize)?.as_ref()?.buffer(&self.0)
    }

    pub fn output_texture_unordered_access_view(
        &self,
        slot: u32,
    ) -> Option<TextureUnorderedAccessView> {
        let state = self.context_state().bindings.borrow();
        state.om.0.get(slot as usize)?.as_ref()?.texture(&self.0)
    }

    pub(in crate::direct3d11) fn bind_output_merger(
        &self,
        targets: Option<OutputTargets<'_>>,
        uavs: Option<OutputUavRange<'_>>,
        reset_counters: impl FnOnce(Counters) -> Result<()>,
    ) -> Result<()> {
        self.0.dxgi_device().check_live()?;
        if let Some((targets, depth)) = targets {
            self.validate_render_target_slots(targets, depth)?;
        }
        let mut outputs: UavSlots<UavBinding> = UavSlots::default();
        let mut counters: Counters = std::array::from_fn(|_| None);
        if let Some((start, views)) = uavs {
            if !views.is_empty() {
                self.0.check_compute()?;
            }
            let start = start as usize;
            let end = start
                .checked_add(views.len())
                .ok_or(Error::INVALID_ARGUMENT)?;
            if end > self.uav_slots() || targets.is_some_and(|(targets, _)| start < targets.len()) {
                return Err(Error::INVALID_ARGUMENT);
            }
            for (index, slot) in views.iter().enumerate() {
                let Some(view) = slot.view else {
                    continue;
                };
                let view = UavBinding::from_view(view, &self.0)?;
                if view.is_offered() {
                    return Err(Error::INVALID_CALL);
                }
                let index = start + index;
                if outputs
                    .iter()
                    .take(index)
                    .flatten()
                    .any(|other| view.overlaps(other))
                    || targets.is_some_and(|(targets, depth)| {
                        targets
                            .iter()
                            .flatten()
                            .map(|target| &target.1)
                            .chain(depth.map(|depth| &depth.1))
                            .any(|attachment| view.covers_attachment(attachment))
                    })
                {
                    return Err(Error::INVALID_ARGUMENT);
                }
                if slot.initial_count != u32::MAX {
                    counters[index] = view.counter().map(|memory| (memory, slot.initial_count));
                }
                outputs.reserve_slot(index)?;
                outputs.set(index, Some(view));
            }
        }
        reset_counters(counters)?;
        let mut bound = self.context_state().bindings.borrow_mut();
        let mut changed = false;
        if let Some((targets, depth)) = targets {
            if uavs.is_none() {
                for (index, output) in bound.om.0.iter_mut().enumerate() {
                    if index < targets.len()
                        || output.as_ref().is_some_and(|output| {
                            targets
                                .iter()
                                .flatten()
                                .map(|target| &target.1)
                                .chain(depth.map(|depth| &depth.1))
                                .any(|attachment| output.covers_attachment(attachment))
                        })
                    {
                        changed |= output.take().is_some();
                    }
                }
            }
            for attachment in targets
                .iter()
                .flatten()
                .map(|target| &target.1)
                .chain(depth.map(|depth| &depth.1))
            {
                if let Some(buffer) = attachment.buffer() {
                    bound.unbind_input_buffer(&buffer.owner);
                    bound.unbind_stream_output(&buffer.owner);
                    bound.compute.unbind_buffer(&buffer.owner);
                }
                changed |= bound
                    .resources
                    .unbind_if(|input| attachment.writes_view(input));
                bound
                    .compute
                    .unbind_texture_if(|input| attachment.writes_view(input));
                bound.compute.unbind_attachment_output(attachment);
            }
            for (index, slot) in bound.targets.iter_mut().enumerate() {
                let target = targets
                    .get(index)
                    .copied()
                    .flatten()
                    .map(|target| target.1.clone());
                changed |= replace(slot, target, Rc::ptr_eq);
            }
            changed |= replace(
                &mut bound.depth,
                depth.map(|depth| depth.1.clone()),
                Rc::ptr_eq,
            );
        }
        if let Some((start, _)) = uavs {
            if targets.is_none() {
                for (index, target) in bound.targets.iter_mut().enumerate() {
                    if index >= start as usize
                        || target.as_ref().is_some_and(|target| {
                            outputs
                                .iter()
                                .flatten()
                                .any(|view| view.covers_attachment(target))
                        })
                    {
                        changed |= target.take().is_some();
                    }
                }
                if bound.depth.as_ref().is_some_and(|depth| {
                    outputs
                        .iter()
                        .flatten()
                        .any(|view| view.covers_attachment(depth))
                }) {
                    bound.depth = None;
                    changed = true;
                }
            }
            for output in outputs.iter().flatten() {
                if let Some(resource) = output.buffer_storage() {
                    bound.unbind_input_buffer(resource);
                    bound.unbind_stream_output(resource);
                    bound.compute.unbind_buffer(resource);
                } else if let UavBinding::Texture(view) = output {
                    changed |= bound
                        .resources
                        .unbind_if(|resource| output.covers_srv(resource));
                    bound
                        .compute
                        .unbind_texture_if(|resource| output.covers_srv(resource));
                    bound.compute.unbind_conflicting_texture(view);
                }
            }
            let previous = &bound.om.0;
            let same = previous.len() == outputs.len()
                && previous.iter().zip(outputs.iter()).all(|(previous, next)| {
                    match (previous, next) {
                        (None, None) => true,
                        (Some(previous), Some(next)) => previous.same_view(next),
                        _ => false,
                    }
                });
            if !same {
                bound.om.0 = outputs;
                changed = true;
            }
        }
        if changed {
            bound.discard_prepared();
        }
        Ok(())
    }
}
