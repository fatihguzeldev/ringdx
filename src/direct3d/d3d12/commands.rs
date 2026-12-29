mod batch;
pub(crate) use batch::BufferRegion;
mod discard;
mod enhanced;
pub(crate) use enhanced::Barriers;
mod feedback;
pub(crate) use feedback::{Decoded, Region as FeedbackRegion};
mod pattern;
pub(crate) use pattern::{Fill, TextureClear};
mod resolve;
mod texture_copy;
use super::{
    Buffer, ComputeTable, Device, Error, QueueType, ResourceState, Result, Texture, Transition,
    state::Tracking, texture::Color,
};
use crate::{
    dxgi,
    graphics::{Image, Rect},
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

struct Allocator {
    device: super::device::Owner,
    kind: QueueType,
    recording: Cell<bool>,
    color_positions: bool,
    generation: Cell<u64>,
    spare: RefCell<Vec<Command>>,
}

#[derive(Clone)]
pub struct CommandAllocator(Rc<Allocator>);

impl Device {
    pub fn create_command_allocator(&self, kind: QueueType) -> Result<CommandAllocator> {
        self.check_live()?;
        if kind == QueueType::VideoProcess && !self.supports_video_processing() {
            return Err(Error::UNSUPPORTED);
        }
        Ok(CommandAllocator(Rc::new(Allocator {
            device: self.owner(),
            kind,
            recording: Cell::new(false),
            color_positions: self.capabilities().color_positions,
            generation: Cell::new(0),
            spare: RefCell::default(),
        })))
    }

    pub fn create_command_list(
        &self,
        node_mask: u32,
        allocator: &CommandAllocator,
    ) -> Result<CommandList> {
        self.check_live()?;
        if node_mask > 1 || !self.dxgi_device().same_device(&allocator.0.device) {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(CommandList {
            allocator: allocator.clone(),
            phase: allocator.begin()?,
            open_queries: Default::default(),
            pass: None,
            edges: Default::default(),
        })
    }
}

impl CommandAllocator {
    pub fn kind(&self) -> QueueType {
        self.0.kind
    }

    pub fn reset(&self) -> Result<()> {
        self.0.device.check_live()?;
        if self.0.recording.get() {
            return Err(Error::FAIL);
        }
        self.0
            .generation
            .set(self.0.generation.get().checked_add(1).ok_or(Error::FAIL)?);
        Ok(())
    }

    fn begin(&self) -> Result<Phase> {
        if self.0.recording.replace(true) {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(Phase::Recording(self.0.spare.take(), None))
    }

    fn recycle(&self, commands: &mut Vec<Command>) {
        commands.clear();
        let mut spare = self.0.spare.borrow_mut();
        if commands.capacity() > spare.capacity() {
            *spare = std::mem::take(commands);
        }
    }
}

pub(crate) enum ResourceHandle {
    Buffer(Buffer),
    Texture(Texture),
    Feedback(super::feedback::Map),
}

#[derive(Clone)]
pub(super) enum Resource {
    Feedback(super::feedback::Map, usize),
    Buffer(Buffer),
    Color(Rc<Color>),
    Stencil(Rc<Color>),
}

use crate::graphics::modern::TextureAspect;

impl ResourceHandle {
    fn count(&self) -> u32 {
        match self {
            Self::Buffer(_) => 1,
            Self::Texture(t) => t.subresource_count() * (1 + u32::from(t.format().has_stencil())),
            Self::Feedback(m) => m.description().shape.count(),
        }
    }

    fn part(&self, index: u32) -> Result<(Resource, Option<[u32; 2]>)> {
        Ok(match self {
            Self::Buffer(b) => (Resource::Buffer(b.clone()), None),
            Self::Feedback(m) => {
                let shape = m.description().shape;
                let [w, h, _] = shape.extent(index);
                (Resource::Feedback(m.clone(), index as usize), Some([w, h]))
            }
            Self::Texture(t) => {
                let (index, aspect) = t.plane_index(index)?;
                let part = t.subresource(index)?;
                let extent = (t.layout().dimension == 3).then(|| part.extent());
                let resource = if aspect == TextureAspect::Stencil {
                    Resource::Stencil(part.color)
                } else {
                    Resource::Color(part.color)
                };
                (resource, extent)
            }
        })
    }
}

impl Resource {
    pub(super) fn tracking(&self) -> &Tracking {
        match self {
            Self::Feedback(map, index) => &map.states()[*index],
            Self::Buffer(b) => b.tracking(),
            Self::Color(c) => &c.tracking,
            Self::Stencil(c) => c.tracking_for(crate::graphics::modern::TextureAspect::Stencil),
        }
    }

    fn device(&self) -> &dxgi::Device {
        match self {
            Self::Feedback(map, _) => map.device(),
            Self::Buffer(b) => b.device(),
            Self::Color(c) | Self::Stencil(c) => &c.device,
        }
    }
}

pub(super) enum Command {
    Video(Rc<Color>, Rc<Color>, Box<crate::graphics::VideoProcess>),
    Query(super::queries::Operation),
    Bundle(Rc<Stream>),
    ClearState,
    Graphics(super::draw::Binding),
    Draw(super::draw::Draw),
    Indirect(super::indirect::Indirect),
    Compute(ComputeTable),
    Dispatch([u32; 3]),
    DispatchMesh([u32; 3]),
    UavBarrier(Option<Buffer>),
    Bound(super::Bound),
    ClearUav(super::root::heap::Clear),
    Fill(pattern::BufferFill),
    TextureFill(pattern::TextureFill),
    ClearBufferTarget(super::BufferRenderTarget, [f32; 4], Rc<[Rect]>),
    Alias(Option<Resource>, Option<Resource>),
    Access(Resource, ResourceState, bool),
    Enhanced(Barriers),
    Barrier(Resource, ResourceState, ResourceState, Transition),
    TextureCopy(texture_copy::Copy),
    FeedbackCopy(super::feedback::Map, super::feedback::Map),
    Transcode(Box<feedback::Transcode>),
    CopyTiles(Box<super::tiled::Transfer>),
    Copy {
        source: Buffer,
        source_offset: u32,
        destination: Buffer,
        destination_offset: u32,
        size: u32,
    },
    Clear(Rc<Color>, Image, [f32; 4], Rc<[Rect]>),
    ClearDepth(Rc<Color>, Option<f32>, Option<u8>, Rc<[Rect]>),
    ResolveRegion(resolve::Resolve),
}

/// A sealed stream survives allocator and list resets until its last queue use retires.
pub(super) struct Stream {
    allocator: CommandAllocator,
    generation: u64,
    pub commands: Vec<Command>,
    pub edges: super::pass::Edges,
}

impl Stream {
    pub(super) fn current(&self) -> bool {
        self.generation == self.allocator.0.generation.get()
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.allocator.recycle(&mut self.commands);
    }
}

enum Phase {
    Recording(Vec<Command>, Option<Error>),
    Closed(Rc<Stream>),
    Failed(Error),
}

pub struct CommandList {
    allocator: CommandAllocator,
    phase: Phase,
    pub(super) open_queries: super::queries::Recording,
    pub(super) pass: Option<Box<super::pass::Pending>>,
    pub(super) edges: super::pass::Edges,
}

impl Drop for CommandList {
    fn drop(&mut self) {
        if let Phase::Recording(commands, _) = &mut self.phase {
            self.allocator.0.recording.set(false);
            self.allocator.recycle(commands);
        }
    }
}

impl CommandList {
    pub fn kind(&self) -> QueueType {
        self.allocator.kind()
    }

    pub(super) fn device(&self) -> &dxgi::Device {
        &self.allocator.0.device
    }

    pub fn close(&mut self) -> Result<()> {
        self.device().check_live()?;
        let Phase::Recording(commands, error) = &mut self.phase else {
            return Err(Error::FAIL);
        };
        self.allocator.0.recording.set(false);
        if self.pass.take().is_some() || !self.open_queries.finished() {
            error.get_or_insert(Error::INVALID_ARGUMENT);
        }
        let mut edges = std::mem::take(&mut self.edges);
        if !edges.finish() {
            error.get_or_insert(Error::INVALID_ARGUMENT);
        }
        if let Some(error) = *error {
            self.allocator.recycle(commands);
            self.phase = Phase::Failed(error);
            return Err(error);
        }
        self.phase = Phase::Closed(Rc::new(Stream {
            allocator: self.allocator.clone(),
            generation: self.allocator.0.generation.get(),
            commands: std::mem::take(commands),
            edges,
        }));
        Ok(())
    }

    pub fn reset(&mut self, allocator: &CommandAllocator) -> Result<()> {
        self.device().check_live()?;
        match self.phase {
            Phase::Failed(error) => return Err(error),
            Phase::Recording(..) => return Err(Error::FAIL),
            Phase::Closed(_) => {}
        }
        if !self.device().same_device(&allocator.0.device) || self.kind() != allocator.kind() {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.phase = allocator.begin()?;
        self.open_queries = Default::default();
        self.allocator = allocator.clone();
        Ok(())
    }

    pub(super) fn stream(&self, device: &dxgi::Device, kind: QueueType) -> Result<Rc<Stream>> {
        if let Phase::Closed(stream) = &self.phase
            && self.kind() == kind
            && self.device().same_device(device)
            && stream.current()
        {
            Ok(stream.clone())
        } else {
            Err(Error::INVALID_ARGUMENT)
        }
    }

    pub fn clear_state(&mut self) {
        self.record(match self.kind() {
            QueueType::Direct | QueueType::Compute | QueueType::VideoProcess => {
                Ok(Command::ClearState)
            }
            QueueType::Bundle => Err(Error::FAIL),
            QueueType::Copy => Err(Error::INVALID_ARGUMENT),
        });
    }

    /// The list owns both subresources. A later overwrite on the producing
    /// lane is visible when this command reaches the video queue.
    pub fn process_video(
        &mut self,
        input: &Texture,
        output: &Texture,
        transform: crate::graphics::VideoTransform,
    ) {
        let op = crate::graphics::VideoProcess {
            luma_or_rgb: input.color.image.clone(),
            chroma: None,
            output: output.color.image.clone(),
            transform,
        };
        let valid = self.kind() == QueueType::VideoProcess
            && input.dxgi_device().same_device(self.device())
            && output.dxgi_device().same_device(self.device())
            && op
                .validate(crate::graphics::VideoSupport {
                    rgb: true,
                    ..Default::default()
                })
                .is_ok();
        self.record(if valid {
            Ok(Command::Video(
                input.color.clone(),
                output.color.clone(),
                Box::new(op),
            ))
        } else {
            Err(Error::INVALID_ARGUMENT)
        });
    }

    pub fn execute_bundle(&mut self, bundle: &CommandList) {
        self.record(if self.kind() == QueueType::Direct {
            bundle
                .stream(self.device(), QueueType::Bundle)
                .map(Command::Bundle)
        } else {
            Err(Error::INVALID_ARGUMENT)
        });
    }

    pub(super) fn can_begin_pass(&self, resuming: bool) -> bool {
        matches!(&self.phase, Phase::Recording(commands, None) if !self.edges.suspended()
            && (!resuming || commands.iter().all(super::pass::state_only)))
    }

    pub(crate) fn defer_error(&mut self, error: Error) {
        self.record(Err(error));
    }

    // D3D12's void record calls defer the first validation failure to Close.
    pub(super) fn record(&mut self, command: Result<Command>) {
        let command = if self.kind() == QueueType::VideoProcess
            && matches!(&command,Ok(c) if !matches!(c,Command::Video(..)|Command::Barrier(..)|Command::ClearState))
        {
            Err(Error::INVALID_ARGUMENT)
        } else {
            command
        };
        if let Phase::Recording(commands, error @ None) = &mut self.phase {
            match command {
                Err(e) => *error = Some(e),
                Ok(command) => {
                    if self.pass.as_ref().is_some_and(|p| !p.permits(&command))
                        || self.edges.waiting() && !super::pass::state_only(&command)
                    {
                        *error = Some(Error::INVALID_ARGUMENT);
                    } else if commands.try_reserve(1).is_err() {
                        *error = Some(Error::OUT_OF_MEMORY);
                    } else {
                        commands.push(command);
                    }
                }
            }
        }
    }

    fn barrier(
        &mut self,
        resource: Resource,
        before: ResourceState,
        after: ResourceState,
        transition: Transition,
    ) {
        let valid = before != after
            && resource.device().same_device(self.device())
            && [before, after]
                .into_iter()
                .all(|s| resource.tracking().allows(s) && s.valid_on(self.kind()));
        self.record(if valid {
            Ok(Command::Barrier(resource, before, after, transition))
        } else {
            Err(Error::INVALID_ARGUMENT)
        });
    }

    pub fn aliasing_barrier(&mut self, before: &Buffer, after: &Buffer) {
        self.alias_barrier(
            Some(Resource::Buffer(before.clone())),
            Some(Resource::Buffer(after.clone())),
        );
    }

    pub fn texture_aliasing_barrier(&mut self, before: Option<&Texture>, after: Option<&Texture>) {
        let color = |texture: &Texture| Resource::Color(texture.color.clone());
        self.alias_barrier(before.map(color), after.map(color));
    }

    pub(crate) fn resource_aliasing_barrier(
        &mut self,
        before: Option<ResourceHandle>,
        after: Option<ResourceHandle>,
    ) {
        let record = |resource| match resource {
            ResourceHandle::Feedback(map) => Resource::Feedback(map, 0),
            ResourceHandle::Texture(t) => Resource::Color(t.color),
            ResourceHandle::Buffer(b) => Resource::Buffer(b),
        };
        self.alias_barrier(before.map(record), after.map(record));
    }

    fn alias_barrier(&mut self, before: Option<Resource>, after: Option<Resource>) {
        let valid = [before.as_ref(), after.as_ref()]
            .into_iter()
            .flatten()
            .all(|r| self.device().same_device(r.device()) && r.tracking().placement.is_some());
        let overlaps = match (&before, &after) {
            (Some(a), Some(b)) => a
                .tracking()
                .placement
                .as_ref()
                .zip(b.tracking().placement.as_ref())
                .is_some_and(|(a, b)| !Rc::ptr_eq(a, b) && a.overlaps(b)),
            _ => true,
        };
        self.record(if self.kind() != QueueType::Bundle && valid && overlaps {
            Ok(Command::Alias(before, after))
        } else {
            Err(Error::INVALID_ARGUMENT)
        });
    }

    pub fn transition_buffer(
        &mut self,
        buffer: &Buffer,
        before: ResourceState,
        after: ResourceState,
        transition: Transition,
    ) {
        self.barrier(Resource::Buffer(buffer.clone()), before, after, transition);
    }

    pub fn transition_texture(
        &mut self,
        texture: &Texture,
        before: ResourceState,
        after: ResourceState,
        transition: Transition,
    ) {
        for i in 0..texture.subresource_count() {
            let part = texture.subresource(i).expect("bounded subresource");
            if part.color.stencil.is_some() {
                self.barrier(
                    Resource::Stencil(part.color.clone()),
                    before,
                    after,
                    transition,
                );
            }
            self.barrier(Resource::Color(part.color), before, after, transition);
        }
    }

    pub(crate) fn transition_texture_plane(
        &mut self,
        texture: Texture,
        aspect: crate::graphics::modern::TextureAspect,
        before: ResourceState,
        after: ResourceState,
        transition: Transition,
    ) {
        let plane = if aspect == crate::graphics::modern::TextureAspect::Stencil {
            Resource::Stencil(texture.color)
        } else {
            Resource::Color(texture.color)
        };
        self.barrier(plane, before, after, transition);
    }

    pub fn copy_buffer_region(
        &mut self,
        destination: &Buffer,
        destination_offset: u32,
        source: &Buffer,
        source_offset: u32,
        size: u32,
    ) {
        self.record((|| {
            if self.kind() == QueueType::Bundle
                || !self.device().same_device(source.device())
                || !self.device().same_device(destination.device())
                || destination.same_object(source)
                    && source_offset.abs_diff(destination_offset) < size
            {
                return Err(Error::INVALID_ARGUMENT);
            }
            Ok(Command::Copy {
                source: source.clone(),
                source_offset: source.offset(source_offset, size)?,
                destination: destination.clone(),
                destination_offset: destination.offset(destination_offset, size)?,
                size,
            })
        })());
    }

    /// A zero sample and pixel count with an empty table restores the PSO
    /// pattern. A bundle inherits the calling direct list's table unchanged.
    /// D3D12 leaves SamplePos and EvaluateAttributeAtSample undefined with
    /// programmed locations. Shader queries still see the standard pattern.
    pub fn set_sample_positions(&mut self, samples: u32, pixels: u32, positions: &[[i8; 2]]) {
        use super::draw::Binding;
        use crate::graphics::modern::SamplePositions;
        let state = if self.kind() != QueueType::Direct {
            Err(Error::INVALID_ARGUMENT)
        } else if samples == 0 && pixels == 0 && positions.is_empty() {
            Ok(None)
        } else if let Some(pattern) = SamplePositions::new(samples, pixels, positions) {
            if self.allocator.0.color_positions {
                Ok(Some(pattern))
            } else {
                Err(Error::UNSUPPORTED)
            }
        } else {
            Err(Error::INVALID_ARGUMENT)
        };
        self.record(state.map(|p| Command::Graphics(Binding::SamplePositions(p))));
    }

    pub fn clear_render_target(&mut self, target: &Texture, color: [f32; 4]) {
        self.clear_render_target_rects(target, &target.color.image, color, Rc::default());
    }

    pub(super) fn clear_render_target_rects(
        &mut self,
        target: &Texture,
        image: &Image,
        color: [f32; 4],
        rects: Rc<[Rect]>,
    ) {
        self.record(if self.direct_image(target) && target.flags() & 1 != 0 {
            Ok(Command::Clear(
                target.color.clone(),
                image.clone(),
                color,
                rects,
            ))
        } else {
            Err(Error::INVALID_ARGUMENT)
        });
    }

    fn direct_image(&self, t: &Texture) -> bool {
        self.kind() == QueueType::Direct && self.device().same_device(&t.color.device)
    }

    pub fn clear_depth_stencil(
        &mut self,
        target: &Texture,
        depth: Option<f32>,
        stencil: Option<u8>,
    ) {
        self.clear_depth_stencil_rects(target, depth, stencil, Rc::default());
    }

    pub(crate) fn clear_depth_stencil_rects(
        &mut self,
        target: &Texture,
        depth: Option<f32>,
        stencil: Option<u8>,
        rects: Rc<[Rect]>,
    ) {
        self.record(
            if self.direct_image(target)
                && target.flags() & 2 != 0
                && (depth.is_some() || stencil.is_some())
                && (stencil.is_none() || target.format().has_stencil())
            {
                Ok(Command::ClearDepth(
                    target.color.clone(),
                    depth.map(|z| z.clamp(0., 1.)),
                    stencil,
                    rects,
                ))
            } else {
                Err(Error::INVALID_ARGUMENT)
            },
        );
    }
}
