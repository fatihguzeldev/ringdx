//! D3D11On12 adds interfaces to one D3D11 device. The D3D12 device and
//! queues remain the sole owners of execution and physical resource state.
use super::{Device, Error, FeatureLevel, Result};
use crate::{
    direct3d::d3d12::{self, CommandQueue, QueueType},
    graphics::Renderer,
};
use std::{collections::HashSet, rc::Rc};

pub(super) struct Bridge {
    queues: Vec<CommandQueue>,
}

impl Bridge {
    pub(super) fn new(
        device: &d3d12::Device,
        renderer: &impl Renderer,
        queues: &[CommandQueue],
        mask: u32,
    ) -> Result<Self> {
        device.dxgi_device().check_renderer(renderer)?;
        if mask > 1 {
            return Err(Error::INVALID_ARGUMENT);
        }
        let mut lanes = Vec::new();
        lanes
            .try_reserve_exact(queues.len().max(1))
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        if queues.is_empty() {
            lanes.push(device.create_command_queue(QueueType::Direct, 0, mask)?);
        } else {
            let mut seen = HashSet::new();
            seen.try_reserve(queues.len())
                .map_err(|_| Error::OUT_OF_MEMORY)?;
            for queue in queues {
                if queue.kind() != QueueType::Direct
                    || !device.same_object(queue.device())
                    || !seen.insert(queue.lane_id())
                {
                    return Err(Error::INVALID_ARGUMENT);
                }
                lanes.push(queue.clone());
            }
        }
        Ok(Self { queues: lanes })
    }

    pub(super) fn prepare(&self, renderer: &mut impl Renderer) -> Result<()> {
        for queue in &self.queues {
            if queue.has_pending_work() {
                queue.prepare_present(renderer)?;
            }
        }
        Ok(())
    }
}

pub(super) fn select_level(underlying: Option<u32>, requested: Option<&[u32]>) -> Result<u32> {
    let Some(levels) = requested else {
        return underlying.ok_or(Error::UNSUPPORTED);
    };
    if levels.is_empty() {
        return Err(Error::INVALID_ARGUMENT);
    }
    for &level in levels {
        FeatureLevel::try_from(level)?;
    }
    levels
        .iter()
        .copied()
        .find(|level| Some(*level) <= underlying)
        .ok_or(Error::UNSUPPORTED)
}

impl Device {
    /// Bind the explicit supported subset, without advertising a hardware feature level.
    pub fn bind_on12(
        device: &d3d12::Device,
        renderer: &impl Renderer,
        queues: &[CommandQueue],
        node_mask: u32,
    ) -> Result<Self> {
        let bridge = Bridge::new(device, renderer, queues, node_mask)?;
        let mut wrapper = Self::new_for_process(
            device.dxgi_device().adapter().clone(),
            renderer,
            device.process(),
        )?;
        Rc::get_mut(&mut wrapper.2).unwrap().on12 = Some(bridge);
        Ok(wrapper)
    }

    fn bridge(&self) -> Result<&Bridge> {
        self.dxgi_device().check_live()?;
        self.2.on12.as_ref().ok_or(Error::INVALID_CALL)
    }

    pub fn d3d12_device(&self) -> Result<&d3d12::Device> {
        Ok(self.bridge()?.queues[0].device())
    }

    pub fn direct_queues(&self) -> Result<&[CommandQueue]> {
        Ok(&self.bridge()?.queues)
    }
}

#[cfg(test)]
mod tests;
