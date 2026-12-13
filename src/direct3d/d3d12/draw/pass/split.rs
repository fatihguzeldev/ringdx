//! A suspended pass must resume on the next list in this submission.
//! Match the captured view and access data, never the CPU descriptor slot.
use super::*;
use crate::direct3d::d3d12::texture::Color;

#[derive(Default)]
pub(in crate::direct3d::d3d12) struct Edges {
    pub(super) resume: Option<Rc<Layout>>,
    pub(super) suspend: Option<Rc<Layout>>,
}

impl Edges {
    pub(in crate::direct3d::d3d12) fn suspended(&self) -> bool {
        self.suspend.is_some()
    }

    pub(in crate::direct3d::d3d12) fn follows(&self, previous: Option<&Self>) -> bool {
        self.resume.as_ref() == previous.and_then(|p| p.suspend.as_ref())
    }
}

pub(in crate::direct3d::d3d12) fn state_only(command: &Command) -> bool {
    match command {
        Command::Graphics(Binding::Attachments(..)) => false,
        Command::Graphics(_)
        | Command::Compute(_)
        | Command::ClearState
        | Command::Query(Operation::Predication(_)) => true,
        Command::Bundle(b) => b.commands.iter().all(state_only),
        _ => false,
    }
}

#[derive(PartialEq)]
pub(super) struct Layout {
    flags: u32,
    planes: Vec<(View, Access)>,
}

impl Layout {
    pub(super) fn new(flags: u32) -> Self {
        Self {
            flags: flags & !6,
            planes: Vec::new(),
        }
    }

    pub(super) fn push(&mut self, view: &Attachment, mut access: Access) {
        // Do not keep a public swap-chain lease for the comparison.
        if let End::Resolve(r) = &mut access.end {
            r.source.lease = None;
            r.dest.lease = None;
        }
        let view = if let Some(buffer) = view.buffer() {
            View::Buffer(buffer.clone())
        } else {
            View::Texture(
                view.image().format(),
                view.textures().map(|t| t.color.clone()).collect(),
            )
        };
        self.planes.push((view, access));
    }
}

enum View {
    Buffer(BufferRenderTarget),
    Texture(PixelFormat, Vec<Rc<Color>>),
}

impl PartialEq for View {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Buffer(a), Self::Buffer(b)) => {
                a.buffer().same_object(b.buffer())
                    && a.output().offset == b.output().offset
                    && a.image().format() == b.image().format()
                    && a.image().width() == b.image().width()
            }
            (Self::Texture(f, a), Self::Texture(g, b)) => {
                f == g && a.len() == b.len() && a.iter().zip(b).all(|(a, b)| Rc::ptr_eq(a, b))
            }
            _ => false,
        }
    }
}

impl PartialEq for Resolve {
    fn eq(&self, other: &Self) -> bool {
        self.source.same_object(&other.source)
            && self.dest.same_object(&other.dest)
            && self.format == other.format
            && self.mode == other.mode
            && self.preserve == other.preserve
            && self.regions == other.regions
    }
}
