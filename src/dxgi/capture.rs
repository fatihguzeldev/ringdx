use super::{Device, DisplayMode, Error, Monitor, Result};
use crate::graphics::{BlitCompletion, Image, PixelFormat, Rect};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    future::{Future, poll_fn},
    pin::{Pin, pin},
    rc::Rc,
    task::Poll,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CaptureDesc {
    pub mode: DisplayMode,
    pub rotation: u32,
    pub system_memory: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CaptureMove {
    pub origin: [i32; 2],
    pub destination: Rect,
}

pub struct CaptureCursorShape {
    pub kind: u32,
    pub extent: [u32; 2],
    pub pitch: u32,
    pub hotspot: [i32; 2],
    pub bytes: Vec<u8>,
}

/// A sealed desktop image and metadata from the same compositor observation.
pub struct CaptureFrame {
    pub sequence: u64,
    pub image: Image,
    pub present_time: i64,
    pub mouse_time: i64,
    pub accumulated: u32,
    pub rects_coalesced: bool,
    pub protected_masked_out: bool,
    pub cursor: Option<[i32; 2]>,
    pub cursor_shape: Option<CaptureCursorShape>,
    pub moves: Vec<CaptureMove>,
    pub dirty: Option<Vec<Rect>>,
}

pub enum CapturePoll {
    Frame(Box<CaptureFrame>),
    Pending(BlitCompletion),
}

/// Supplies only the authorized virtual desktop. Returning a pending receipt
/// subscribes to the next update or authority loss atomically with the poll.
pub trait CaptureSource {
    fn description(&self) -> CaptureDesc;
    fn poll(&self, after: u64) -> Result<CapturePoll>;
}

#[derive(Default)]
pub(super) struct CaptureSessions(RefCell<HashMap<u64, Vec<usize>>>);

impl CaptureSessions {
    pub(crate) fn claim(
        self: &Rc<Self>,
        process: u64,
        monitor: Rc<Monitor>,
        device: Device,
        source: Box<dyn CaptureSource>,
    ) -> Result<CaptureSession> {
        device.check_live()?;
        if !monitor.is_connected() {
            return Err(Error::ACCESS_LOST);
        }
        if monitor.adapter.desc().luid != device.adapter().desc().luid
            || !device.adapter().same_session(&monitor.adapter)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let desc = source.description();
        if desc.mode.format != Some(PixelFormat::Argb8888)
            || desc.mode.extent.contains(&0)
            || desc
                .mode
                .extent
                .iter()
                .any(|extent| *extent > i32::MAX as u32)
            || desc.rotation > 4
        {
            return Err(Error::UNSUPPORTED);
        }
        let output = monitor.output_identity();
        let mut applications = self.0.borrow_mut();
        if !applications.contains_key(&process) && applications.len() >= 4 {
            return Err(Error::NOT_CURRENTLY_AVAILABLE);
        }
        applications
            .try_reserve(1)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        if let Some(outputs) = applications.get_mut(&process) {
            if outputs.contains(&output) {
                return Err(Error::INVALID_ARGUMENT);
            }
            outputs.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
            outputs.push(output);
        } else {
            applications.insert(process, vec![output]);
        }
        Ok(CaptureSession {
            sessions: Rc::clone(self),
            process,
            monitor,
            device,
            source,
            desc,
            observed: Cell::new(0),
            pending: Cell::new(false),
            frame: RefCell::new(None),
            mapping: Cell::new(None),
            closed: BlitCompletion::default(),
        })
    }
}

pub(crate) struct CaptureSession {
    sessions: Rc<CaptureSessions>,
    process: u64,
    monitor: Rc<Monitor>,
    device: Device,
    source: Box<dyn CaptureSource>,
    desc: CaptureDesc,
    observed: Cell<u64>,
    pending: Cell<bool>,
    frame: RefCell<Option<Box<CaptureFrame>>>,
    mapping: Cell<Option<u64>>,
    closed: BlitCompletion,
}

impl CaptureSession {
    pub fn description(&self) -> CaptureDesc {
        self.desc
    }

    pub fn begin(self: &Rc<Self>) -> Result<CaptureAcquire> {
        self.check_live()?;
        if self.frame.borrow().is_some() || self.pending.replace(true) {
            return Err(Error::INVALID_CALL);
        }
        Ok(CaptureAcquire {
            source: Rc::clone(self),
        })
    }

    pub fn inspect<T>(&self, read: impl FnOnce(&CaptureFrame) -> Result<T>) -> Result<T> {
        self.check_live()?;
        let frame = self.frame.borrow();
        read(frame.as_deref().ok_or(Error::INVALID_CALL)?)
    }

    pub fn release_frame(&self) -> Result<()> {
        self.check_live()?;
        if self.mapping.get().is_some() || self.frame.borrow_mut().take().is_none() {
            return Err(Error::INVALID_CALL);
        }
        Ok(())
    }

    pub fn mapping(&self) -> Option<u64> {
        self.mapping.get()
    }
    pub fn set_mapping(&self, address: u64) {
        self.mapping.set(Some(address));
    }
    pub fn take_mapping(&self) -> Option<u64> {
        self.mapping.take()
    }

    fn check_live(&self) -> Result<()> {
        if self.closed.is_complete()
            || !self.monitor.is_connected()
            || self.device.check_live().is_err()
            || self.source.description() != self.desc
        {
            return Err(Error::ACCESS_LOST);
        }
        Ok(())
    }

    pub fn close(&self) {
        if self.closed.is_complete() {
            return;
        }
        {
            let mut applications = self.sessions.0.borrow_mut();
            if let Some(outputs) = applications.get_mut(&self.process) {
                outputs.retain(|&output| output != self.monitor.output_identity());
                if outputs.is_empty() {
                    applications.remove(&self.process);
                }
            }
        }
        self.frame.borrow_mut().take();
        self.closed.complete();
    }

    fn validate_frame(&self, frame: &mut CaptureFrame) -> Result<()> {
        if frame.sequence <= self.observed.get()
            || frame.image.sample_count() != 1
            || frame.image.format() != PixelFormat::Argb8888
            || [frame.image.width(), frame.image.height()] != self.desc.mode.extent
            || self.desc.system_memory && !frame.image.cpu_is_current()
        {
            return Err(Error::ACCESS_LOST);
        }
        let bounds = frame.image.bounds();
        let inside = |rect: Rect| {
            rect.left < rect.right
                && rect.top < rect.bottom
                && rect.right <= bounds.right
                && rect.bottom <= bounds.bottom
        };
        let known = frame
            .dirty
            .as_ref()
            .is_some_and(|rects| rects.iter().copied().all(inside))
            && frame.moves.iter().all(|delta| {
                let target = delta.destination;
                let [x, y] = delta.origin;
                inside(target)
                    && x >= 0
                    && y >= 0
                    && (x as u32)
                        .checked_add(target.right - target.left)
                        .is_some_and(|end| end <= bounds.right)
                    && (y as u32)
                        .checked_add(target.bottom - target.top)
                        .is_some_and(|end| end <= bounds.bottom)
            });
        if !known {
            frame.moves.clear();
            frame.dirty = Some(vec![bounds]);
            frame.rects_coalesced = true;
        }
        Ok(())
    }
}

impl Drop for CaptureSession {
    fn drop(&mut self) {
        self.close();
    }
}

pub(crate) struct CaptureAcquire {
    source: Rc<CaptureSession>,
}

impl CaptureAcquire {
    pub fn poll_frame(&self) -> Result<CapturePoll> {
        self.source.check_live()?;
        let mut observation = self.source.source.poll(self.source.observed.get())?;
        if let CapturePoll::Frame(frame) = &mut observation {
            self.source.check_live()?;
            self.source.validate_frame(frame)?;
        }
        Ok(observation)
    }

    pub fn check_live(&self) -> Result<()> {
        self.source.check_live()
    }

    pub async fn wait(
        &self,
        mut observation: CapturePoll,
        mut deadline: Pin<&mut dyn Future<Output = ()>>,
    ) -> Result<Box<CaptureFrame>> {
        let operation = async {
            loop {
                match observation {
                    CapturePoll::Frame(frame) => return Ok(frame),
                    CapturePoll::Pending(receipt) => {
                        let retirement = self
                            .source
                            .monitor
                            .retirement_notice()
                            .ok_or(Error::ACCESS_LOST)?;
                        let mut available = pin!(receipt.wait_or(&retirement));
                        let mut closed = pin!(self.source.closed.wait());
                        poll_fn(|cx| {
                            if closed.as_mut().poll(cx).is_ready() {
                                Poll::Ready(Err(Error::ACCESS_LOST))
                            } else if available.as_mut().poll(cx).is_ready() {
                                Poll::Ready(Ok(()))
                            } else if deadline.as_mut().poll(cx).is_ready() {
                                Poll::Ready(Err(Error::WAIT_TIMEOUT))
                            } else {
                                Poll::Pending
                            }
                        })
                        .await?;
                        observation = self.poll_frame()?;
                    }
                }
            }
        };
        if let Some(loss) = self.source.device.backend() {
            loss.while_live(operation)
                .await
                .map_err(|_| Error::ACCESS_LOST)?
        } else {
            operation.await
        }
    }

    pub fn publish(self, frame: Box<CaptureFrame>) {
        self.source.observed.set(frame.sequence);
        *self.source.frame.borrow_mut() = Some(frame);
    }
}

impl Drop for CaptureAcquire {
    fn drop(&mut self) {
        self.source.pending.set(false);
    }
}
