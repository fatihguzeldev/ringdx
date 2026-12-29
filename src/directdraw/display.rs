use super::{DirectDraw, Error, Version};
#[path = "display_modes.rs"]
mod modes;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CooperativeLevel {
    Normal { window: Option<u64> },
    Exclusive { window: u64 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DisplayMode {
    pub width: u32,
    pub height: u32,
    pub bits: u32,
    pub refresh: u32,
}
impl DisplayMode {
    pub const fn new(width: u32, height: u32, bits: u32, refresh: u32) -> Self {
        Self {
            width,
            height,
            bits,
            refresh,
        }
    }
    pub(crate) fn scan_position(self, nanos_since_epoch: u64) -> ScanPosition {
        let phase = (u128::from(nanos_since_epoch) * u128::from(self.refresh)) % 1_000_000_000;
        let lines = u128::from(self.height) + 1;
        let line = (phase * lines / 1_000_000_000) as u32;
        if line >= self.height {
            ScanPosition::VerticalBlank
        } else {
            ScanPosition::Line(line)
        }
    }
    pub(crate) fn blank_wait(self, elapsed: u64, begin: bool) -> u64 {
        let hz = u128::from(self.refresh);
        let phase = (u128::from(elapsed) * hz) % 1_000_000_000;
        let blank = (1_000_000_000 * u128::from(self.height)).div_ceil(u128::from(self.height) + 1);
        let target = if begin { blank } else { 0 };
        let delta = if target > phase {
            target - phase
        } else {
            1_000_000_000 + target - phase
        };
        delta.div_ceil(hz) as u64
    }
    pub(super) fn valid(self) -> bool {
        self.width > 0
            && self.height > 0
            && self.width <= i32::MAX as u32
            && self.height <= i32::MAX as u32
            && self.refresh > 0
            && matches!(self.bits, 8 | 16 | 32)
    }
}
pub(super) fn default_modes() -> Vec<DisplayMode> {
    let mut modes = Vec::new();
    for (width, height) in [
        (320, 200),
        (320, 240),
        (640, 480),
        (800, 600),
        (1024, 768),
        (1280, 720),
        (1920, 1080),
    ] {
        for bits in [8, 16, 32] {
            modes.push(DisplayMode::new(width, height, bits, 60))
        }
    }
    modes
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScanPosition {
    Line(u32),
    VerticalBlank,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModeVote {
    Poll,
    Passed,
    Failed,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModeTestResult {
    NewMode(DisplayMode),
    Waiting(u32),
    Finished,
}
impl ModeTestResult {
    pub fn hresult(self) -> i32 {
        match self {
            Self::NewMode(_) => 0x8876_02b5u32 as i32, // DDERR_NEWMODE
            Self::Finished => 0x8876_02b4u32 as i32,   // DDERR_TESTFINISHED
            Self::Waiting(_) => 0,
        }
    }
}
pub(super) struct ModeTest {
    pending: Vec<DisplayMode>,
    index: usize,
    started_ms: u64,
}

impl DirectDraw {
    pub fn set_cooperative_flags(&self, window: Option<u64>, flags: u32) -> Result<(), Error> {
        const FULLSCREEN: u32 = 1;
        const NORMAL: u32 = 8;
        const EXCLUSIVE: u32 = 16;
        const FULLSCREEN_EXCLUSIVE: u32 = FULLSCREEN | EXCLUSIVE;
        const MODE_X: u32 = 64;
        const WINDOW_MANAGEMENT: u32 = 0x380;
        const FPU: u32 = 0x1800;
        if flags & !0x1fdf != 0 || flags & FPU == FPU {
            return Err(Error::InvalidParams);
        }
        if flags & WINDOW_MANAGEMENT != 0 {
            return Err(Error::Unsupported);
        }
        match flags & (FULLSCREEN | NORMAL | EXCLUSIVE) {
            NORMAL if flags & MODE_X == 0 => {
                self.set_cooperative_level(CooperativeLevel::Normal { window })
            }
            FULLSCREEN_EXCLUSIVE => self.set_cooperative_level(CooperativeLevel::Exclusive {
                window: window.ok_or(Error::InvalidParams)?,
            }),
            _ => Err(Error::InvalidParams),
        }
    }
    pub fn display_modes(&self) -> &[DisplayMode] {
        &self.inner.adapter.modes
    }
    pub fn display_mode(&self) -> DisplayMode {
        self.inner.adapter.mode.get()
    }
    pub fn set_cooperative_level(&self, level: CooperativeLevel) -> Result<(), Error> {
        if matches!(
            level,
            CooperativeLevel::Exclusive { window: 0 }
                | CooperativeLevel::Normal { window: Some(0) }
        ) {
            return Err(Error::InvalidParams);
        }
        let adapter = &self.inner.adapter;
        match level {
            CooperativeLevel::Exclusive { .. } if self.inner.active.get() => {
                if adapter
                    .exclusive_owner
                    .get()
                    .is_some_and(|owner| owner != self.id())
                {
                    return Err(Error::ExclusiveAlreadySet);
                }
                adapter.exclusive_owner.set(Some(self.id()));
            }
            CooperativeLevel::Normal { .. } if adapter.exclusive_owner.get() == Some(self.id()) => {
                self.apply_mode(adapter.default_mode)?;
                self.inner.preferred_mode.set(adapter.default_mode);
                adapter.exclusive_owner.set(None);
            }
            _ => (),
        }
        self.inner.cooperative.set(Some(level));
        Ok(())
    }
    pub fn cooperative_level(&self) -> Option<CooperativeLevel> {
        self.inner.cooperative.get()
    }
    pub fn set_active(&self, active: bool) {
        if self.inner.active.replace(active) == active {
            return;
        }
        *self.inner.mode_test.borrow_mut() = None;
        if !matches!(
            self.cooperative_level(),
            Some(CooperativeLevel::Exclusive { .. })
        ) {
            return;
        }
        let adapter = &self.inner.adapter;
        if !active && adapter.exclusive_owner.get() == Some(self.id()) {
            adapter.exclusive_owner.set(None);
            adapter.publish_mode(adapter.default_mode);
            self.invalidate_video_surfaces();
        } else if active && adapter.exclusive_owner.get().is_none() {
            adapter.exclusive_owner.set(Some(self.id()));
            adapter.publish_mode(self.inner.preferred_mode.get());
        }
    }
    pub fn test_cooperative_level(&self) -> Result<(), Error> {
        self.check_ownership()?;
        if self
            .inner
            .surfaces
            .borrow()
            .iter()
            .filter_map(std::rc::Weak::upgrade)
            .any(|s| s.wrong_mode())
        {
            return Err(Error::WrongMode);
        }
        Ok(())
    }
    // Changing or restoring the mode is precisely how a caller can recover
    // from an incompatible primary. Only activation and ownership gate it.
    pub(super) fn check_ownership(&self) -> Result<(), Error> {
        let owner = self.inner.adapter.exclusive_owner.get();
        match self.cooperative_level() {
            None => Err(Error::NoCooperativeLevel),
            Some(CooperativeLevel::Exclusive { .. })
                if !self.inner.active.get() || owner != Some(self.id()) =>
            {
                Err(Error::NoExclusiveMode)
            }
            Some(CooperativeLevel::Normal { .. }) if owner.is_some() => {
                Err(Error::ExclusiveAlreadySet)
            }
            _ => Ok(()),
        }
    }
    fn invalidate_video_surfaces(&self) {
        for s in self.live_surfaces() {
            if !s.descriptor().system_memory && !s.descriptor().managed {
                s.lose()
            }
        }
    }
    pub fn set_display_mode(
        &self,
        width: u32,
        height: u32,
        bits: u32,
        refresh: u32,
    ) -> Result<(), Error> {
        self.check_ownership()?;
        if !matches!(
            self.cooperative_level(),
            Some(CooperativeLevel::Exclusive { .. })
        ) {
            return Err(Error::NoExclusiveMode);
        }
        let adapter = &self.inner.adapter;
        let mode = std::iter::once(adapter.default_mode)
            .chain(adapter.modes.iter().copied())
            .find(|m| {
                m.width == width
                    && m.height == height
                    && m.bits == bits
                    && (refresh == 0 || m.refresh == refresh)
            })
            .ok_or(Error::InvalidMode)?;
        self.apply_mode(mode)?;
        self.inner.preferred_mode.set(mode);
        Ok(())
    }
    pub fn set_display_mode_flags(
        &self,
        width: u32,
        height: u32,
        bits: u32,
        refresh: u32,
        flags: u32,
    ) -> Result<(), Error> {
        if flags & !1 != 0 || (self.version() == Version::V1 && (flags != 0 || refresh != 0)) {
            return Err(Error::InvalidParams);
        }
        if flags == 1 && (width, height, bits) != (320, 200, 8) {
            return Err(Error::InvalidMode);
        }
        self.set_display_mode(width, height, bits, refresh)
    }
    fn apply_mode(&self, mode: DisplayMode) -> Result<(), Error> {
        self.inner.adapter.apply_mode(mode)
    }
    pub fn restore_display_mode(&self) -> Result<(), Error> {
        self.check_ownership()?;
        if self.inner.adapter.exclusive_owner.get() != Some(self.id()) {
            return Err(Error::NoExclusiveMode);
        }
        self.apply_mode(self.inner.adapter.default_mode)?;
        self.inner
            .preferred_mode
            .set(self.inner.adapter.default_mode);
        Ok(())
    }
    pub fn scan_position(&self, nanos_since_epoch: u64) -> ScanPosition {
        let mode = self.display_mode();
        mode.scan_position(nanos_since_epoch)
    }
    pub fn scan_line(&self, elapsed: u64) -> Result<u32, Error> {
        match self.scan_position(elapsed) {
            ScanPosition::Line(line) => Ok(line),
            ScanPosition::VerticalBlank => Err(Error::VerticalBlank),
        }
    }
    pub fn vertical_blank_status(&self, elapsed: u64) -> bool {
        self.scan_position(elapsed) == ScanPosition::VerticalBlank
    }
    pub fn monitor_frequency(&self) -> u32 {
        self.display_mode().refresh
    }
    /// The host suspends the caller for the returned number of nanoseconds.
    pub fn wait_for_vertical_blank(
        &self,
        flags: u32,
        _event: u64,
        elapsed: u64,
    ) -> Result<u64, Error> {
        match flags {
            1 | 4 => Ok(self.vertical_blank_wait_ns(elapsed, flags == 1)),
            2 => Err(Error::Unsupported),
            _ => Err(Error::InvalidParams),
        }
    }
    pub fn vertical_blank_wait_ns(&self, elapsed: u64, begin: bool) -> u64 {
        let mode = self.display_mode();
        mode.blank_wait(elapsed, begin)
    }
    pub fn start_mode_test(
        &self,
        sizes: &[(u32, u32)],
        now_ms: u64,
    ) -> Result<ModeTestResult, Error> {
        if self.version != Version::V7 {
            return Err(Error::Unsupported);
        }
        if sizes.is_empty() {
            return Err(Error::InvalidParams);
        }
        let depth = self.display_mode().bits;
        let mut pending = Vec::new();
        for &(w, h) in sizes {
            if w == 0 || h == 0 {
                return Err(Error::InvalidParams);
            }
            for &mode in self
                .inner
                .adapter
                .modes
                .iter()
                .rev()
                .filter(|m| m.width == w && m.height == h && m.bits == depth)
            {
                if !pending.contains(&mode) {
                    pending.push(mode)
                }
            }
        }
        let Some(&first) = pending.first() else {
            *self.inner.mode_test.borrow_mut() = None;
            return Ok(ModeTestResult::Finished);
        };
        *self.inner.mode_test.borrow_mut() = Some(ModeTest {
            pending,
            index: 0,
            started_ms: now_ms,
        });
        Ok(ModeTestResult::NewMode(first))
    }
    pub fn evaluate_mode_flags(&self, flags: u32, now_ms: u64) -> Result<ModeTestResult, Error> {
        let vote = match flags {
            0 => ModeVote::Poll,
            1 => ModeVote::Passed,
            2 => ModeVote::Failed,
            _ => return Err(Error::InvalidParams),
        };
        self.evaluate_mode(vote, now_ms)
    }
    pub fn evaluate_mode(&self, vote: ModeVote, now_ms: u64) -> Result<ModeTestResult, Error> {
        if self.version != Version::V7 {
            return Err(Error::Unsupported);
        }
        let mut slot = self.inner.mode_test.borrow_mut();
        let test = slot.as_mut().ok_or(Error::InvalidParams)?;
        let current = test.pending[test.index];
        // DX7 SDK, IDirectDraw7::EvaluateMode: once the 15 seconds have
        // elapsed, expiry overrides dwFlags. Use the same logical deadline
        // for all three flags, irrespective of the host's timer granularity.
        let remaining = 15_000u64.saturating_sub(now_ms.saturating_sub(test.started_ms));
        if remaining != 0 && vote == ModeVote::Poll {
            return Ok(ModeTestResult::Waiting(remaining.div_ceil(1000) as u32));
        }
        test.index += 1;
        if remaining != 0 && vote == ModeVote::Passed {
            while test
                .pending
                .get(test.index)
                .is_some_and(|m| m.width == current.width && m.height == current.height)
            {
                test.index += 1
            }
        }
        if let Some(&next) = test.pending.get(test.index) {
            test.started_ms = now_ms;
            Ok(ModeTestResult::NewMode(next))
        } else {
            *slot = None;
            Ok(ModeTestResult::Finished)
        }
    }
}

impl super::adapter::Adapter {
    pub(super) fn apply_mode(&self, mode: DisplayMode) -> Result<(), Error> {
        if self.mode.get() == mode {
            return Ok(());
        }
        let mut buffers = 0u64;
        for surface in self
            .live_factories()
            .iter()
            .flat_map(DirectDraw::live_surfaces)
        {
            let d = surface.descriptor();
            if d.system_memory || d.managed || surface.is_lost() {
                continue;
            }
            if surface.backing_image()?.leased() {
                return Err(Error::SurfaceBusy);
            }
            if d.role == super::Role::Primary {
                buffers = buffers
                    .checked_add(1 + u64::from(d.back_buffers))
                    .ok_or(Error::OutOfVideoMemory)?;
            }
        }
        // Admission overlaps the old chain and queued GPU charges with the
        // replacement extent. CreateSurface/Restore then owns the actual images.
        let pitch = (u64::from(mode.width) * u64::from(mode.bits / 8)).next_multiple_of(4);
        let bytes = pitch
            .checked_mul(u64::from(mode.height))
            .and_then(|frame| frame.checked_mul(buffers))
            .ok_or(Error::OutOfVideoMemory)?;
        let _replacement = (bytes != 0)
            .then(|| self.memory.reserve(bytes))
            .transpose()
            .map_err(|_| Error::OutOfVideoMemory)?;
        self.publish_mode(mode);
        Ok(())
    }
    pub(super) fn publish_mode(&self, mode: DisplayMode) {
        if self.mode.replace(mode) != mode {
            self.mode_generation
                .set(self.mode_generation.get().wrapping_add(1));
            for dd in self.live_factories() {
                dd.invalidate_video_surfaces();
                *dd.inner.mode_test.borrow_mut() = None;
            }
        }
    }
}
impl Drop for super::Factory {
    fn drop(&mut self) {
        if self.adapter.exclusive_owner.get() == Some(self.id) {
            self.adapter.exclusive_owner.set(None);
            self.adapter.publish_mode(self.adapter.default_mode);
        }
    }
}
