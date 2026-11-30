mod arena;
mod lighting;
pub use lighting::{VertexLight, VertexLighting};
mod buffer;
mod commands;
mod occlusion;
mod pixels;
mod program;
mod timestamp;

use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};

pub use arena::Arena;
pub use buffer::{Buffer, WeakBuffer};
pub use commands::{
    AlphaTest, BlendState, Blit, Clear, ColorTransform, Command, Draw, GammaRamp, Palette, Present,
    RasterState, Scale, StencilState, TextureStage, Topology, Vertex, Viewport,
};
pub use occlusion::Occlusion;
pub use pixels::{PixelData, PixelFormat, Rect, TextureDesc};
pub use program::{
    ConstantBank, DrawFog, FogParameters, IndexFormat, PointParameters, ProgramDraw,
    ProgramIndices, ProgramStream, ProgramTexture, ProgramTopology,
};
pub use timestamp::Timestamp;

const DEFAULT_MAX_EXTENT: u32 = 8192;
const DEFAULT_BUDGET_BYTES: u64 = 512 * 1024 * 1024;
const MAX_BUFFER_SIZE: u32 = 256 * 1024 * 1024;
static NEXT_TEXTURE: AtomicU64 = AtomicU64::new(1);
static NEXT_DOMAIN: AtomicU64 = AtomicU64::new(1);

/// Identifier of the single browser adapter shared by Direct3D and display queries.
pub const ADAPTER_LUID: u64 = 1;

#[derive(Debug)]
struct TextureIdentity {
    sample_count: u32,
    id: u64,
    desc: TextureDesc,
}

#[derive(Clone, Debug)]
pub struct Texture(Arc<TextureIdentity>);

impl Texture {
    pub fn sample_count(&self) -> u32 {
        self.0.sample_count
    }

    pub fn id(&self) -> u64 {
        self.0.id
    }

    pub fn desc(&self) -> TextureDesc {
        self.0.desc
    }

    pub fn weak(&self) -> WeakTexture {
        WeakTexture(Arc::downgrade(&self.0))
    }
}

impl PartialEq for Texture {
    fn eq(&self, other: &Self) -> bool {
        self.id() == other.id()
    }
}

impl Eq for Texture {}

#[derive(Clone, Debug)]
pub struct WeakTexture(Weak<TextureIdentity>);

impl WeakTexture {
    pub fn upgrade(&self) -> Option<Texture> {
        self.0.upgrade().map(Texture)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GraphicsError {
    InvalidDescriptor,
    InvalidRectangle,
    InvalidPitch,
    InvalidData,
    ForeignTexture,
    OutOfMemory,
}

impl fmt::Display for GraphicsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidDescriptor => "invalid texture descriptor",
            Self::InvalidRectangle => "invalid texture rectangle",
            Self::InvalidPitch => "invalid pixel pitch",
            Self::InvalidData => "pixel data does not cover the requested rectangle",
            Self::ForeignTexture => "texture is outside this renderer",
            Self::OutOfMemory => "texture budget exhausted",
        })
    }
}

impl std::error::Error for GraphicsError {}

enum Shadow {
    Zero,
    Known(Arc<PixelData>),
    Gpu,
}

struct ImageState {
    texture: WeakTexture,
    size: u64,
    shadow: Shadow,
    revision: u64,
    last_present: u64,
    last_use: u64,
}

struct BufferState {
    buffer: WeakBuffer,
    size: u64,
    last_use: u64,
}

/// Owns the shared backing identities and ordered operations for one graphics session.
pub struct Graphics {
    domain: u64,
    max_extent: u32,
    budget_bytes: u64,
    reserved_bytes: u64,
    images: HashMap<u64, ImageState>,
    buffers: HashMap<u64, BufferState>,
    commands: Vec<Command>,
    sequence: u64,
    completed: u64,
    pending_present: bool,
    flush_requested: bool,
}

impl Default for Graphics {
    fn default() -> Self {
        Self::new()
    }
}

impl Graphics {
    pub fn new() -> Self {
        Self::with_limits(DEFAULT_MAX_EXTENT, DEFAULT_BUDGET_BYTES)
    }

    pub fn with_limits(max_extent: u32, budget_bytes: u64) -> Self {
        Self {
            domain: NEXT_DOMAIN.fetch_add(1, Ordering::Relaxed),
            max_extent: max_extent.min(i32::MAX as u32),
            budget_bytes,
            reserved_bytes: 0,
            images: HashMap::new(),
            buffers: HashMap::new(),
            commands: Vec::new(),
            sequence: 0,
            completed: 0,
            pending_present: false,
            flush_requested: false,
        }
    }

    pub fn max_extent(&self) -> u32 {
        self.max_extent
    }

