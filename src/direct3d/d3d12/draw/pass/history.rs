//! A previously used surface may sit out a pass, but it cannot end the
//! chain in NO_ACCESS. Use the underlying plane even for a cast RTV.
use super::*;
use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Surface {
    Plane(u64, TextureAspect),
    Buffer(u64, u32, u32),
}

#[derive(Clone, Copy, Default)]
struct Last {
    used: bool,
    inactive: bool,
}

#[derive(Default)]
pub(in crate::direct3d::d3d12) struct History(HashMap<Surface, Last>);

impl History {
    pub(super) fn add(&mut self, view: &Attachment, aspect: TextureAspect, access: &Access) {
        let inactive = matches!(access.end, End::NoAccess);
        let last = Last {
            used: !inactive || !matches!(access.begin, Begin::NoAccess),
            inactive,
        };
        // A placeholder NO_ACCESS slot can name the same plane as an
        // active slot. It must never erase the active use in this pass.
        let mut insert = |surface| {
            let state = self.0.entry(surface).or_default();
            if last.used || !state.used {
                *state = last;
            }
        };
        if let Some(b) = view.buffer() {
            let view = b.output();
            insert(Surface::Buffer(
                view.buffer.id(),
                view.offset,
                b.image().width() * b.pixel_format().bytes_per_pixel(),
            ));
        } else {
            for t in view.textures() {
                insert(Surface::Plane(t.color.image.id(), aspect));
            }
        }
    }

    pub(super) fn append(&mut self, other: &Self) {
        for (&surface, &next) in &other.0 {
            let state = self.0.entry(surface).or_default();
            state.used |= next.used;
            state.inactive = next.inactive;
        }
    }

    pub(super) fn finished(&self) -> bool {
        !self.0.values().any(|s| s.used && s.inactive)
    }
}
