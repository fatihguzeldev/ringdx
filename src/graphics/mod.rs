mod arena;
mod commands;
mod pixels;

use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};

pub use arena::Arena;
pub use commands::{
    AlphaTest, BlendState, Blit, Clear, ColorTransform, Command, Draw, GammaRamp, Palette, Present,
    RasterState, StencilState, TextureStage, Topology, Vertex, Viewport,
};
pub use pixels::{PixelData, PixelFormat, Rect, TextureDesc};

const DEFAULT_MAX_EXTENT: u32 = 8192;
const DEFAULT_BUDGET_BYTES: u64 = 512 * 1024 * 1024;
static NEXT_TEXTURE: AtomicU64 = AtomicU64::new(1);

#[derive(Debug)]
struct TextureIdentity {
    id: u64,
    desc: TextureDesc,
}

#[derive(Clone, Debug)]
pub struct Texture(Arc<TextureIdentity>);

impl Texture {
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
    last_use: u64,
}

/// Owns the shared backing identities and ordered operations for one graphics session.
pub struct Graphics {
    max_extent: u32,
    budget_bytes: u64,
    reserved_bytes: u64,
    images: HashMap<u64, ImageState>,
    commands: Vec<Command>,
    sequence: u64,
    completed: u64,
    pending_present: bool,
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
            max_extent: max_extent.min(i32::MAX as u32),
            budget_bytes,
            reserved_bytes: 0,
            images: HashMap::new(),
            commands: Vec::new(),
            sequence: 0,
            completed: 0,
            pending_present: false,
        }
    }

    pub fn max_extent(&self) -> u32 {
        self.max_extent
    }

    pub fn budget_bytes(&self) -> u64 {
        self.budget_bytes
    }

    pub fn allocated_bytes(&self) -> u64 {
        self.images
            .values()
            .filter(|image| image.texture.0.strong_count() != 0 || image.last_use > self.completed)
            .map(|image| image.size)
            .sum()
    }

    pub fn create_texture(&mut self, desc: TextureDesc) -> Result<Texture, GraphicsError> {
        if desc.width == 0
            || desc.height == 0
            || desc.width > self.max_extent
            || desc.height > self.max_extent
        {
            return Err(GraphicsError::InvalidDescriptor);
        }
        let size = (u64::from(desc.width) * u64::from(desc.height))
            .checked_mul(u64::from(desc.format.bytes_per_pixel().max(4)))
            .ok_or(GraphicsError::OutOfMemory)?;
        if size > self.budget_bytes.saturating_sub(self.reserved_bytes) {
            self.collect_garbage();
            if size > self.budget_bytes.saturating_sub(self.reserved_bytes) {
                return Err(GraphicsError::OutOfMemory);
            }
        }
        let id = NEXT_TEXTURE.fetch_add(1, Ordering::Relaxed);
        let texture = Texture(Arc::new(TextureIdentity { id, desc }));
        self.images.insert(
            id,
            ImageState {
                texture: texture.weak(),
                size,
                shadow: Shadow::Zero,
                revision: 0,
                last_use: 0,
            },
        );
        self.reserved_bytes += size;
        Ok(texture)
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
            Command::Blit(blit) => self.use_blit(blit, true),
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
            Command::Preload(texture) => self.use_image(texture, false, false),
            Command::EvictManaged => {}
            Command::Present(present) => {
                self.pending_present = true;
                self.use_image(&present.texture, false, false);
                for overlay in &present.overlays {
                    self.use_blit(overlay, false);
                }
            }
        }
        self.commands.push(command);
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

    pub fn pending_present(&self) -> bool {
        self.pending_present
    }

    pub fn has_commands(&self) -> bool {
        !self.commands.is_empty()
    }

    pub fn sequence(&self) -> u64 {
        self.sequence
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
    }
}
