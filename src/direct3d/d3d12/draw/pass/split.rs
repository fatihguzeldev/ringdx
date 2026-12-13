//! Suspension chains distinct passes, each with its own access operations.
//! Only PRESERVE_LOCAL surfaces must match, independent of RTV array order.
use super::*;
use crate::direct3d::d3d12::state::Tracking;
use std::collections::BTreeMap;

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Local {
    Render,
    Srv([u32; 2]),
    Uav([u32; 2]),
}

// The corresponding access commands retain the resource, so these plane
// identities remain stable through queue acceptance. Views cover consecutive
// layers or one contiguous range of a buffer.
#[derive(Default, PartialEq)]
pub(super) struct Locals(BTreeMap<(*const Tracking, u32), (Local, PixelFormat, u32)>);

impl Locals {
    pub(super) fn add(
        &mut self,
        view: &Attachment,
        aspect: TextureAspect,
        local: Local,
    ) -> Result<()> {
        let (plane, offset, count) = if let Some(b) = view.buffer() {
            (b.buffer().tracking(), b.output().offset, b.image().width())
        } else {
            let texture = view.textures().next().ok_or(Error::INVALID_ARGUMENT)?;
            (
                texture.color.tracking_for(aspect),
                0,
                view.layers().map_or(1, |v| v.len() as u32),
            )
        };
        if matches!(local, Local::Srv(_)) && !plane.allows(S::PIXEL_SHADER_RESOURCE)
            || matches!(local, Local::Uav(_)) && !plane.allows(S::UNORDERED_ACCESS)
            || self
                .0
                .insert((plane, offset), (local, view.image().format(), count))
                .is_some()
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(())
    }

    pub(super) fn active(&self) -> bool {
        !self.0.is_empty()
    }
}

#[derive(Default)]
pub(in crate::direct3d::d3d12) struct Edges {
    resume: bool,
    history: History,
    incoming: Locals,
    pub(super) suspend: bool,
    pub(super) outgoing: Locals,
}

impl Edges {
    pub(super) fn begin(
        &mut self,
        resuming: bool,
        incoming: Locals,
        history: History,
    ) -> Result<()> {
        if resuming {
            self.resume = true;
            self.incoming = incoming;
        } else if incoming != self.outgoing {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.history.append(&history);
        self.outgoing = Locals::default();
        Ok(())
    }

    pub(in crate::direct3d::d3d12) fn suspended(&self) -> bool {
        self.suspend
    }

    pub(in crate::direct3d::d3d12) fn waiting(&self) -> bool {
        self.suspend || self.outgoing.active()
    }

    pub(in crate::direct3d::d3d12) fn finish(&mut self) -> bool {
        if self.suspend {
            return true;
        }
        if self.outgoing.active() || !self.history.finished() {
            return false;
        }
        if !self.resume {
            self.history = History::default();
        }
        true
    }

    pub(in crate::direct3d::d3d12) fn follows(
        &self,
        previous: Option<&Self>,
        chain: &mut History,
    ) -> bool {
        if self.resume != previous.is_some_and(Self::suspended)
            || self.resume && previous.is_none_or(|p| self.incoming != p.outgoing)
        {
            return false;
        }
        if self.suspend || self.resume {
            chain.append(&self.history);
            if !self.suspend {
                return std::mem::take(chain).finished();
            }
        }
        true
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
        Command::Enhanced(b) => !b.has_fence(),
        Command::Bundle(b) => b.commands.iter().all(state_only),
        _ => false,
    }
}
