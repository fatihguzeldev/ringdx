//! A pass snapshots the attachment descriptors once. Build both boundaries
//! before recording either one. The ordinary queue preflight then validates
//! all resource states before submitting the first clear or draw.
use super::super::{IndirectOperation, commands::Resource, queries::Operation};
use super::*;
use crate::graphics::modern::{DepthReadOnly, TextureAspect};

mod split;
pub(in crate::direct3d::d3d12) use split::{Edges, state_only};

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Begin {
    Discard,
    Preserve,
    Clear(u32, [u32; 4]),
    NoAccess,
}

#[derive(PartialEq)]
pub(crate) enum End {
    Resolve(Box<Resolve>),
    Discard,
    Preserve,
    NoAccess,
}

pub(crate) struct Resolve {
    pub source: Texture,
    pub dest: Texture,
    pub format: u32,
    pub mode: modern::ResolveMode,
    pub preserve: bool,
    pub regions: Vec<Region>,
}

#[derive(PartialEq)]
pub(crate) struct Region {
    pub source: u32,
    pub dest: u32,
    pub origin: [u32; 2],
    pub rect: crate::graphics::Rect,
}

#[derive(PartialEq)]
pub(crate) struct Access {
    pub begin: Begin,
    pub end: End,
}

#[derive(Default)]
pub(in crate::direct3d::d3d12) struct Pending {
    actions: Vec<Command>,
    suspend: Option<Rc<split::Layout>>,
}

impl Pending {
    // Barriers on unrelated resources remain legal. A bound attachment
    // cannot be transitioned away and read back inside its own pass.
    fn bound(&self, resource: &Resource) -> bool {
        self.actions.iter().any(|op| {
            matches!(op, Command::Access(target, ..)
            if std::ptr::eq(resource.tracking(),target.tracking()))
        })
    }
    pub(in crate::direct3d::d3d12) fn permits(&self, command: &Command) -> bool {
        match command {
            Command::Graphics(Binding::Attachments(..))
            | Command::Query(Operation::Resolve(..)) => false,
            Command::Graphics(_)
            | Command::Draw(_)
            | Command::DispatchMesh(_)
            | Command::Query(_)
            | Command::Compute(_) => true,
            Command::Indirect(op) => op.operation != IndirectOperation::Dispatch,
            Command::Barrier(resource, ..) => !self.bound(resource),
            Command::Alias(Some(before), Some(after)) => !self.bound(before) && !self.bound(after),
            Command::Bundle(bundle) => bundle.commands.iter().all(|op| self.permits(op)),
            _ => false,
        }
    }
}

#[derive(Default)]
struct Plan {
    begin: Vec<Command>,
    end: Pending,
    layout: Option<split::Layout>,
}

impl Plan {
    fn add(
        &mut self,
        view: &Attachment,
        aspect: TextureAspect,
        mut access: Access,
    ) -> Result<bool> {
        let enabled = self.add_actions(view, aspect, &access)?;
        if let Some(layout) = &mut self.layout {
            // Ignore the unused bytes of the clear-value union when matching.
            if let Begin::Clear(_, bits) = &mut access.begin {
                match aspect {
                    TextureAspect::Depth => bits[1..].fill(0),
                    TextureAspect::Stencil => *bits = [0, bits[1] & 255, 0, 0],
                    TextureAspect::Color => {}
                }
            }
            layout.push(view, access);
        }
        Ok(enabled)
    }

