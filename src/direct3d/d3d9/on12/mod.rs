//! D3D9On12 adapts the existing D3D9 factory and storage to an explicit queue.
//! Ring3 owns guest addresses. Only resolved capabilities cross this boundary.

use super::{
    AdapterContext, Device, Error, Factory, Result, com::NO_INTERFACE, direct3d_create9,
    direct3d_create9ex,
};
use crate::{
    direct3d::d3d12::{self, CommandQueue, QueueType},
    directdraw::DisplaySession,
    dxgi,
    graphics::Renderer,
};
use std::collections::HashMap;
mod resources;
pub use resources::Underlying;
pub(super) use resources::{Bridge, View};

#[derive(Clone, Default)]
pub struct Override {
    pub enabled: bool,
    pub device: Option<d3d12::Device>,
    pub queue: Option<CommandQueue>,
    pub node_mask: u32,
}

impl Override {
    fn same_selection(&self, other: &Self) -> bool {
        self.enabled == other.enabled
            && match (&self.device, &other.device) {
                (Some(a), Some(b)) => a.same_object(b),
                (None, None) => true,
                _ => false,
            }
            && match (&self.queue, &other.queue) {
                (Some(a), Some(b)) => a.same_object(b),
                (None, None) => true,
                _ => false,
            }
    }
}

pub struct Session<'a> {
    pub adapters: &'a dxgi::Factory,
    pub devices: &'a d3d12::Devices,
    pub process: u64,
}

impl Session<'_> {
    pub fn direct3d_create9_on12(
        &self,
        sdk: u32,
        displays: DisplaySession,
        renderer: &impl Renderer,
        overrides: &[Override],
    ) -> Option<Factory> {
        let factory = direct3d_create9(sdk, AdapterContext::for_renderer(displays, renderer))?;
        self.select(factory, renderer, overrides).ok()
    }

    pub fn direct3d_create9_on12_ex(
        &self,
        sdk: u32,
        displays: DisplaySession,
        renderer: &impl Renderer,
        overrides: &[Override],
    ) -> Result<Factory> {
        let factory = direct3d_create9ex(sdk, AdapterContext::for_renderer(displays, renderer))?;
        self.select(factory, renderer, overrides)
    }

    pub(crate) fn select(
        &self,
        factory: Factory,
        renderer: &impl Renderer,
        overrides: &[Override],
    ) -> Result<Factory> {
        if overrides.is_empty() {
            return Ok(factory);
        }
        let mut entries = HashMap::new();
        entries
            .try_reserve(overrides.len())
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        for entry in overrides {
            if entry.node_mask > 1
                || entry.queue.as_ref().is_some_and(|queue| {
                    queue.kind() != QueueType::Direct
                        || entry
                            .device
                            .as_ref()
                            .is_none_or(|device| !device.same_object(queue.device()))
                })
            {
                return Err(Error::INVALID_CALL);
            }
            let key = entry
                .device
                .as_ref()
                .map(|d| d.dxgi_device().adapter().desc().luid);
            let selected = entries.entry(key).or_insert(entry);
            if !selected.same_selection(entry) {
                return Err(Error::INVALID_CALL);
            }
        }
        let count = factory.adapter_count();
        let mut queues = Vec::new();
        queues
            .try_reserve_exact(count as usize)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        for ordinal in 0..count {
            let luid = factory.logical_luid(ordinal)?;
            let Some(entry) = entries
                .get(&Some(luid))
                .or_else(|| entries.get(&None))
                .filter(|e| e.enabled)
            else {
                queues.push(None);
                continue;
            };
            let adapter = self
                .adapters
                .adapter_with_luid(luid)
                .map_err(|_| Error::NOT_AVAILABLE)?;
            let device = if let Some(device) = &entry.device {
                if self.process != device.process()
                    || !adapter.same_identity(device.dxgi_device().adapter())
                {
                    return Err(Error::INVALID_CALL);
                }
                device
                    .dxgi_device()
                    .check_renderer(renderer)
                    .map_err(|_| Error::NOT_AVAILABLE)?;
                device.clone()
            } else {
                d3d12::Device::qualified_feature_level(renderer).ok_or(Error::NOT_AVAILABLE)?;
                self.devices
                    .create(self.process, adapter, renderer)
                    .map_err(construction_error)?
            };
            let queue = match &entry.queue {
                Some(queue) => queue.clone(),
                None => device
                    .create_command_queue(QueueType::Direct, 0, entry.node_mask)
                    .map_err(construction_error)?,
            };
            queues.push(Some(queue));
        }
        factory.with_queues(queues)
    }
}

fn construction_error(error: d3d12::Error) -> Error {
    match error {
        d3d12::Error::OUT_OF_MEMORY => Error::OUT_OF_MEMORY,
        d3d12::Error::DEVICE_REMOVED | d3d12::Error::UNSUPPORTED => Error::NOT_AVAILABLE,
        _ => Error::INVALID_CALL,
    }
}

impl Device {
    pub fn on12_queue(&self) -> Result<&CommandQueue> {
        self.live()?;
        self.bridge
            .as_ref()
            .map(|bridge| &bridge.queue)
            .ok_or(NO_INTERFACE)
    }

    pub fn get_d3d12_device(&self) -> Result<d3d12::Device> {
        Ok(self.on12_queue()?.device().clone())
    }
}

#[cfg(test)]
mod tests;
