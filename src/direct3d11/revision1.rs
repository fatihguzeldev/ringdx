use super::{
    Device, Error, FeatureLevel, ImmediateContext, Result, context::Bindings,
    creation::CREATE_DEVICE_SINGLETHREADED,
};
use crate::graphics::Renderer;
use std::{cell::RefCell, rc::Rc};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ContextInterface {
    Direct3D11,
    Direct3D11_1,
}

#[derive(Clone)]
pub struct DeviceContextState(Device, pub(super) Rc<SavedContext>);

pub(super) struct SavedContext {
    feature_level: Option<FeatureLevel>,
    interface: ContextInterface,
    inactive: RefCell<Bindings>,
}

impl SavedContext {
    fn new(feature_level: Option<FeatureLevel>, interface: ContextInterface) -> Rc<Self> {
        Rc::new(Self {
            feature_level,
            interface,
            inactive: RefCell::default(),
        })
    }
}

impl DeviceContextState {
    pub fn device(&self) -> Device {
        self.0.clone()
    }

    pub fn feature_level(&self) -> Option<FeatureLevel> {
        self.1.feature_level
    }

    pub fn interface(&self) -> ContextInterface {
        self.1.interface
    }

    pub fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.1, &other.1)
    }
}

impl Device {
    pub fn create_context_state(
        &self,
        renderer: &impl Renderer,
        flags: u32,
        levels: &[u32],
        interface: ContextInterface,
    ) -> Result<DeviceContextState> {
        let prepared = self.prepare_context_state(renderer, flags, levels, interface)?;
        self.publish_context_state(&prepared);
        Ok(prepared)
    }

    pub(super) fn prepare_context_state(
        &self,
        renderer: &impl Renderer,
        flags: u32,
        levels: &[u32],
        interface: ContextInterface,
    ) -> Result<DeviceContextState> {
        self.dxgi_device().check_renderer(renderer)?;
        if flags & !1 != 0
            || flags & 1 == 0 && self.creation_flags() & CREATE_DEVICE_SINGLETHREADED != 0
            || levels.is_empty()
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let level = super::features::qualify_with_formats(renderer, Some(levels), &self.2.formats)?;
        Ok(DeviceContextState(
            self.clone(),
            SavedContext::new(Some(level), interface),
        ))
    }

    pub(super) fn publish_context_state(&self, state: &DeviceContextState) {
        self.2
            .resource_level
            .set(self.feature_level().max(state.feature_level()));
    }
}

impl ImmediateContext {
    pub fn execution_feature_level(&self) -> Option<FeatureLevel> {
        let context = self.context_state();
        context.replay_level.get().unwrap_or_else(|| {
            context
                .active_context
                .borrow()
                .as_ref()
                .map_or(self.0.2.level, |object| object.feature_level)
        })
    }

    pub fn swap_device_context_state(
        &self,
        next: &DeviceContextState,
    ) -> Result<DeviceContextState> {
        let previous = self.prepare_context_state_swap(next)?;
        self.apply_context_state_swap(next, previous.clone());
        Ok(previous)
    }

    pub(super) fn prepare_context_state_swap(
        &self,
        next: &DeviceContextState,
    ) -> Result<DeviceContextState> {
        self.0.dxgi_device().check_live()?;
        if !self.0.same_object(&next.0)
            || !std::ptr::eq(self.context_state(), self.0.context_state())
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let previous = self
            .context_state()
            .active_context
            .borrow()
            .clone()
            .unwrap_or_else(|| SavedContext::new(self.0.2.level, ContextInterface::Direct3D11));
        Ok(DeviceContextState(self.0.clone(), previous))
    }

    pub(super) fn apply_context_state_swap(
        &self,
        next: &DeviceContextState,
        previous: DeviceContextState,
    ) {
        if next.same_object(&previous) {
            return;
        }
        let context = self.context_state();
        let mut bindings = context.bindings.borrow_mut();
        bindings.discard_prepared();
        let mut loaded = std::mem::take(&mut *next.1.inactive.borrow_mut());
        loaded.discard_prepared();
        *previous.1.inactive.borrow_mut() = std::mem::replace(&mut *bindings, loaded);
        context.active_context.replace(Some(next.1.clone()));
    }
}