    pub(crate) fn domain(&self) -> u64 {
        self.domain
    }

    pub fn budget_bytes(&self) -> u64 {
        self.budget_bytes
    }

    pub fn allocated_bytes(&self) -> u64 {
        let texture_bytes: u64 = self
            .images
            .values()
            .filter(|image| image.texture.0.strong_count() != 0 || image.last_use > self.completed)
            .map(|image| image.size)
            .sum();
        texture_bytes
            + self
                .buffers
                .values()
                .filter(|buffer| buffer.buffer.is_live() || buffer.last_use > self.completed)
                .map(|buffer| buffer.size)
                .sum::<u64>()
    }

    pub fn create_texture(&mut self, desc: TextureDesc) -> Result<Texture, GraphicsError> {
        self.create_attachment(desc, 1)
    }

    pub(crate) fn create_attachment(
        &mut self,
        desc: TextureDesc,
        sample_count: u32,
    ) -> Result<Texture, GraphicsError> {
        if !matches!(sample_count, 1 | 4) {
            return Err(GraphicsError::InvalidDescriptor);
        }
        if desc.width == 0
            || desc.height == 0
            || desc.width > self.max_extent
            || desc.height > self.max_extent
        {
            return Err(GraphicsError::InvalidDescriptor);
        }
        let size = (u64::from(desc.width) * u64::from(desc.height))
            .checked_mul(u64::from(desc.format.bytes_per_pixel().max(4)))
            .and_then(|bytes| {
                bytes.checked_mul(u64::from(
                    sample_count + u32::from(sample_count > 1 && !desc.format.is_depth()),
                ))
            })
            .ok_or(GraphicsError::OutOfMemory)?;
        self.reserve(size)?;
        let id = NEXT_TEXTURE.fetch_add(1, Ordering::Relaxed);
        let texture = Texture(Arc::new(TextureIdentity {
            id,
            desc,
            sample_count,
        }));
        self.images.insert(
            id,
            ImageState {
                texture: texture.weak(),
                size,
                shadow: Shadow::Zero,
                revision: 0,
                last_present: 0,
                last_use: 0,
            },
        );
        Ok(texture)
    }

    pub fn create_buffer(&mut self, size: u32) -> Result<Buffer, GraphicsError> {
        if size == 0 || size > MAX_BUFFER_SIZE {
            return Err(GraphicsError::InvalidDescriptor);
        }
        let actual = size.next_multiple_of(4);
        self.reserve(u64::from(actual))?;
        let buffer = Buffer::new(size, actual);
        self.buffers.insert(
            buffer.id(),
            BufferState {
                buffer: buffer.weak(),
                size: u64::from(actual),
                last_use: 0,
            },
        );
        Ok(buffer)
    }

    /// Upload a queue-aligned span. The logical owner supplies unchanged edge bytes.
    pub fn upload_buffer(
        &mut self,
        buffer: &Buffer,
        offset: u32,
        bytes: Vec<u8>,
    ) -> Result<(), GraphicsError> {
        if !self.buffers.contains_key(&buffer.id()) || !offset.is_multiple_of(4) {
            return Err(GraphicsError::InvalidData);
        }
        let length = u32::try_from(bytes.len()).map_err(|_| GraphicsError::InvalidData)?;
        if length == 0
            || !length.is_multiple_of(4)
            || offset
                .checked_add(length)
                .is_none_or(|end| end > buffer.allocated_size())
        {
            return Err(GraphicsError::InvalidData);
        }
        self.record(Command::UploadBuffer {
            buffer: buffer.clone(),
            offset,
            bytes,
        });
        Ok(())
    }

    pub fn buffer_busy(&self, buffer: &Buffer) -> bool {
        self.buffers
            .get(&buffer.id())
            .is_some_and(|state| state.last_use > self.completed)
    }

    fn reserve(&mut self, size: u64) -> Result<(), GraphicsError> {
        if size > self.budget_bytes.saturating_sub(self.reserved_bytes) {
            self.collect_garbage();
            if size > self.budget_bytes.saturating_sub(self.reserved_bytes) {
                return Err(GraphicsError::OutOfMemory);
            }
        }
        self.reserved_bytes += size;
        Ok(())
    }

    pub(crate) fn retained_pixels(&self, texture: &Texture) -> Option<Arc<PixelData>> {
        match &self.images.get(&texture.id())?.shadow {
            Shadow::Known(pixels) => Some(Arc::clone(pixels)),
            _ => None,
        }
    }

    pub fn pixels(&mut self, texture: &Texture) -> Option<&PixelData> {
        let image = self.images.get_mut(&texture.id())?;
        if matches!(image.shadow, Shadow::Zero) {
            image.shadow = Shadow::Known(Arc::new(PixelData::zeroed(texture.desc()).ok()?));
        }
        match &image.shadow {
            Shadow::Known(pixels) => Some(pixels),
            _ => None,
        }
    }

