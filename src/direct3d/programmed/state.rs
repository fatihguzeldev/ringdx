use super::*;
use std::collections::BTreeSet;

#[derive(Clone)]
pub(super) struct State {
    pub(super) viewport: [u32; 4],
    pub(super) mono_kernel: [u8; 2],
}
impl State {
    pub(super) fn new(_version: Version, p: PresentationParameters) -> Self {
        Self {
            viewport: [0, 0, p.width, p.height],
            mono_kernel: [1, 1],
        }
    }
}
#[derive(Clone, Copy, Ord, PartialOrd, Eq, PartialEq)]
pub(super) enum Member {
    Kernel,
}
pub(super) struct Capture {
    values: State,
    members: BTreeSet<Member>,
}
impl Device {
    pub(super) fn set_mono_kernel(&mut self, k: [u8; 2]) {
        if let Some(capture) = &mut self.recording {
            capture.values.mono_kernel = k;
            capture.members.insert(Member::Kernel);
        } else {
            self.state.mono_kernel = k
        }
    }
}
