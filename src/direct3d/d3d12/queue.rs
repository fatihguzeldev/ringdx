use super::{CommandList, Device, Error, Fence, QueueType, Result, execution::Group};
use crate::graphics::{
    BlitCompletion, Renderer,
    fence::{FenceWait, Timeline},
};
use std::{
    cell::{Cell, RefCell},
    cmp::Reverse,
    collections::VecDeque,
    rc::Rc,
    sync::{Arc, Mutex},
};

#[derive(Clone)]
pub struct CommandQueue {
    device: Device,
    lane: Rc<Lane>,
}

struct Lane {
    _owner: super::device::Owner,
    id: u64,
    kind: QueueType,
    priority: i32,
    node_mask: u32,
    records: RefCell<VecDeque<(u64, Record)>>,
    retirement: RefCell<Retirement>,
    dirty: Cell<bool>,
}

// A flip or mapped readback can complete after a later command buffer retires.
// Signals on that lane cover both, without delaying independent queue heads.
#[derive(Default)]
struct Retirement {
    commands: Option<BlitCompletion>,
    deliveries: Vec<BlitCompletion>,
    joined: Option<BlitCompletion>,
}

impl Retirement {
    fn track(&mut self, receipt: BlitCompletion) {
        if !receipt.is_complete() {
            if self.deliveries.len() == self.deliveries.capacity() {
                self.deliveries.retain(|pending| !pending.is_complete());
            }
            self.deliveries.push(receipt);
            self.joined = None;
        }
    }

    fn marker(&mut self) -> Option<BlitCompletion> {
        if let Some(joined) = &self.joined {
            return Some(joined.clone());
        }
        self.deliveries.retain(|p| !p.is_complete());
        if self.deliveries.is_empty() {
            return self.commands.clone();
        }
        let commands = self.commands.as_ref().filter(|m| !m.is_complete());
        let mut pending = self.deliveries.iter().chain(commands);
        let count = self.deliveries.len() + usize::from(commands.is_some());
        if count == 1 {
            return pending.next().cloned();
        }
        use std::sync::atomic::{AtomicUsize, Ordering};
        let remaining = Arc::new(AtomicUsize::new(count));
        let joined = BlitCompletion::default();
        for part in pending {
            let count = remaining.clone();
            let done = joined.clone();
            part.on_complete(move || {
                if count.fetch_sub(1, Ordering::AcqRel) == 1 {
                    done.complete();
                }
            });
        }
        self.joined = Some(joined.clone());
        Some(joined)
    }
}

// Queued records retain the underlying allocation or timeline, never the scheduler.
enum Record {
    Commands(Group),
    Mapping(Box<super::tiled::Mapping>),
    Signal(Timeline, u64),
    Wait(Timeline, u64, Option<BlitCompletion>),
    Checkpoint(BlitCompletion),
    Blocked { wait: FenceWait, armed: bool },
}

impl Record {
    // A rewind before this record reaches the head must still affect it.
    // Arming an already satisfied wait can wake a reentrant guest. Attach
    // the observer only after the scheduler and lane borrows are released.
    fn arm_wait(&mut self) -> Result<Option<impl FnOnce() + use<>>> {
        let Self::Wait(timeline, value, ready) = self else {
            return Ok(None);
        };
        let wait = timeline.wait(*value)?;
        let observe = ready.take().map(|done| {
            let receipt = wait.completion();
            move || match receipt {
                Some(receipt) => receipt.on_complete(move || done.complete()),
                None => done.complete(),
            }
        });
        *self = Self::Blocked { wait, armed: false };
        Ok(observe)
    }
}

