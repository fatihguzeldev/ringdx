use super::{DisplayMode, Error, Result};
use serde::{Deserialize, Serialize};

pub(crate) const MODE_TEST_DURATION_NS: u64 = 15_000_000_000;
const NS_PER_SECOND: u64 = 1_000_000_000;
const VISIBLE_SCANLINES_PERCENT: u32 = 95;

pub(crate) fn default_modes(max_extent: u32) -> Vec<DisplayMode> {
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
        if width > max_extent || height > max_extent {
            continue;
        }
        for depth in [8, 16, 32] {
            modes.push(DisplayMode {
                width,
                height,
                depth,
                refresh_hz: 60,
            });
        }
    }
    modes
}

pub(crate) fn normalize_modes(modes: &mut Vec<DisplayMode>) -> Result<()> {
    if modes.is_empty() {
        return Err(Error::InvalidMode);
    }
    for mode in &*modes {
        mode.check()?;
    }
    modes.sort_unstable_by_key(|mode| {
        (
            u64::from(mode.width) * u64::from(mode.height),
            mode.width,
            mode.height,
            mode.depth,
            mode.refresh_hz,
        )
    });
    modes.dedup();
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlankEvent {
    Begin,
    End,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Scanline {
    pub line: u32,
    pub in_vertical_blank: bool,
}

fn phase(mode: DisplayMode, epoch_ns: u64, now_ns: u64) -> (u128, u128) {
    let elapsed = u128::from(now_ns.saturating_sub(epoch_ns));
    let ticks = elapsed * u128::from(mode.refresh_hz);
    let second = u128::from(NS_PER_SECOND);
    (ticks / second, ticks % second)
}

pub(crate) fn scanline(mode: DisplayMode, epoch_ns: u64, now_ns: u64) -> Scanline {
    let (_, fraction) = phase(mode, epoch_ns, now_ns);
    let percent = u128::from(VISIBLE_SCANLINES_PERCENT);
    let second = u128::from(NS_PER_SECOND);
    let line = fraction * u128::from(mode.height) * 100 / (second * percent);
    Scanline {
        line: line.min(u128::from(mode.height)) as u32,
        in_vertical_blank: line >= u128::from(mode.height),
    }
}

pub(crate) fn blank_deadline(
    mode: DisplayMode,
    epoch_ns: u64,
    now_ns: u64,
    event: BlankEvent,
) -> u64 {
    let (mut frame, fraction) = phase(mode, epoch_ns, now_ns);
    let second = u128::from(NS_PER_SECOND);
    let begin = second * u128::from(VISIBLE_SCANLINES_PERCENT) / 100;
    let offset = match event {
        BlankEvent::Begin => {
            if fraction >= begin {
                frame += 1;
            }
            begin
        }
        BlankEvent::End => {
            frame += 1;
            0
        }
    };
    let time = (frame * second + offset).div_ceil(u128::from(mode.refresh_hz));
    u64::try_from(u128::from(epoch_ns) + time).unwrap_or(u64::MAX)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModeVerdict {
    Poll,
    Passed,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ModeProgress {
    Pending { seconds: u32 },
    NewMode { mode: DisplayMode },
    Finished,
}

impl ModeProgress {
    pub const fn hresult(self) -> u32 {
        match self {
            Self::Pending { .. } => 0,
            Self::NewMode { .. } => Error::NewMode.hresult(),
            Self::Finished => Error::TestFinished.hresult(),
        }
    }
}

pub(crate) struct ModeTest {
    pub candidates: Vec<DisplayMode>,
    pub index: usize,
    pub deadline_ns: u64,
}

impl ModeTest {
    pub(crate) fn new(
        catalog: &[DisplayMode],
        sizes: &[[u32; 2]],
        depth: u32,
        now_ns: u64,
    ) -> Result<Self> {
        let mut candidates = Vec::new();
        for [width, height] in sizes {
            if *width == 0 || *height == 0 {
                return Err(Error::InvalidParams);
            }
            if candidates
                .iter()
                .any(|m: &DisplayMode| m.width == *width && m.height == *height)
            {
                continue;
            }
            let start = candidates.len();
            candidates.extend(
                catalog
                    .iter()
                    .copied()
                    .filter(|m| m.width == *width && m.height == *height && m.depth == depth),
            );
            candidates[start..].sort_unstable_by_key(|m| std::cmp::Reverse(m.refresh_hz));
        }
        if candidates.is_empty() {
            return Err(Error::NotFound);
        }
        Ok(Self {
            candidates,
            index: 0,
            deadline_ns: now_ns.saturating_add(MODE_TEST_DURATION_NS),
        })
    }

    pub(crate) fn advance(&mut self, verdict: ModeVerdict, now_ns: u64) -> ModeProgress {
        if now_ns < self.deadline_ns && verdict == ModeVerdict::Poll {
            return ModeProgress::Pending {
                seconds: (self.deadline_ns - now_ns).div_ceil(NS_PER_SECOND) as u32,
            };
        }
        let active = self.candidates[self.index];
        self.index += 1;
        if now_ns < self.deadline_ns && verdict == ModeVerdict::Passed {
            while self
                .candidates
                .get(self.index)
                .is_some_and(|m| m.width == active.width && m.height == active.height)
            {
                self.index += 1;
            }
        }
        self.deadline_ns = now_ns.saturating_add(MODE_TEST_DURATION_NS);
        match self.candidates.get(self.index).copied() {
            Some(mode) => ModeProgress::NewMode { mode },
            None => ModeProgress::Finished,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refresh_waits_share_one_timeline() {
        let mode = DisplayMode {
            width: 10,
            height: 10,
            depth: 32,
            refresh_hz: 60,
        };
        let begin = blank_deadline(mode, 100, 100, BlankEvent::Begin);
        let end = blank_deadline(mode, 100, 100, BlankEvent::End);
        assert!(begin < end);
        assert!(!scanline(mode, 100, begin - 1).in_vertical_blank);
        assert!(scanline(mode, 100, begin).in_vertical_blank);
        assert!(!scanline(mode, 100, end).in_vertical_blank);
    }

    #[test]
    fn a_success_skips_lower_rates_and_timeout_supersedes_pass() {
        let first = DisplayMode {
            width: 640,
            height: 480,
            depth: 32,
            refresh_hz: 60,
        };
        let fast = DisplayMode {
            refresh_hz: 100,
            ..first
        };
        let other = DisplayMode {
            width: 800,
            ..first
        };
        let mut modes =
            ModeTest::new(&[first, fast, other], &[[640, 480], [800, 480]], 32, 100).unwrap();
        assert_eq!(modes.candidates[0], fast);
        assert_eq!(
            modes.advance(ModeVerdict::Passed, 200),
            ModeProgress::NewMode { mode: other }
        );
        let mut modes = ModeTest::new(&[first, fast], &[[640, 480]], 32, 0).unwrap();
        assert_eq!(
            modes.advance(ModeVerdict::Passed, MODE_TEST_DURATION_NS),
            ModeProgress::NewMode { mode: first }
        );
    }
}
