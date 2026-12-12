use super::{Device, Error, ImmediateContext, Result};
use crate::{
    dxgi,
    graphics::{
        BlitCompletion, Renderer,
        fence::{
            FenceBroker, FenceError, FenceHandle, FenceToken, FenceWait, GENERIC_ALL, Timeline,
        },
    },
};
use std::{
    cell::RefCell,
    collections::VecDeque,
    rc::Rc,
    sync::{Arc, Mutex},
};

impl From<FenceError> for Error {
    fn from(error: FenceError) -> Self {
        Self(error.0)
    }
}

/// The wrapper belongs to a single D3D11 device; imports share only the timeline.
#[derive(Clone)]
pub struct Fence(Device, Rc<Timeline>);

impl Device {
    pub fn create_fence(&self, initial: u64, flags: u32) -> Result<Fence> {
        let device = self.dxgi_device();
        if flags & 1 != 0 {
            self.fence_process()?;
        }
        let timeline = Timeline::new(
            initial,
            flags,
            device.loss().clone(),
            device.adapter().desc().luid,
        )?;
        Ok(Fence(self.clone(), Rc::new(timeline)))
    }

    fn fence_process(&self) -> Result<u64> {
        let process = self.dxgi_device().process();
        if process == 0 {
            return Err(Error(0x8007_0005));
        }
        self.dxgi_device().check_live()?;
        Ok(process)
    }

    pub fn open_shared_fence(&self, broker: &FenceBroker, token: FenceToken) -> Result<Fence> {
        let process = self.fence_process()?;
        let device = self.dxgi_device();
        let timeline = broker.open(
            token,
            process,
            GENERIC_ALL,
            device.loss().clone(),
            device.adapter().desc().luid,
        )?;
        Ok(Fence(self.clone(), Rc::new(timeline)))
    }
}

impl Fence {
    pub fn device(&self) -> Device {
        self.0.clone()
    }

    pub(super) fn weak_native(&self) -> super::WeakNative {
        super::weak_native(&self.1)
    }

    pub fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.1, &other.1)
    }

    pub fn completed_value(&self) -> u64 {
        self.1.completed_value()
    }

    pub fn set_event_on_completion(
        &self,
        threshold: u64,
        event: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<()> {
        Ok(self.1.subscribe(threshold, event)?)
    }

    pub fn wait(&self, threshold: u64) -> Result<FenceWait> {
        Ok(self.1.wait(threshold)?)
    }

    pub fn create_shared_handle(&self, broker: &FenceBroker, access: u32) -> Result<FenceHandle> {
        let process = self.0.fence_process()?;
        Ok(broker.export(&self.1, process, access)?)
    }
}

enum Operation {
    Signal(Timeline, u64, Option<BlitCompletion>),
    Wait(Timeline, u64),
    Event(Option<BlitCompletion>, Arc<dyn Fn() + Send + Sync>),
}

impl Operation {
    /// Only an unsatisfied wait stops the queue. Submit events against the original
    /// marker and retained handle generation, even when a prior wait delayed them.
    fn issue(self) -> Result<Option<FenceWait>> {
        match self {
            Self::Signal(fence, value, marker) => fence.signal_after(value, marker)?,
            Self::Wait(fence, value) => {
                let wait = fence.wait(value)?;
                match wait.result() {
                    Some(result) => result?,
                    None => return Ok(Some(wait)),
                }
            }
            Self::Event(Some(marker), event) => {
                marker
                    .signal_queue_event(event)
                    .map_err(dxgi::Error::from)?;
            }
            Self::Event(None, event) => event(),
        }
        Ok(None)
    }
}

#[derive(Default)]
struct Pending {
    tail: VecDeque<Operation>,
    result: Option<Result<()>>,
}

/// Only an unresolved queue wait allocates a gate. Backend completions advance the
/// synchronization records without borrowing guest state or parking a renderer.
#[derive(Default)]
struct Gate {
    pending: Mutex<Pending>,
    done: BlitCompletion,
}

impl Gate {
    fn arm(self: &Arc<Self>, wait: FenceWait) {
        let gate = self.clone();
        wait.continue_with(move |result| gate.advance(result.map_err(Error::from)));
    }

    fn advance(self: &Arc<Self>, mut result: Result<()>) {
        loop {
            let next = {
                let mut pending = self.pending.lock().unwrap();
                if result.is_err() || pending.tail.is_empty() {
                    pending.result = Some(result);
                    let abandoned = std::mem::take(&mut pending.tail);
                    drop(pending);
                    drop(abandoned);
                    self.done.complete();
                    return;
                }
                pending.tail.pop_front().unwrap()
            };
            result = match next.issue() {
                Ok(None) => Ok(()),
                Ok(Some(wait)) => return self.arm(wait),
                Err(error) => Err(error),
            };
        }
    }
}

#[derive(Default)]
pub(super) struct ImmediateQueue(RefCell<Option<Arc<Gate>>>);

impl ImmediateQueue {
    fn enqueue(&self, operation: Operation) -> Result<()> {
        if let Some(gate) = self.0.borrow().as_ref() {
            let mut pending = gate.pending.lock().unwrap();
            if let Some(result) = pending.result {
                result?;
            } else {
                pending
                    .tail
                    .try_reserve(1)
                    .map_err(|_| Error::OUT_OF_MEMORY)?;
                pending.tail.push_back(operation);
                return Ok(());
            }
        }
        self.0.take();
        if let Some(wait) = operation.issue()? {
            let gate = Arc::new(Gate::default());
            self.0.replace(Some(gate.clone()));
            gate.arm(wait);
        }
        Ok(())
    }