    fn add_actions(
        &mut self,
        view: &Attachment,
        aspect: TextureAspect,
        access: &Access,
    ) -> Result<bool> {
        let active = !matches!(access.begin, Begin::NoAccess);
        if !active || matches!(access.end, End::NoAccess) {
            return if !active && matches!(access.end, End::NoAccess) {
                Ok(false)
            } else {
                Err(Error::INVALID_ARGUMENT)
            };
        }
        let bit = match aspect {
            TextureAspect::Depth => 1,
            TextureAspect::Stencil => 2,
            TextureAspect::Color => 0,
        };
        let read_only = view.read_only.bits() & bit != 0;
        if aspect == TextureAspect::Stencil && !view.image().format().has_stencil()
            || read_only
                && (matches!(access.begin, Begin::Clear(..) | Begin::Discard)
                    || matches!(access.end, End::Discard))
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let state = if bit == 0 {
            S::RENDER_TARGET
        } else if read_only {
            S::DEPTH_READ
        } else {
            S::DEPTH_WRITE
        };
        let clear = if let Begin::Clear(format, value) = access.begin {
            let pixel = view
                .buffer()
                .map_or_else(|| view.image().format(), BufferRenderTarget::pixel_format);
            if modern::pixel_format(format) != Some(pixel) {
                return Err(Error::INVALID_ARGUMENT);
            }
            Some(value)
        } else {
            None
        };
        let mut use_plane = |target: Resource, clear: Option<Command>| {
            if let Some(op) = clear {
                self.begin.push(op);
            } else {
                self.begin.push(Command::Access(
                    target.clone(),
                    state,
                    matches!(access.begin, Begin::Discard),
                ));
            }
            self.end.actions.push(Command::Access(
                target,
                state,
                matches!(access.end, End::Discard),
            ));
        };
        if let Some(buffer) = view.buffer() {
            use_plane(
                Resource::Buffer(buffer.buffer().clone()),
                clear.map(|bits| {
                    Command::ClearBufferTarget(
                        buffer.clone(),
                        bits.map(f32::from_bits),
                        Rc::default(),
                    )
                }),
            );
        }
        let images = view
            .layers()
            .unwrap_or_else(|| std::slice::from_ref(view.image()));
        for (texture, image) in view.textures().zip(images) {
            let target = if aspect == TextureAspect::Stencil {
                Resource::Stencil(texture.color.clone())
            } else {
                Resource::Color(texture.color.clone())
            };
            use_plane(
                target,
                clear.map(|bits| match aspect {
                    TextureAspect::Color => Command::Clear(
                        texture.color.clone(),
                        image.clone(),
                        bits.map(f32::from_bits),
                        Rc::default(),
                    ),
                    TextureAspect::Depth => Command::ClearDepth(
                        texture.color.clone(),
                        Some(f32::from_bits(bits[0]).clamp(0., 1.)),
                        None,
                        Rc::default(),
                    ),
                    TextureAspect::Stencil => Command::ClearDepth(
                        texture.color.clone(),
                        None,
                        Some(bits[1] as u8),
                        Rc::default(),
                    ),
                }),
            );
        }
        if let End::Resolve(resolve) = &access.end {
            resolve.append(view, aspect, state, &mut self.end.actions)?;
        }
        Ok(true)
    }
}

impl CommandList {
    pub(crate) fn begin_pass(
        &mut self,
        flags: u32,
        colors: Vec<(Attachment, Access)>,
        depth: Option<(Attachment, [Access; 2])>,
    ) -> Result<()> {
        let resuming = flags & 4 != 0;
        let suspending = flags & 2 != 0;
        if !self.can_begin_pass(resuming)
            || self.pass.is_some()
            || self.kind() != QueueType::Direct
            || colors.len() > modern::COLOR_TARGET_SLOTS
            || colors.is_empty() && depth.is_none()
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        if flags & !0x1f != 0 {
            return Err(Error::UNSUPPORTED);
        }
        let read_only = (flags >> 3) & 3;
        if read_only != depth.as_ref().map_or(0, |(view, _)| view.read_only.bits()) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let mut plan = Plan {
            layout: (resuming || suspending).then(|| split::Layout::new(flags)),
            ..Default::default()
        };
        let mut bound = Vec::new();
        for (view, access) in colors {
            if plan.add(&view, TextureAspect::Color, access)? {
                bound.push(view);
            }
        }
        let depth = if let Some((mut view, [z, s])) = depth {
            let z = plan.add(&view, TextureAspect::Depth, z)?;
            let s = plan.add(&view, TextureAspect::Stencil, s)?;
            view.inactive =
                u32::from(!z) | (u32::from(!s && view.image().format().has_stencil()) << 1);
            view.read_only = DepthReadOnly::from_bits(read_only | view.inactive)
                .ok_or(Error::INVALID_ARGUMENT)?;
            (z || s).then_some(view)
        } else {
            None
        };
        let attachments = self.attachment_command(bound, depth, flags & 1 == 0)?;
        self.record(Ok(attachments));
        if !resuming {
            for action in plan.begin {
                self.record(Ok(action));
            }
        }
        if let Some(layout) = plan.layout {
            let layout = Rc::new(layout);
            if resuming {
                self.edges.resume = Some(layout.clone());
            }
            if suspending {
                plan.end.suspend = Some(layout);
            }
        }
        self.pass = Some(Box::new(plan.end));
        Ok(())
    }

    pub(crate) fn end_pass(&mut self) -> Result<()> {
        let pass = self.pass.take().ok_or(Error::INVALID_ARGUMENT)?;
        self.set_attachments(Vec::new(), None);
        if pass.suspend.is_some() {
            self.edges.suspend = pass.suspend;
        } else {
            for action in pass.actions {
                self.record(Ok(action));
            }
        }
        Ok(())
    }
}