    pub fn install_readback(
        &mut self,
        texture: &Texture,
        revision: u64,
        pixels: PixelData,
    ) -> Result<bool, GraphicsError> {
        let desc = texture.desc();
        pixels.validate(desc.width, desc.height, desc.format)?;
        let image = self
            .images
            .get_mut(&texture.id())
            .ok_or(GraphicsError::ForeignTexture)?;
        if image.revision != revision {
            return Ok(false);
        }
        image.shadow = Shadow::Known(Arc::new(pixels));
        Ok(true)
    }

    pub fn upload(
        &mut self,
        texture: &Texture,
        rect: Rect,
        pixels: PixelData,
    ) -> Result<(), GraphicsError> {
        let desc = texture.desc();
        if desc.format.is_depth() {
            return Err(GraphicsError::InvalidDescriptor);
        }
        if !desc.rect().contains(rect) {
            return Err(GraphicsError::InvalidRectangle);
        }
        pixels.validate(rect.width(), rect.height(), desc.format)?;
        let pixels = Arc::new(pixels);
        let image = self
            .images
            .get_mut(&texture.id())
            .ok_or(GraphicsError::ForeignTexture)?;
        if desc.rect() == rect
            && pixels.pitch == desc.pitch()?
            && pixels.bytes.len() == desc.byte_len()?
        {
            image.shadow = Shadow::Known(Arc::clone(&pixels));
        } else {
            if matches!(image.shadow, Shadow::Zero) || desc.rect() == rect {
                image.shadow = Shadow::Known(Arc::new(PixelData::zeroed(desc)?));
            }
            if let Shadow::Known(shadow) = &mut image.shadow {
                Arc::make_mut(shadow).write_rect(rect, desc.format, &pixels);
            }
        }
        self.record(Command::Upload {
            texture: texture.clone(),
            rect,
            pixels,
        });
        Ok(())
    }

    pub fn record(&mut self, command: Command) {
        self.sequence += 1;
        match &command {
            Command::Upload { texture, .. } => self.use_image(texture, true, false),
            Command::UploadBuffer { buffer, .. } => self.use_buffer(buffer),
            Command::CopyDepthStencil { source, target } => {
                self.use_image(source, false, false);
                self.use_image(target, true, true);
            }
            Command::DepthUpload { target, .. } => self.use_image(target, true, true),
            Command::Fence | Command::Timestamp(_) => {}
            Command::Blit(blit) => self.use_blit(blit, true),
            Command::Scale(scale) => {
                self.use_image(&scale.source, false, false);
                self.use_image(&scale.target, true, true);
            }
            Command::Clear(clear) => {
                if let Some(target) = &clear.target {
                    self.use_image(target, clear.color.is_some(), clear.color.is_some());
                }
                if let Some(depth) = &clear.depth {
                    let writes_depth = clear.depth_value.is_some() || clear.stencil_value.is_some();
                    self.use_image(depth, writes_depth, writes_depth);
                }
            }
            Command::Draw(draw) => {
                let writes_color = draw.state.color_write_mask & 15 != 0;
                self.use_image(&draw.target, writes_color, writes_color);
                if let Some(depth) = &draw.depth {
                    let writes_depth = draw.state.depth_write || draw.state.stencil.is_some();
                    self.use_image(depth, writes_depth, writes_depth);
                }
                for stage in &draw.stages {
                    if let Some(texture) = &stage.texture {
                        self.use_image(texture, false, false);
                    }
                    for mip in &stage.mipmaps {
                        self.use_image(mip, false, false);
                    }
                }
            }
            Command::ProgramDraw(draw) => {
                for (slot, target) in draw.targets.iter().enumerate() {
                    if let Some(target) = target {
                        let writes_color = draw.program.writes_color(slot as u32)
                            && draw.state.color_write_mask & 15 != 0;
                        self.use_image(target, writes_color, writes_color);
                    }
                }
                if let Some(depth) = &draw.depth {
                    let writes_depth = draw.state.depth_write || draw.state.stencil.is_some();
                    self.use_image(depth, writes_depth, writes_depth);
                }
                for stream in &draw.streams {
                    self.use_buffer(&stream.buffer);
                }
                if let Some(indices) = &draw.indices {
                    self.use_buffer(&indices.buffer);
                }
                for binding in &draw.textures {
                    self.use_image(&binding.texture, false, false);
                    for mip in &binding.mipmaps {
                        self.use_image(mip, false, false);
                    }
                }
                for token in &draw.occlusion {
                    token.record_sample();
                }
            }
            Command::Preload(texture) => self.use_image(texture, false, false),
            Command::EvictManaged => {}
            Command::Present(present) => {
                self.pending_present = true;
                if let Some(image) = self.images.get_mut(&present.texture.id()) {
                    image.last_present = self.sequence;
                }
                self.use_image(&present.texture, false, false);
                for overlay in &present.overlays {
                    self.use_blit(overlay, false);
                }
            }
        }
        self.commands.push(command);
    }