impl Device {
    pub fn create_command_queue(
        &self,
        kind: QueueType,
        priority: i32,
        node_mask: u32,
    ) -> Result<CommandQueue> {
        self.check_live()?;
        if kind == QueueType::Bundle || node_mask > 1 || !matches!(priority, 0 | 100 | 10000) {
            return Err(Error::INVALID_ARGUMENT);
        }
        if priority == 10000 || kind == QueueType::VideoProcess && !self.supports_video_processing()
        {
            return Err(Error::UNSUPPORTED);
        }
        Ok(CommandQueue {
            device: self.clone(),
            lane: Rc::new(Lane {
                _owner: self.owner(),
                id: self.queues().next_ticket()?,
                kind,
                priority,
                node_mask,
                records: RefCell::default(),
                retirement: RefCell::default(),
                dirty: Cell::new(false),
            }),
        })
    }
}

impl CommandQueue {
    pub fn device(&self) -> &Device {
        &self.device
    }
    pub fn kind(&self) -> QueueType {
        self.lane.kind
    }
    pub fn priority(&self) -> i32 {
        self.lane.priority
    }
    pub fn node_mask(&self) -> u32 {
        self.lane.node_mask
    }
    pub(crate) fn weak_native(&self) -> std::rc::Weak<dyn std::any::Any> {
        Rc::<Lane>::downgrade(&self.lane)
    }
    pub fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.lane, &other.lane)
    }

    pub(super) fn enqueue_mapping(&self, mapping: super::tiled::Mapping) -> Result<()> {
        self.enqueue(Record::Mapping(Box::new(mapping)))
    }

    fn enqueue(&self, record: Record) -> Result<()> {
        let queues = self.device.queues();
        let mut records = self.lane.records.borrow_mut();
        let ticket = queues.next_ticket()?;
        records.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
        if records.is_empty() {
            let mut active = queues.active.borrow_mut();
            active.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
            active.push(self.lane.clone());
        }
        records.push_back((ticket, record));
        drop(records);
        queues.changed.notify();
        Ok(())
    }

    pub fn execute_command_lists(&self, lists: &[&CommandList]) -> Result<()> {
        let group = Group::accept(&self.device, self.kind(), self.lane.id, lists)?;
        if lists.is_empty() {
            return Ok(());
        }
        self.enqueue(Record::Commands(group))
    }

    fn validate(&self, fence: &Fence) -> Result<()> {
        self.device.check_live()?;
        if fence.scoped() || !self.device.same_object(fence.device()) {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(())
    }

    pub fn signal(&self, fence: &Fence, value: u64) -> Result<()> {
        self.validate(fence)?;
        self.enqueue(Record::Signal(fence.timeline.clone(), value))
    }

    pub fn wait(&self, fence: &Fence, value: u64) -> Result<()> {
        self.validate(fence)?;
        self.wait_timeline(&fence.timeline, value, false).map(drop)
    }

    /// A wrapper can observe the scheduled wait for parking. The lane owns
    /// the one-shot observation, including the point at which a rewind matters.
    pub(crate) fn wait_timeline(
        &self,
        timeline: &Timeline,
        value: u64,
        observe: bool,
    ) -> Result<Option<BlitCompletion>> {
        let ready = if self.has_pending_work() {
            let ready = observe.then(BlitCompletion::default);
            self.enqueue(Record::Wait(timeline.clone(), value, ready.clone()))?;
            ready
        } else {
            let wait = timeline.wait(value)?;
            if let Some(result) = wait.result() {
                result?;
                return Ok(None);
            }
            let ready = observe.then(BlitCompletion::default);
            if let Some(done) = ready.clone() {
                wait.on_ready(move || done.complete());
            }
            self.enqueue(Record::Blocked { wait, armed: false })?;
            ready
        };
        Ok(ready)
    }

    /// Report retirement of this exact prefix. Commands behind an unresolved
    /// wait do not have a GPU marker until the lane is eligible again.
    pub(crate) fn interop_checkpoint(queues: &[Self]) -> Result<Option<BlitCompletion>> {
        if let [only] = queues {
            return only.checkpoint();
        }
        let mut prefix = Retirement::default();
        for queue in queues {
            if let Some(marker) = queue.checkpoint()? {
                prefix.track(marker);
            }
        }
        Ok(prefix.marker())
    }

    fn checkpoint(&self) -> Result<Option<BlitCompletion>> {
        if !self.has_pending_work() {
            return Ok(self.lane.retirement.borrow_mut().marker());
        }
        let checkpoint = BlitCompletion::default();
        self.enqueue(Record::Checkpoint(checkpoint.clone()))?;
        Ok(Some(checkpoint))
    }

    pub(crate) fn has_pending_work(&self) -> bool {
        !self.lane.records.borrow().is_empty()
    }

    /// A parked wrapper has no renderer. It can consume satisfied waits and
    /// sleep on the first unresolved one, but must resume on the renderer
    /// owner for a command, signal or checkpoint. Leave the last record in
    /// place so only the scheduler adds and removes active lanes.
    pub(crate) fn wait_dependency(&self, until: &BlitCompletion) -> Result<Option<BlitCompletion>> {
        self.device.check_live()?;
        while !until.is_complete() {
            let mut records = self.lane.records.borrow_mut();
            let Some((_, head)) = records.front_mut() else {
                break;
            };
            if let Some(observe) = head.arm_wait()? {
                drop(records);
                observe();
                self.device.check_live()?;
                continue;
            }
            let Record::Blocked { wait, .. } = head else {
                return Err(Error::WAS_STILL_DRAWING);
            };
            let Some(result) = wait.result() else {
                return Ok(wait.completion());
            };
            result?;
            if records.len() == 1 {
                break;
            }
            records.pop_front();
        }
        Ok(None)
    }

    pub(crate) fn lane_id(&self) -> u64 {
        self.lane.id
    }

    // A failed return must never add a prefix of the caller's fence list.
    pub(super) fn accept_return(
        &self,
        waits: &[(&Fence, u64)],
        publish: impl FnOnce(),
    ) -> Result<()> {
        self.device.check_live()?;
        for (fence, _) in waits {
            self.validate(fence)?;
        }
        let queues = self.device.queues();
        let mut records = self.lane.records.borrow_mut();
        let mut added = Vec::new();
        added
            .try_reserve_exact(waits.len())
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        for &(fence, value) in waits {
            let record = if records.is_empty() && added.is_empty() {
                let wait = fence.wait(value)?;
                if let Some(result) = wait.result() {
                    result?;
                    continue;
                }
                Record::Blocked { wait, armed: false }
            } else {
                Record::Wait(fence.timeline.clone(), value, None)
            };
            added.push((queues.next_ticket()?, record));
        }
        if added.is_empty() {
            publish();
            return Ok(());
        }
        records
            .try_reserve(added.len())
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        if records.is_empty() {
            let mut active = queues.active.borrow_mut();
            active.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
            active.push(self.lane.clone());
        }
        records.extend(added);
        publish();
        drop(records);
        queues.changed.notify();
        Ok(())
    }

    pub(crate) fn track_present(&self, receipt: &BlitCompletion) {
        self.lane.retirement.borrow_mut().track(receipt.clone());
    }

    pub fn prepare_present(&self, renderer: &mut impl Renderer) -> Result<()> {
        if self.kind() != QueueType::Direct {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.device.submit(renderer)?;
        if self.has_pending_work() {
            return Err(Error::WAS_STILL_DRAWING);
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Scheduler {
    active: RefCell<Vec<Rc<Lane>>>,
    ticket: Cell<u64>,
    submitting: Cell<bool>,
    changed: Arc<Changes>,
    #[cfg(not(target_arch = "wasm32"))]
    in_flight: RefCell<VecDeque<(BlitCompletion, Box<dyn std::any::Any>)>>,
}

#[derive(Default)]
struct Changes(Mutex<Option<BlitCompletion>>);

impl Changes {
    fn notify(&self) {
        let pending = self.0.lock().unwrap().take();
        if let Some(wake) = pending {
            wake.complete();
        }
    }
}

impl Scheduler {
    pub(super) fn pending_commands(&self, lane: u64) -> bool {
        self.active
            .borrow()
            .iter()
            .find(|q| q.id == lane)
            .is_some_and(|q| {
                q.records
                    .borrow()
                    .iter()
                    .any(|(_, record)| matches!(record, Record::Commands(_) | Record::Mapping(_)))
            })
    }

    // Lane identities cannot be recycled while a pending split barrier names one.
    fn next_ticket(&self) -> Result<u64> {
        let ticket = self
            .ticket
            .get()
            .checked_add(1)
            .ok_or(Error::OUT_OF_MEMORY)?;
        self.ticket.set(ticket);
        Ok(ticket)
    }

    fn next(&self) -> Result<Option<(Rc<Lane>, Record)>> {
        'select: loop {
            let mut active = self.active.borrow_mut();
            let mut choice = None;
            for (index, lane) in active.iter().enumerate() {
                let mut records = lane.records.borrow_mut();
                let (ticket, head) = records.front_mut().unwrap();
                if let Some(observe) = head.arm_wait()? {
                    drop(records);
                    drop(active);
                    observe();
                    continue 'select;
                }
                if let Record::Blocked { wait, .. } = head {
                    let Some(result) = wait.result() else {
                        continue;
                    };
                    result?;
                }
                let rank = (Reverse(lane.priority), *ticket, index);
                if choice.is_none_or(|previous| rank < previous) {
                    choice = Some(rank);
                }
            }
            let Some((_, _, index)) = choice else {
                return Ok(None);
            };
            let lane = active[index].clone();
            let (_, record) = lane.records.borrow_mut().pop_front().unwrap();
            if lane.records.borrow().is_empty() {
                active.swap_remove(index);
            }
            return Ok(Some((lane, record)));
        }
    }

    pub(super) fn cancel(&self) {
        let cancelled = self.active.take();
        for lane in cancelled {
            drop(lane.records.take());
        }
        #[cfg(not(target_arch = "wasm32"))]
        drop(self.in_flight.take());
        self.changed.notify();
    }
}

#[derive(Default)]
struct Batch {
    lanes: Vec<Rc<Lane>>,
    groups: Vec<Group>,
}

impl Batch {
    fn encode(
        &mut self,
        device: &Device,
        lane: Rc<Lane>,
        mut group: Group,
        renderer: &mut impl Renderer,
    ) -> Result<()> {
        self.groups
            .try_reserve(1)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        if !lane.dirty.get() {
            self.lanes
                .try_reserve(1)
                .map_err(|_| Error::OUT_OF_MEMORY)?;
        }
        let (leases, fences) = group.execute_observed(renderer, |receipt| {
            lane.retirement.borrow_mut().track(receipt)
        })?;
        group.tile_leases = leases;
        self.groups.push(group);
        if !lane.dirty.replace(true) {
            self.lanes.push(lane.clone());
        }
        if !fences.empty() {
            // Publish only after the complete execution group validates and
            // its GPU work and readbacks have a retirement boundary.
            fences.publish(lane.id, self.marker(device, renderer, &lane)?)?;
        }
        Ok(())
    }

    fn marker(
        &mut self,
        device: &Device,
        renderer: &mut impl Renderer,
        lane: &Lane,
    ) -> Result<Option<BlitCompletion>> {
        if lane.dirty.get() {
            self.finish(device, renderer)?;
        }
        Ok(lane.retirement.borrow_mut().marker())
    }

    fn finish(&mut self, device: &Device, renderer: &mut impl Renderer) -> Result<()> {
        if self.groups.is_empty() {
            return Ok(());
        }
        // After encoding, a missing retirement boundary cannot safely be retried
        // or replaced by a marker for an earlier prefix.
        let marker = renderer.blit_completion().map_err(|_| {
            device
                .dxgi_device()
                .loss()
                .report_reason(crate::graphics::DeviceLossReason::DriverInternal);
            Error::DEVICE_REMOVED
        })?;
        for lane in self.lanes.drain(..) {
            lane.dirty.set(false);
            let mut retirement = lane.retirement.borrow_mut();
            retirement.commands = marker.clone();
            retirement.joined = None;
        }
        if let Some(marker) = marker {
            device.hold_until_retired(marker, std::mem::take(&mut self.groups));
        } else {
            self.groups.clear();
        }
        Ok(())
    }
}

impl Device {
    // Guest objects can be released or remapped while their submission is
    // running. Only the renderer receipt or device loss retires those leases.
    pub(super) fn hold_until_retired<T: 'static>(&self, marker: BlitCompletion, leases: T) {
        if marker.is_complete() {
            return;
        }
        #[cfg(target_arch = "wasm32")]
        {
            let loss = self.dxgi_device().loss().clone();
            wasm_bindgen_futures::spawn_local(async move {
                let _ = loss.while_live(marker.wait()).await;
                drop(leases);
            });
        }
        #[cfg(not(target_arch = "wasm32"))]
        self.queues()
            .in_flight
            .borrow_mut()
            .push_back((marker, Box::new(leases)));
    }

    /// Drain eligible heads only. The host can await queue_progress without borrowing the renderer.
    pub fn submit(&self, renderer: &mut impl Renderer) -> Result<()> {
        self.check_live()?;
        self.dxgi_device().check_renderer(renderer)?;
        let scheduler = self.queues();
        if scheduler.submitting.replace(true) {
            return Err(Error::WAS_STILL_DRAWING);
        }
        #[cfg(not(target_arch = "wasm32"))]
        self.retire_completed();
        let mut batch = Batch::default();
        let result = (|| {
            while let Some((lane, record)) = scheduler.next()? {
                self.check_live()?;
                match record {
                    Record::Commands(group) => batch.encode(self, lane, group, renderer)?,
                    Record::Mapping(mapping) => {
                        renderer.submit_pending()?;
                        mapping.apply()?;
                    }
                    Record::Signal(timeline, value) => {
                        timeline.signal_after(value, batch.marker(self, renderer, &lane)?)?;
                    }
                    Record::Checkpoint(done) => match batch.marker(self, renderer, &lane)? {
                        Some(marker) => marker.on_complete(move || done.complete()),
                        None => done.complete(),
                    },
                    Record::Blocked { .. } => (),
                    Record::Wait(..) => unreachable!(),
                }
            }
            Ok(())
        })();
        let completed = self
            .check_live()
            .and_then(|()| batch.finish(self, renderer));
        scheduler.submitting.set(false);
        self.check_live()?;
        result.and(completed)
    }

    /// Pump native completion receipts when the host is idle. WebGPU retires
    /// resources on its local executor. A native completion can arrive from a
    /// different thread, so group storage must be released on the owning worker.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn retire_completed(&self) {
        let pending = &self.queues().in_flight;
        loop {
            let mut held = pending.borrow_mut();
            if !held.front().is_some_and(|(m, _)| m.is_complete()) {
                return;
            }
            let retired = held.pop_front();
            drop(held);
            // Dropping the last charge can notify a reentrant host.
            drop(retired);
        }
    }

    pub fn has_pending_work(&self) -> bool {
        !self.queues().active.borrow().is_empty()
    }

    pub async fn queue_progress(&self) -> Result<()> {
        self.check_live()?;
        let queues = self.queues();
        // Check after publishing the observer so a racing completion cannot be lost.
        let change = queues
            .changed
            .0
            .lock()
            .unwrap()
            .get_or_insert_with(BlitCompletion::default)
            .clone();
        let ready = {
            let active = queues.active.borrow();
            active.is_empty()
                || active.iter().any(|lane| {
                    let mut records = lane.records.borrow_mut();
                    let Some((_, Record::Blocked { wait, armed })) = records.front_mut() else {
                        return true;
                    };
                    if !*armed {
                        *armed = true;
                        let changed = queues.changed.clone();
                        wait.on_ready(move || changed.notify());
                    }
                    wait.is_ready()
                })
        };
        if ready {
            queues.changed.notify();
        }
        self.dxgi_device().loss().while_live(change.wait()).await?;
        self.check_live()
    }
}

#[cfg(test)]
mod tests;