    fn observe(&self, ready: BlitCompletion, loss: crate::graphics::DeviceLoss) {
        let gate = Arc::new(Gate::default());
        self.0.replace(Some(gate.clone()));
        ready.on_complete(move || {
            gate.advance(if loss.is_lost() {
                Err(Error::DEVICE_REMOVED)
            } else {
                Ok(())
            })
        });
    }

    pub(super) fn blocked(&self) -> bool {
        self.0
            .borrow()
            .as_ref()
            .is_some_and(|gate| !gate.done.is_complete())
    }

    pub(super) fn ready(&self) -> Result<()> {
        if let Some(gate) = self.0.borrow().as_ref() {
            if !gate.done.is_complete() {
                return Err(Error::WAS_STILL_DRAWING);
            }
            gate.pending.lock().unwrap().result.unwrap()?;
        } else {
            return Ok(());
        }
        self.0.take();
        Ok(())
    }
}

impl ImmediateContext {
    pub(super) fn check_submission(&self, renderer: &mut impl Renderer) -> Result<()> {
        self.0.dxgi_device().check_renderer(renderer)?;
        if let Some(bridge) = &self.0.2.on12 {
            bridge.prepare(renderer)?;
        }
        self.1.queue.ready()
    }

    fn check_fence(&self, fence: &Fence) -> Result<()> {
        if !self.0.same_object(&fence.0) || !Rc::ptr_eq(&self.0.1, &self.1) {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.0.dxgi_device().check_live()?;
        Ok(())
    }

    fn checkpoint(
        &self,
        renderer: &mut impl Renderer,
        require_marker: bool,
    ) -> Result<Option<BlitCompletion>> {
        let marker = renderer
            .blit_completion()
            .map_err(|error| self.0.render_error(error))?;
        if require_marker && marker.is_none() {
            return Err(Error::UNSUPPORTED);
        }
        match &self.0.2.on12 {
            Some(bridge) => bridge.checkpoint(renderer, marker),
            None => Ok(marker),
        }
    }

    pub(super) fn enqueue_event(
        &self,
        renderer: &mut impl Renderer,
        event: Arc<dyn Fn() + Send + Sync>,
        require_marker: bool,
    ) -> Result<()> {
        self.0.dxgi_device().check_renderer(renderer)?;
        if !require_marker {
            renderer
                .submit_pending()
                .map_err(|error| self.0.render_error(error))?;
        }
        let marker = self.checkpoint(renderer, require_marker)?;
        self.1.queue.enqueue(Operation::Event(marker, event))
    }

    pub fn signal(&self, renderer: &mut impl Renderer, fence: &Fence, value: u64) -> Result<()> {
        self.check_fence(fence)?;
        self.0.dxgi_device().check_renderer(renderer)?;
        let marker = self.checkpoint(renderer, false)?;
        self.1
            .queue
            .enqueue(Operation::Signal((*fence.1).clone(), value, marker))
    }

    /// Enqueue the wait without blocking the caller. Later operations use wait_ready.
    pub fn wait(&self, fence: &Fence, value: u64) -> Result<()> {
        self.check_fence(fence)?;
        if self.0.2.on12.is_some() {
            let primary = &self.0.direct_queues()?[0];
            if let Some(ready) = primary.wait_timeline(&fence.1, value, true)? {
                self.1
                    .queue
                    .observe(ready, self.0.dxgi_device().loss().clone());
            }
            return Ok(());
        }
        self.1
            .queue
            .enqueue(Operation::Wait((*fence.1).clone(), value))
    }

    pub(super) async fn wait_with_renderer(&self, renderer: &mut impl Renderer) -> Result<()> {
        loop {
            match self.wait_ready().await {
                Err(Error::WAS_STILL_DRAWING) => self.0.d3d12_device()?.submit(renderer)?,
                result => return result,
            }
        }
    }

    /// A detached wait yields WAS_STILL_DRAWING if the next On12 record
    /// needs the renderer before this context's wait can be reached.
    pub async fn wait_ready(&self) -> Result<()> {
        self.0.dxgi_device().check_live()?;
        loop {
            let gate = self.1.queue.0.borrow().clone();
            let Some(gate) = gate else { return Ok(()) };
            let dependency = if self.0.2.on12.is_some() && !gate.done.is_complete() {
                self.0.direct_queues()?[0].wait_dependency(&gate.done)?
            } else {
                None
            };
            self.0
                .dxgi_device()
                .loss()
                .while_live(dependency.as_ref().unwrap_or(&gate.done).wait())
                .await
                .map_err(|error| self.0.render_error(error))?;
            self.0.dxgi_device().check_live()?;
            if !gate.done.is_complete() {
                continue;
            }
            gate.pending.lock().unwrap().result.unwrap()?;
            if self
                .1
                .queue
                .0
                .borrow()
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(&gate, current))
            {
                self.1.queue.0.take();
                return Ok(());
            }
        }
    }
}

#[cfg(test)]
mod tests;
