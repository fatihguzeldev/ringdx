use super::{Error, Monitor, MonitorDesc, OutputClaim, Result};
use crate::graphics::PixelFormat;
use std::{cell::Cell, rc::Rc};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ModeChange<T> {
    Complete(T),
    InProgress,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DisplayMode {
    pub extent: [u32; 2],
    pub refresh: [u32; 2],
    pub format: Option<PixelFormat>,
    pub scanline_ordering: u32,
    pub scaling: u32,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FrameStatistics {
    pub present_count: u32,
    pub present_refresh_count: u32,
    pub sync_refresh_count: u32,
    pub sync_qpc_time: i64,
    pub sync_gpu_time: i64,
}

/// An exclusive display claim owned by the swap chain. Dropping the lease
/// releases any claim still held, even during guest teardown.
pub trait FullscreenLease {
    fn is_active(&self) -> bool;

    fn leave(&mut self) -> Result<ModeChange<()>>;

    fn change_output(&mut self, _target: &MonitorDesc) -> Result<ModeChange<()>> {
        Err(Error::NOT_CURRENTLY_AVAILABLE)
    }

    fn resize_target(&mut self, _mode: DisplayMode) -> Result<ModeChange<[u32; 2]>> {
        Err(Error::NOT_CURRENTLY_AVAILABLE)
    }

    fn frame_statistics(&self) -> Result<FrameStatistics> {
        Err(Error::UNSUPPORTED)
    }
}

pub(crate) struct FullscreenState {
    pub monitor: Rc<Monitor>,
    pub lease: Box<dyn FullscreenLease>,
    pub claim: OutputClaim,
    pub rotation: u32,
    statistics_disjoint: Cell<bool>,
}

impl FullscreenState {
    pub fn new(
        monitor: Rc<Monitor>,
        lease: Box<dyn FullscreenLease>,
        claim: OutputClaim,
        rotation: u32,
    ) -> Self {
        Self {
            monitor,
            lease,
            claim,
            rotation,
            statistics_disjoint: Cell::new(true),
        }
    }

    pub fn invalidate_statistics(&self) {
        self.statistics_disjoint.set(true);
    }

    pub fn frame_statistics(&self) -> Result<FrameStatistics> {
        let observed = self.lease.frame_statistics();
        if !self.lease.is_active() || !self.claim.is_live() {
            return Err(Error::FRAME_STATISTICS_DISJOINT);
        }
        match observed {
            Ok(_) if self.statistics_disjoint.replace(false) => {
                Err(Error::FRAME_STATISTICS_DISJOINT)
            }
            Err(Error::FRAME_STATISTICS_DISJOINT) => {
                self.statistics_disjoint.set(false);
                observed
            }
            Err(Error::UNSUPPORTED | Error::NOT_CURRENTLY_AVAILABLE) => {
                self.invalidate_statistics();
                Err(Error::FRAME_STATISTICS_DISJOINT)
            }
            _ => observed,
        }
    }
}