    pub(crate) fn discard_texture_contents(&mut self, texture: &Texture) {
        if self.texture_revision(texture) == 0 {
            return;
        }
        let depth = texture.desc().format.is_depth();
        self.record(Command::Clear(Clear {
            target: (!depth).then(|| texture.clone()),
            depth: depth.then(|| texture.clone()),
            rects: Vec::new(),
            color: (!depth).then_some(0),
            depth_value: depth.then_some(0.0),
            stencil_value: (texture.desc().format == PixelFormat::Depth24Stencil8).then_some(0),
        }));
        if let Some(image) = self.images.get_mut(&texture.id()) {
            image.shadow = Shadow::Zero;
        }
    }

    pub fn texture_revision(&self, texture: &Texture) -> u64 {
        self.images
            .get(&texture.id())
            .map_or(0, |image| image.revision)
    }

    pub fn texture_busy(&self, texture: &Texture) -> bool {
        self.images
            .get(&texture.id())
            .is_some_and(|image| image.last_use > self.completed)
    }

    pub(crate) fn pending_display_read(&self, texture: &Texture) -> Option<u64> {
        let serial = self.images.get(&texture.id())?.last_present;
        (serial > self.completed).then_some(serial)
    }

    pub(crate) fn queued_present_index(&self, serial: u64) -> Option<usize> {
        let start = self.sequence - self.commands.len() as u64;
        let index = usize::try_from(serial.checked_sub(start + 1)?).ok()?;
        matches!(self.commands.get(index), Some(Command::Present(_))).then_some(index)
    }

    pub(crate) fn supersede_present(&mut self, index: usize) {
        // Keep command serials and all preceding renders alive through submission.
        if let Command::Present(present) = &self.commands[index]
            && let Some(image) = self.images.get_mut(&present.texture.id())
        {
            let serial = self.sequence - (self.commands.len() - index - 1) as u64;
            if image.last_present == serial {
                image.last_present = 0;
            }
        }
        self.commands[index] = Command::Fence;
    }

    pub fn pending_present(&self) -> bool {
        self.pending_present
    }

    pub fn has_commands(&self) -> bool {
        !self.commands.is_empty()
    }

    pub fn sequence(&self) -> u64 {
        self.sequence
    }

    pub fn completed_sequence(&self) -> u64 {
        self.completed
    }

    pub fn request_flush(&mut self) {
        self.flush_requested = true;
    }

    pub fn take_flush_requested(&mut self) -> bool {
        std::mem::take(&mut self.flush_requested)
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn commands_since(&self, sequence: u64) -> &[Command] {
        let added = self
            .sequence
            .saturating_sub(sequence)
            .min(self.commands.len() as u64) as usize;
        &self.commands[self.commands.len() - added..]
    }

    pub fn take_commands(&mut self) -> Vec<Command> {
        self.pending_present = false;
        self.flush_requested = false;
        std::mem::take(&mut self.commands)
    }

    pub fn complete_through(&mut self, sequence: u64) {
        self.completed = self.completed.max(sequence.min(self.sequence));
    }

    fn use_blit(&mut self, blit: &Blit, write_target: bool) {
        self.use_image(&blit.target, write_target, write_target);
        if let Some(source) = &blit.source {
            self.use_image(source, false, false);
        }
    }

    fn use_image(&mut self, texture: &Texture, written: bool, invalidate: bool) {
        if let Some(image) = self.images.get_mut(&texture.id()) {
            image.last_use = self.sequence;
            if written {
                image.revision = self.sequence;
            }
            if invalidate {
                image.shadow = Shadow::Gpu;
            }
        }
    }

    pub(crate) fn collect_garbage(&mut self) {
        self.images.retain(|_, image| {
            let active = image.texture.0.strong_count() != 0 || image.last_use > self.completed;
            if !active {
                self.reserved_bytes -= image.size;
            }
            active
        });
        self.buffers.retain(|_, buffer| {
            let active = buffer.buffer.is_live() || buffer.last_use > self.completed;
            if !active {
                self.reserved_bytes -= buffer.size;
            }
            active
        });
    }

    fn use_buffer(&mut self, buffer: &Buffer) {
        if let Some(state) = self.buffers.get_mut(&buffer.id()) {
            state.last_use = self.sequence;
        }
    }
}
