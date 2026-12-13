use super::{Command, CommandList, Error, Resource, ResourceHandle, Result};
use crate::direct3d::d3d12::{Fence, QueueType, fence::barrier::Operation};
use crate::direct3d::d3d12::{enhanced::Barrier, state::GroupStates};
use crate::graphics::modern::SamplePositions;

#[derive(Default)]
pub(crate) struct Barriers {
    entries: Vec<(Option<Resource>, Barrier)>,
    fence: Option<Operation>,
}

impl Barriers {
    pub(crate) fn global(&mut self, barrier: Barrier) -> Result<()> {
        self.entries
            .try_reserve(1)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        self.entries.push((None, barrier));
        Ok(())
    }

    pub(crate) fn buffer(&mut self, buffer: super::Buffer, barrier: Barrier) -> Result<()> {
        self.entries
            .try_reserve(1)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        self.entries.push((Some(Resource::Buffer(buffer)), barrier));
        Ok(())
    }

    pub(crate) fn texture(
        &mut self,
        resource: ResourceHandle,
        range: [u32; 6],
        barrier: Barrier,
    ) -> Result<()> {
        let layout = match &resource {
            ResourceHandle::Texture(t) => t.layout(),
            ResourceHandle::Feedback(m) => m.description().shape,
            _ => return Err(Error::INVALID_ARGUMENT),
        };
        let mut add = |index| -> Result<()> {
            self.entries
                .try_reserve(1)
                .map_err(|_| Error::OUT_OF_MEMORY)?;
            self.entries.push((Some(resource.part(index)?.0), barrier));
            Ok(())
        };
        let total = resource.count();
        let [first, mips, layer, layers, plane, planes] = range;
        if mips == 0 {
            if first == u32::MAX {
                for i in 0..total {
                    add(i)?;
                }
            } else if first < total {
                add(first)?;
            } else {
                return Err(Error::INVALID_ARGUMENT);
            }
        } else {
            let end = |first: u32, n, limit| {
                first
                    .checked_add(n)
                    .filter(|&e| n > 0 && e <= limit)
                    .ok_or(Error::INVALID_ARGUMENT)
            };
            let mip_end = end(first, mips, layout.mips)?;
            let layer_end = end(layer, layers, layout.count() / layout.mips)?;
            let plane_end = end(plane, planes, total / layout.count())?;
            for p in plane..plane_end {
                for l in layer..layer_end {
                    let base = p * layout.count() + l * layout.mips;
                    for mip in first..mip_end {
                        add(base + mip)?;
                    }
                }
            }
        }
        Ok(())
    }

    pub(in crate::direct3d::d3d12) fn has_fence(&self) -> bool {
        self.fence.is_some()
    }
    pub(in crate::direct3d::d3d12) fn unbound(&self, bound: impl Fn(&Resource) -> bool) -> bool {
        !self.has_fence()
            && self
                .entries
                .iter()
                .all(|(resource, _)| resource.as_ref().is_some_and(|r| !bound(r)))
    }

    pub(in crate::direct3d::d3d12) fn validate<'a>(
        &'a self,
        states: &mut GroupStates<'a>,
        positions: Option<&SamplePositions>,
        lane: u64,
    ) -> Result<()> {
        if let Some(fence) = &self.fence {
            fence.validate(&mut states.fences, lane)?;
        }
        for (resource, barrier) in &self.entries {
            let tracking = resource.as_ref().map(Resource::tracking);
            let barrier = match &self.fence {
                Some(op) => op.apply(&mut states.fences, tracking, *barrier)?,
                None => *barrier,
            };
            states.enhanced(tracking, barrier, lane)?;
            if let Some(Resource::Color(color)) = resource {
                if barrier.discard {
                    states.discard_depth(color)?;
                } else {
                    states.check_depth(color, positions)?;
                }
            }
        }
        Ok(())
    }
}

impl CommandList {
    fn fence_barrier(&mut self, mut batch: Barriers, op: Operation) -> Result<()> {
        if self.kind() == QueueType::Bundle {
            return Err(Error::INVALID_ARGUMENT);
        }
        batch.fence = Some(op);
        self.barrier_groups(batch);
        Ok(())
    }
    pub(crate) fn signal_barrier(
        &mut self,
        batch: Barriers,
        fence: &Fence,
        value: u64,
    ) -> Result<()> {
        if !self.device().same_device(fence.device().dxgi_device()) {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.fence_barrier(batch, fence.barrier_signal(value)?)
    }
    pub(crate) fn wait_barrier(
        &mut self,
        batch: Barriers,
        thresholds: &[(std::rc::Rc<Fence>, u64)],
    ) -> Result<()> {
        if thresholds.is_empty() {
            return Err(Error::INVALID_ARGUMENT);
        }
        let mut waits = Vec::new();
        waits
            .try_reserve_exact(thresholds.len())
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        for (fence, value) in thresholds {
            if !self.device().same_device(fence.device().dxgi_device()) {
                return Err(Error::INVALID_ARGUMENT);
            }
            waits.push((fence.barrier_wait()?, *value));
        }
        self.fence_barrier(batch, Operation::Wait(waits))
    }
    pub(crate) fn barrier_groups(&mut self, batch: Barriers) {
        self.record(
            batch
                .entries
                .iter()
                .try_for_each(|(resource, barrier)| {
                    if resource
                        .as_ref()
                        .is_some_and(|r| !r.device().same_device(self.device()))
                    {
                        return Err(Error::INVALID_ARGUMENT);
                    }
                    let barrier = batch
                        .fence
                        .as_ref()
                        .map_or(*barrier, |op| op.prepare(*barrier));
                    barrier.validate(self.kind(), resource.as_ref().map(Resource::tracking))
                })
                .map(|_| Command::Enhanced(batch)),
        );
    }
}
