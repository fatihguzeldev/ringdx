//! Suspension joins distinct passes, not two halves of one pass. Both
//! boundaries retain their ordinary access operations (RenderPasses v1.14).
use super::*;

#[derive(Default)]
pub(in crate::direct3d::d3d12) struct Edges {
    pub(super) resume: bool,
    pub(super) suspend: bool,
}

impl Edges {
    pub(in crate::direct3d::d3d12) fn suspended(&self) -> bool {
        self.suspend
    }

    pub(in crate::direct3d::d3d12) fn follows(&self, previous: Option<&Self>) -> bool {
        self.resume == previous.is_some_and(Self::suspended)
    }
}

pub(in crate::direct3d::d3d12) fn state_only(command: &Command) -> bool {
    match command {
        Command::Graphics(Binding::Attachments(..)) => false,
        Command::Graphics(_)
        | Command::Barrier(..)
        | Command::Compute(_)
        | Command::ClearState
        | Command::Query(Operation::Predication(_)) => true,
        Command::Bundle(b) => b.commands.iter().all(state_only),
        _ => false,
    }
}
