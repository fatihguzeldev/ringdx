//! A pass snapshots the attachment descriptors once. Build both boundaries
//! before recording either one. The ordinary queue preflight then validates
//! all resource states before submitting the first clear or draw.
use super::super::{IndirectOperation, commands::Resource, queries::Operation};
use super::*;
use crate::graphics::modern::{DepthReadOnly, TextureAspect};

mod history;
mod split;
use history::History;
pub(crate) use split::Local;
use split::Locals;
pub(in crate::direct3d::d3d12) use split::{Edges, state_only};

#[derive(Clone, Copy)]
pub(crate) enum Begin {
    Discard,
    Preserve,
    Clear(u32, [u32; 4]),
    NoAccess,
    Local(Local),
}

pub(crate) enum End {
    Resolve(Box<Resolve>),
    Discard,
    Preserve,
    NoAccess,
    Local(Local),
}

pub(crate) struct Resolve {
    pub source: Texture,
    pub dest: Texture,
    pub format: u32,
    pub mode: modern::ResolveMode,
    pub preserve: bool,
    pub regions: Vec<Region>,
}

pub(crate) struct Region {
    pub source: u32,
    pub dest: u32,
    pub origin: [u32; 2],
    pub rect: crate::graphics::Rect,
}

pub(crate) struct Access {
    pub begin: Begin,
    pub end: End,
}

#[derive(Default)]
pub(in crate::direct3d::d3d12) struct Pending {
    actions: Vec<Command>,
    suspend: bool,
    outgoing: Locals,
    local_compute: bool,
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
            | Command::Bound(_)
            | Command::Draw(_)
            | Command::DispatchMesh(_)
            | Command::Query(_)
            | Command::Compute(_) => true,
            Command::Dispatch(_) => self.local_compute,
            Command::Indirect(op) => {
                self.local_compute || op.operation != IndirectOperation::Dispatch
            }
            Command::Barrier(resource, ..) => !self.bound(resource),
            Command::Enhanced(batch) => batch.unbound(|resource| self.bound(resource)),
            Command::Bundle(bundle) => bundle.commands.iter().all(|op| self.permits(op)),
            _ => false,
        }
    }
}

#[derive(Default)]
struct Plan {
    begin: Vec<Command>,
    incoming: Locals,
    history: History,
    end: Pending,
}

impl Plan {
    fn add(&mut self, view: &Attachment, aspect: TextureAspect, access: Access) -> Result<bool> {
        let absent = aspect == TextureAspect::Stencil && !view.image().format().has_stencil();
        if !absent {
            self.history.add(view, aspect, &access);
        }
        let inactive = matches!(access.begin, Begin::NoAccess);
        if inactive && matches!(access.end, End::NoAccess) {
            return Ok(false);
        }
        let bit = match aspect {
            TextureAspect::Depth => 1,
            TextureAspect::Stencil => 2,
            TextureAspect::Color => 0,
        };
        let read_only = view.read_only.bits() & bit != 0;
        if absent
            || read_only
                && (matches!(access.begin, Begin::Clear(..) | Begin::Discard)
                    || matches!(access.end, End::Discard))
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        if let Begin::Local(local) = access.begin {
            self.incoming.add(view, aspect, local)?;
            self.end.local_compute |= local != Local::Render;
        }
        if let End::Local(local) = access.end {
            self.end.outgoing.add(view, aspect, local)?;
            self.end.local_compute = true;
        }
        if inactive && matches!(access.end, End::Preserve) {
            return Ok(false);
        }
        let raster = match access.begin {
            Begin::NoAccess | Begin::Local(Local::Uav(_)) => false,
            Begin::Local(Local::Srv(_)) => read_only,
            _ => true,
        };
        let state = if matches!(access.begin, Begin::Local(Local::Uav(_))) {
            S::UNORDERED_ACCESS
        } else if !raster && !inactive {
            S::PIXEL_SHADER_RESOURCE
        } else if bit == 0 {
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
            } else if !inactive {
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
        if let End::Resolve(resolve) = access.end {
            resolve.append(view, aspect, state, &mut self.end.actions)?;
        }
        Ok(raster)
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
        let mut plan = Plan::default();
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
        let local = plan.incoming.active() || plan.end.outgoing.active();
        let scope = AttachmentScope::Pass {
            allow_uav_writes: flags & 1 != 0 || local,
        };
        let attachments = self.attachment_command(bound, depth, scope)?;
        self.edges.begin(resuming, plan.incoming, plan.history)?;
        self.record(Ok(attachments));
        for action in plan.begin {
            self.record(Ok(action));
        }
        plan.end.suspend = suspending;
        self.pass = Some(Box::new(plan.end));
        Ok(())
    }

    pub(crate) fn end_pass(&mut self) -> Result<()> {
        let pass = self.pass.take().ok_or(Error::INVALID_ARGUMENT)?;
        self.set_attachments(Vec::new(), None);
        for action in pass.actions {
            self.record(Ok(action));
        }
        self.edges.suspend = pass.suspend;
        self.edges.outgoing = pass.outgoing;
        Ok(())
    }
}
