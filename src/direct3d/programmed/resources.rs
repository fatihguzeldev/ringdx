mod texture;
use texture::Shape;
pub use texture::{Box3d, BoxLease, TextureRequest, VolumeDesc};

use std::{cell::RefCell, collections::VecDeque, ops::Range, rc::Rc, sync::Arc};

use serde::{Deserialize, Serialize};

use crate::graphics::{Blit, Buffer, Command, Graphics, PixelData, Rect, Texture, TextureDesc};
use crate::shaders::{Shader, VertexDeclaration};

use super::{
    Error, Handle, IndexType, LockFlags, LockKind, Pool, Result, Session, Usage, device::SwapChain,
};

pub(crate) const MAX_BUFFER_BYTES: u32 = 256 * 1024 * 1024;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct BufferLease {
    pub token: u64,
    pub offset: u32,
    #[serde(with = "serde_bytes")]
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ImageLease {
    pub token: u64,
    pub rect: Rect,
    pub pixels: PixelData,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BufferType {
    Vertex,
    Index16,
    Index32,
}

impl BufferType {
    pub(crate) fn index_type(self) -> Option<IndexType> {
        match self {
            Self::Vertex => None,
            Self::Index16 => Some(IndexType::Uint16),
            Self::Index32 => Some(IndexType::Uint32),
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct ImageSpec {
    #[serde(default)]
    pub sample_count: u32,
    #[serde(default)]
    pub sample_quality: u32,
    pub desc: TextureDesc,
    #[serde(default = "one_level")]
    pub levels: u32,
    pub pool: Pool,
    #[serde(default)]
    pub usage: Usage,
    #[serde(default)]
    pub lockable: bool,
    #[serde(default)]
    pub surface: bool,
}

const fn one_level() -> u32 {
    1
}

pub(super) struct Resource {
    pub(super) discard_depth: bool,
    // A texture/volume view keeps its container alive while retained by any caller or binding.
    pub(super) container: Option<Handle>,
    pub(super) owner: Handle,
    pub(super) generation: u64,
    pub(super) pool: Pool,
    pub(super) usage: Usage,
    pub(super) kind: ResourceKind,
    pub(super) external: u32,
    pub(super) internal: u32,
}

pub(super) enum ResourceKind {
    Buffer(BufferResource),
    SharedBuffer(Handle),
    Image(ImageResource),
    Shader(Arc<Shader>),
    Declaration(Arc<VertexDeclaration>),
    StateBlock(Box<super::stateblock::StateBlock>),
    SwapChain(SwapChain),
    ImplicitSwapChain,
}

#[derive(Clone)]
pub(super) struct ImageResource {
    pub(super) levels: Vec<Rc<RefCell<ImageLevel>>>,
    shape: Shape,
    pub(super) lockable: bool,
    pub(super) surface: bool,
}

impl ImageResource {
    pub(super) fn caller_memory(desc: TextureDesc, pixels: PixelData) -> Result<Self> {
        let pitch = desc
            .format
            .row_bytes(desc.width)
            .ok_or(Error::INVALID_CALL)?;
        let size = usize::try_from(u64::from(pitch) * u64::from(desc.height))
            .map_err(|_| Error::INVALID_CALL)?;
        if pixels.pitch != pitch || pixels.bytes.len() != size {
            return Err(Error::INVALID_CALL);
        }
        Ok(Self {
            levels: vec![Rc::new(RefCell::new(ImageLevel {
                desc,
                gpu: None,
                cpu: Some(Arc::new(pixels)),
                volume_lock: None,
                dirty: Some(vec![desc.rect()]),
                lease: None,
                texture_level: true,
                palette_cache: None,
                caller_backed: true,
            }))],
            shape: Shape::Flat,
            lockable: true,
            surface: false,
        })
    }

    pub(super) fn level(&self, index: u32) -> Result<&Rc<RefCell<ImageLevel>>> {
        if self.shape != Shape::Flat {
            return Err(Error::INVALID_CALL);
        }
        self.levels.get(index as usize).ok_or(Error::INVALID_CALL)
    }

    pub(super) fn locked(&self) -> bool {
        self.levels.iter().any(|level| level.borrow().locked())
    }

    pub(super) fn texture(&self, level: u32) -> Result<Texture> {
        let image = self.level(level)?.borrow();
        if image.lease.is_some() {
            return Err(Error::INVALID_CALL);
        }
        image.gpu.clone().ok_or(Error::INVALID_CALL)
    }

    pub(super) fn cancel_lease(&self, holder: Handle) {
        for level in &self.levels {
            let mut level = level.borrow_mut();
            if level
                .volume_lock
                .as_ref()
                .is_some_and(|lock| lock.holder == holder)
            {
                level.volume_lock = None;
            }
            if level
                .lease
                .as_ref()
                .is_some_and(|lease| lease.holder == holder)
            {
                level.lease = None;
            }
        }
    }
}

pub(super) struct ImageLevel {
    pub(super) desc: TextureDesc,
    pub(super) gpu: Option<Texture>,
    cpu: Option<Arc<PixelData>>,
    volume_lock: Option<texture::LockedVolume>,
    // D3D records dirt on level zero; views share this record with their texture.
    dirty: Option<Vec<Rect>>,
    lease: Option<LockedImage>,
    pub(super) texture_level: bool,
    caller_backed: bool,
    palette_cache: Option<ExpandedPalette>,
}

struct ExpandedPalette {
    source_id: u64,
    revision: u64,
    palette: crate::graphics::Palette,
    texture: Texture,
}

impl ImageLevel {
    fn sampled(
        &mut self,
        graphics: &mut Graphics,
        palette: Option<&crate::graphics::Palette>,
    ) -> Result<Texture> {
        let source = self.resident(graphics)?;
        let Some(palette) = palette else {
            return Ok(source);
        };
        let revision = graphics.texture_revision(&source);
        if let Some(cache) = &self.palette_cache
            && cache.source_id == source.id()
            && cache.revision == revision
            && Arc::ptr_eq(&cache.palette, palette)
        {
            return Ok(cache.texture.clone());
        }
        let texture = match &self.palette_cache {
            Some(cache) => cache.texture.clone(),
            None => graphics.create_texture(TextureDesc {
                format: crate::graphics::PixelFormat::Rgba8888,
                ..self.desc
            })?,
        };
        let rect = self.desc.rect();
        let mut blit = exact_copy(source.clone(), texture.clone(), rect, rect);
        blit.source_palette = Some(Arc::clone(palette));
        graphics.record(Command::Blit(blit));
        self.palette_cache = Some(ExpandedPalette {
            source_id: source.id(),
            revision,
            palette: Arc::clone(palette),
            texture: texture.clone(),
        });
        Ok(texture)
    }

    fn detach_after_loss(&mut self, graphics: &Graphics) {
        if let Some(texture) = self.gpu.take() {
            self.cpu = graphics.retained_pixels(&texture);
        }
    }

    pub(super) fn locked(&self) -> bool {
        self.lease.is_some() || self.volume_lock.is_some()
    }

    fn resident(&mut self, graphics: &mut Graphics) -> Result<Texture> {
        if self.locked() {
            return Err(Error::INVALID_CALL);
        }
        if let Some(texture) = &self.gpu {
            return Ok(texture.clone());
        }
        let texture = graphics.create_texture(self.desc)?;
        if let Some(pixels) = &self.cpu {
            graphics.upload(&texture, self.desc.rect(), pixels.as_ref().clone())?;
        }
        self.gpu = Some(texture.clone());
        Ok(texture)
    }

    pub(super) fn mark_dirty(&mut self, rect: Rect) {
        if let Some(regions) = &mut self.dirty {
            if regions.iter().any(|region| region.contains(rect)) {
                return;
            }
            regions.retain(|region| !rect.contains(*region));
            regions.push(rect);
        }
    }

    pub(super) fn replace_system_pixels(&mut self, pixels: PixelData) -> Result<()> {
        if self.caller_backed {
            return self.write_caller_pixels(pixels);
        }
        if self.locked() || self.gpu.is_some() || pixels.pitch != self.desc.pitch()? {
            return Err(Error::INVALID_CALL);
        }
        pixels.validate(self.desc.width, self.desc.height, self.desc.format)?;
        self.cpu = Some(Arc::new(pixels));
        Ok(())
    }

    pub(super) fn read_caller_pixels(&self) -> Result<PixelData> {
        let input = self.caller_pixels()?;
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(input.bytes.len())
            .map_err(|_| Error::OUT_OF_VIDEO_MEMORY)?;
        bytes.extend_from_slice(&input.bytes);
        Ok(PixelData {
            bytes,
            pitch: input.pitch,
        })
    }

    pub(super) fn write_caller_pixels(&mut self, pixels: PixelData) -> Result<()> {
        let current = self.caller_pixels()?;
        if pixels.pitch != current.pitch || pixels.bytes.len() != current.bytes.len() {
            return Err(Error::INVALID_CALL);
        }
        self.cpu_storage()?.bytes.copy_from_slice(&pixels.bytes);
        self.mark_dirty(self.desc.rect());
        Ok(())
    }

    fn caller_pixels(&self) -> Result<&PixelData> {
        if !self.caller_backed || self.locked() {
            return Err(Error::INVALID_CALL);
        }
        self.cpu.as_deref().ok_or(Error::INVALID_CALL)
    }

    pub(super) fn pixels_for_processing(&self, graphics: &mut Graphics) -> Result<Arc<PixelData>> {
        if self.locked() {
            return Err(Error::INVALID_CALL);
        }
        if let Some(texture) = &self.gpu {
            graphics.pixels(texture).ok_or_else(|| Error::Readback {
                texture: texture.clone(),
            })?;
            graphics
                .retained_pixels(texture)
                .ok_or(Error::OUT_OF_VIDEO_MEMORY)
        } else if let Some(pixels) = &self.cpu {
            Ok(pixels.clone())
        } else {
            Ok(Arc::new(PixelData::zeroed(self.desc)?))
        }
    }

    pub(super) fn cpu_storage(&mut self) -> Result<&mut PixelData> {
        if self.cpu.is_none() {
            self.cpu = Some(Arc::new(PixelData::zeroed(self.desc)?));
        }
        Ok(Arc::make_mut(
            self.cpu.as_mut().expect("initialized CPU image"),
        ))
    }
}

struct LockedImage {
    token: u64,
    holder: Handle,
    rect: Rect,
    pitch: u32,
    flags: LockFlags,
}

pub(super) struct BufferResource {
    pub(super) vertex_fvf: u32,
    pub(super) buffer_type: BufferType,
    pub(super) size: u32,
    pub(super) gpu: Option<Buffer>,
    bytes: Vec<u8>,
    lease: Option<LockedBuffer>,
    uses: VecDeque<(Range<u32>, u64)>,
    index_cache: Option<(Range<u32>, (u32, u32))>,
    repeated_stream: Option<(InstanceLayout, Buffer)>,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) struct InstanceLayout {
    pub first: u32,
    pub offset: u32,
    pub stride: u32,
    pub width: u32,
    pub divisor: u32,
    pub instances: u32,
}

struct LockedBuffer {
    holder: Handle,
    token: u64,
    range: Range<u32>,
    flags: LockFlags,
}

impl BufferResource {
    pub(super) fn discard_contents(&mut self) {
        self.bytes.fill(0);
        self.gpu = None;
        self.lease = None;
        self.uses.clear();
        self.index_cache = None;
        self.repeated_stream = None;
    }

    pub(super) fn cancel_lease(&mut self, holder: Handle) {
        if self
            .lease
            .as_ref()
            .is_some_and(|lease| lease.holder == holder)
        {
            self.lease = None;
        }
    }

    pub(super) fn repeat_instances(
        &mut self,
        graphics: &mut Graphics,
        layout: InstanceLayout,
    ) -> Result<(Buffer, u32)> {
        if self.locked() {
            return Err(Error::INVALID_CALL);
        }
        let stride = layout.width.next_multiple_of(4);
        if let Some((previous, buffer)) = &self.repeated_stream
            && *previous == layout
        {
            return Ok((buffer.clone(), stride));
        }
        let size = stride
            .checked_mul(layout.instances)
            .filter(|size| *size <= MAX_BUFFER_BYTES)
            .ok_or(Error::OUT_OF_VIDEO_MEMORY)?;
        let mut repeated = zero_bytes(size as usize)?;
        for (index, destination) in repeated.chunks_exact_mut(stride as usize).enumerate() {
            let source = layout.offset as usize
                + ((layout.first as usize + index) / layout.divisor as usize)
                    * layout.stride as usize;
            let end = source + layout.width as usize;
            destination[..layout.width as usize]
                .copy_from_slice(self.bytes.get(source..end).ok_or(Error::INVALID_CALL)?);
        }
        let buffer = graphics.create_buffer(size)?;
        graphics.upload_buffer(&buffer, 0, repeated)?;
        self.repeated_stream = Some((layout, buffer.clone()));
        Ok((buffer, stride))
    }

    pub(super) fn resident(&mut self, graphics: &mut Graphics) -> Result<Buffer> {
        if self.locked() {
            return Err(Error::INVALID_CALL);
        }
        if let Some(buffer) = &self.gpu {
            return Ok(buffer.clone());
        }
        let buffer = graphics.create_buffer(self.size)?;
        graphics.upload_buffer(
            &buffer,
            0,
            aligned_upload(0, self.size as usize, &self.bytes, None)?,
        )?;
        self.gpu = Some(buffer.clone());
        Ok(buffer)
    }

    pub(super) fn locked(&self) -> bool {
        self.lease.is_some()
    }

    pub(super) fn vertex_bytes(&self) -> Result<&[u8]> {
        if self.buffer_type != BufferType::Vertex || self.locked() {
            return Err(Error::INVALID_CALL);
        }
        Ok(&self.bytes)
    }

    pub(super) fn mark_used(&mut self, byte_range: Range<u32>, sequence: u64, completed: u64) {
        self.trim_uses(completed);
        if let Some(previous) = self.uses.back_mut()
            && previous.0 == byte_range
        {
            previous.1 = sequence;
            return;
        }
        self.uses.push_back((byte_range, sequence));
    }

    fn trim_uses(&mut self, completed: u64) {
        while self
            .uses
            .front()
            .is_some_and(|(_, sequence)| *sequence <= completed)
        {
            self.uses.pop_front();
        }
    }

    pub(super) fn index_range(&mut self, elements: Range<u32>) -> Result<(u32, u32)> {
        if let Some((previous, result)) = &self.index_cache
            && previous == &elements
        {
            return Ok(*result);
        }
        let values = self.indices(elements.clone())?;
        let result = values.fold((u32::MAX, 0), |(min, max), value| {
            (min.min(value), max.max(value))
        });
        self.index_cache = Some((elements, result));
        Ok(result)
    }

    pub(super) fn indices(&self, elements: Range<u32>) -> Result<impl Iterator<Item = u32> + '_> {
        let index_type = self.buffer_type.index_type().ok_or(Error::INVALID_CALL)?;
        let width = index_type.size();
        let start = elements
            .start
            .checked_mul(width)
            .ok_or(Error::INVALID_CALL)?;
        let end = elements.end.checked_mul(width).ok_or(Error::INVALID_CALL)?;
        let data = self
            .bytes
            .get(start as usize..end as usize)
            .ok_or(Error::INVALID_CALL)?;
        Ok(data
            .chunks_exact(width as usize)
            .map(move |value| match index_type {
                IndexType::Uint16 => u32::from(u16::from_le_bytes([value[0], value[1]])),
                IndexType::Uint32 => u32::from_le_bytes([value[0], value[1], value[2], value[3]]),
            }))
    }
}

pub(super) fn image_resource(graphics: &mut Graphics, spec: ImageSpec) -> Result<ImageResource> {
    allocate_image(graphics, spec, Shape::Flat, true)
}

fn allocate_image(
    graphics: &mut Graphics,
    spec: ImageSpec,
    shape: Shape,
    gpu_available: bool,
) -> Result<ImageResource> {
    let ImageSpec {
        desc,
        sample_count,
        sample_quality,
        levels,
        pool,
        usage,
        lockable,
        surface,
    } = spec;
    let sample_count = sample_count.max(1);
    if sample_quality != 0
        || sample_count > 1 && !super::supports_samples(desc.format, sample_count)
    {
        return Err(Error::NOT_AVAILABLE);
    }
    if sample_count > 1
        && (!surface
            || lockable
            || levels != 1
            || pool != Pool::Default
            || !usage.has(Usage::RENDER_TARGET | Usage::DEPTH_STENCIL))
    {
        return Err(Error::INVALID_CALL);
    }
    usage.validate_image(pool, desc.format)?;
    if desc.format == crate::graphics::PixelFormat::A1 && shape != Shape::Flat {
        return Err(Error::INVALID_CALL);
    }
    if desc.width == 0
        || desc.height == 0
        || desc.width > graphics.max_extent()
        || desc.height > graphics.max_extent()
    {
        return Err(Error::INVALID_CALL);
    }
    let max_levels = u32::BITS
        - desc
            .width
            .max(desc.height)
            .max(shape.volume_depth())
            .leading_zeros();
    let levels = if levels == 0 { max_levels } else { levels };
    if levels > max_levels || surface && levels != 1 || desc.format.is_depth() && levels != 1 {
        return Err(Error::INVALID_CALL);
    }
    if desc.format.is_lockable_plane() && (!surface || levels != 1 || sample_count != 1) {
        return Err(Error::INVALID_CALL);
    }
    if lockable && desc.format.is_depth() && !desc.format.is_lockable_plane() {
        return Err(Error::NOT_AVAILABLE);
    }

    let mut storage = Vec::with_capacity(levels as usize);
    for level in 0..levels {
        let desc = TextureDesc {
            width: (desc.width >> level).max(1),
            height: (desc.height >> level).max(1),
            ..desc
        };
        for _ in 0..shape.planes(level) {
            let gpu = if gpu_available && pool.gpu_visible() && !desc.format.is_lockable_plane() {
                Some(graphics.create_attachment(desc, sample_count)?)
            } else {
                None
            };
            storage.push(Rc::new(RefCell::new(ImageLevel {
                desc,
                gpu,
                cpu: None,
                volume_lock: None,
                dirty: (pool == Pool::SystemMem && level == 0 && !surface)
                    .then(|| vec![desc.rect()]),
                lease: None,
                texture_level: !surface,
                palette_cache: None,
                caller_backed: false,
            })));
        }
    }
    let lockable = lockable
        || desc.format.is_lockable_plane()
        || !matches!(pool, Pool::Default)
        || usage.has(Usage::DYNAMIC);
    Ok(ImageResource {
        levels: storage,
        shape,
        lockable,
        surface,
    })
}

impl Session {
    pub(super) fn evict_managed(&mut self, graphics: &mut Graphics, owner: Handle) -> Result<()> {
        let device = self.device(owner)?;
        device.state.check()?;
        if device.version.is_ex() {
            return Err(Error::INVALID_CALL);
        }
        let resources = self
            .resources
            .iter()
            .filter(|(_, r)| r.owner == owner && r.pool == Pool::Managed)
            .map(|(id, _)| id)
            .collect::<Vec<_>>();
        for id in resources {
            match &mut self
                .resources
                .get_mut(id)
                .expect("live managed object")
                .kind
            {
                ResourceKind::Buffer(buffer) => {
                    buffer.gpu = None;
                    buffer.repeated_stream = None;
                }
                ResourceKind::Image(image) => {
                    for plane in &image.levels {
                        let mut plane = plane.borrow_mut();
                        if let Some(texture) = &plane.gpu {
                            let retained = graphics.retained_pixels(texture);
                            // A queued GPU-only writer still owns these contents.
                            if retained.is_some() || graphics.texture_revision(texture) == 0 {
                                plane.cpu = retained;
                                plane.gpu = None;
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        graphics.collect_garbage();
        graphics.record(Command::EvictManaged);
        Ok(())
    }

    pub fn readback_texture(
        &self,
        graphics: &mut Graphics,
        owner: Handle,
        surface: Handle,
        level: u32,
    ) -> Result<Texture> {
        if self.resource(surface, owner)?.pool == Pool::Managed {
            return self
                .image(surface, owner)?
                .level(level)?
                .borrow_mut()
                .resident(graphics);
        }
        self.surface_texture(owner, surface, level)
    }

    pub(super) fn add_resource(
        &mut self,
        owner: Handle,
        pool: Pool,
        usage: Usage,
        kind: ResourceKind,
        implicit: bool,
    ) -> Result<Handle> {
        let generation = self.device(owner)?.generation;
        Ok(Handle(self.resources.insert(Resource {
            discard_depth: false,
            container: None,
            owner,
            generation,
            pool,
            usage,
            kind,
            external: u32::from(!implicit),
            internal: u32::from(implicit),
        })))
    }

    pub(super) fn resource(&self, resource: Handle, owner: Handle) -> Result<&Resource> {
        let resource = self.resources.get(resource.0).ok_or(Error::INVALID_CALL)?;
        if resource.owner != owner {
            return Err(Error::INVALID_CALL);
        }
        if resource.pool == Pool::Default && resource.generation != self.device(owner)?.generation {
            return Err(Error::DEVICE_LOST);
        }
        Ok(resource)
    }

    pub(super) fn image(&self, image: Handle, owner: Handle) -> Result<&ImageResource> {
        match &self.resource(image, owner)?.kind {
            ResourceKind::Image(image) => Ok(image),
            _ => Err(Error::INVALID_CALL),
        }
    }

    pub(super) fn buffer(&self, buffer: Handle, owner: Handle) -> Result<&BufferResource> {
        match &self.resource(buffer, owner)?.kind {
            ResourceKind::Buffer(buffer) => Ok(buffer),
            ResourceKind::SharedBuffer(token) => Ok(&self
                .ex
                .buffers
                .get(token.0)
                .ok_or(Error::INVALID_CALL)?
                .data),
            _ => Err(Error::INVALID_CALL),
        }
    }

    pub(super) fn buffer_mut(
        &mut self,
        buffer: Handle,
        owner: Handle,
    ) -> Result<&mut BufferResource> {
        self.resource(buffer, owner)?;
        match &mut self
            .resources
            .get_mut(buffer.0)
            .ok_or(Error::INVALID_CALL)?
            .kind
        {
            ResourceKind::SharedBuffer(token) => Ok(&mut self
                .ex
                .buffers
                .get_mut(token.0)
                .ok_or(Error::INVALID_CALL)?
                .data),
            ResourceKind::Buffer(buffer) => Ok(buffer),
            _ => Err(Error::INVALID_CALL),
        }
    }

    pub(super) fn resource_gpu_available(&self, owner: Handle) -> Result<bool> {
        let device = self.device(owner)?;
        if device.version == super::Version::D3d9
            && matches!(
                device.state,
                super::DeviceStatus::Lost | super::DeviceStatus::NotReset
            )
        {
            Ok(false)
        } else {
            device.state.check()?;
            Ok(true)
        }
    }

    pub(super) fn create_image(
        &mut self,
        graphics: &mut Graphics,
        owner: Handle,
        spec: ImageSpec,
    ) -> Result<Handle> {
        let device = self.device(owner)?;
        let gpu_available = self.resource_gpu_available(owner)?;
        if device.version.is_ex() && spec.pool == Pool::Managed {
            return Err(Error::INVALID_CALL);
        }
        if spec.desc.format.is_lockable_plane() && !device.version.is_ex() {
            return Err(Error::NOT_AVAILABLE);
        }
        if spec.desc.format == crate::graphics::PixelFormat::A1
            && (!super::d3d9ex::supports_a1(graphics, device.version) || spec.levels != 1)
        {
            return Err(Error::NOT_AVAILABLE);
        }
        let image = allocate_image(graphics, spec, Shape::Flat, gpu_available)?;
        self.add_resource(
            owner,
            spec.pool,
            spec.usage,
            ResourceKind::Image(image),
            false,
        )
    }

    pub(super) fn share_image(
        &mut self,
        owner: Handle,
        image: ImageResource,
        pool: Pool,
        usage: Usage,
    ) -> Result<Handle> {
        self.device(owner)?.state.check()?;
        self.add_resource(owner, pool, usage, ResourceKind::Image(image), false)
    }

    pub(super) fn surface_level(
        &mut self,
        owner: Handle,
        handle: Handle,
        level: u32,
    ) -> Result<Handle> {
        let resource = self.resource(handle, owner)?;
        let ResourceKind::Image(image) = &resource.kind else {
            return Err(Error::INVALID_CALL);
        };
        if image.surface {
            return Err(Error::INVALID_CALL);
        }
        let view = Rc::clone(image.level(level)?);
        self.subresource_view(owner, handle, vec![view], Shape::Flat)
    }

    fn subresource_view(
        &mut self,
        owner: Handle,
        parent: Handle,
        levels: Vec<Rc<RefCell<ImageLevel>>>,
        shape: Shape,
    ) -> Result<Handle> {
        let resource = self.resource(parent, owner)?;
        let pool = resource.pool;
        let usage = resource.usage;
        let lockable = self.image(parent, owner)?.lockable;
        let existing = self.resources.iter().find_map(|(id, resource)| {
            if resource.owner == owner
                && resource.container == Some(parent)
                && let ResourceKind::Image(image) = &resource.kind
                && image.surface
                && image.shape == shape
                && Rc::ptr_eq(&image.levels[0], &levels[0])
            {
                return Some(Handle(id));
            }
            None
        });
        if let Some(handle) = existing {
            self.add_ref(handle)?;
            return Ok(handle);
        }
        let view = self.add_resource(
            owner,
            pool,
            usage,
            ResourceKind::Image(ImageResource {
                levels,
                shape,
                lockable,
                surface: true,
            }),
            false,
        )?;
        if let Err(error) = self.retain_internal(parent) {
            self.release(view)?;
            return Err(error);
        }
        self.resources.get_mut(view.0).unwrap().container = Some(parent);
        Ok(view)
    }

    pub(super) fn create_buffer(
        &mut self,
        graphics: &mut Graphics,
        owner: Handle,
        size: u32,
        buffer_type: BufferType,
        pool: Pool,
        usage: Usage,
    ) -> Result<Handle> {
        let buffer = self.allocate_buffer(graphics, owner, size, buffer_type, pool, usage)?;
        self.add_resource(owner, pool, usage, ResourceKind::Buffer(buffer), false)
    }

    pub(super) fn allocate_buffer(
        &self,
        graphics: &mut Graphics,
        owner: Handle,
        size: u32,
        buffer_type: BufferType,
        pool: Pool,
        usage: Usage,
    ) -> Result<BufferResource> {
        let device = self.device(owner)?;
        let gpu_available = self.resource_gpu_available(owner)?;
        if device.version.is_ex() && pool == Pool::Managed {
            return Err(Error::INVALID_CALL);
        }
        usage.validate_buffer(pool)?;
        if usage.has(Usage::SOFTWARE_PROCESSING)
            && !device.creation.mixed()
            && !device.creation.software()
        {
            return Err(Error::INVALID_CALL);
        }
        if usage.has(Usage::TEXT_API)
            && (!device.version.is_ex()
                || buffer_type != BufferType::Vertex
                || pool != Pool::Default)
        {
            return Err(Error::INVALID_CALL);
        }
        if size == 0
            || size > MAX_BUFFER_BYTES
            || buffer_type
                .index_type()
                .is_some_and(|index| !size.is_multiple_of(index.size()))
        {
            return Err(Error::INVALID_CALL);
        }
        let gpu = if gpu_available && pool.gpu_visible() {
            Some(graphics.create_buffer(size)?)
        } else {
            None
        };
        let bytes = zero_bytes(size as usize)?;
        Ok(BufferResource {
            vertex_fvf: 0,
            buffer_type,
            size,
            gpu,
            bytes,
            lease: None,
            uses: VecDeque::new(),
            index_cache: None,
            repeated_stream: None,
        })
    }

    pub(super) fn lock_buffer(
        &mut self,
        graphics: &Graphics,
        owner: Handle,
        handle: Handle,
        offset: u32,
        size: u32,
        flags: LockFlags,
    ) -> Result<BufferLease> {
        let gpu_available = self.resource_gpu_available(owner)?;
        let resource = self.resource(handle, owner)?;
        if let ResourceKind::SharedBuffer(token) = resource.kind
            && self
                .ex
                .buffers
                .get(token.0)
                .is_none_or(|entry| entry.creator != owner)
        {
            return Err(Error::INVALID_CALL);
        }
        flags.validate(LockKind::Buffer, resource.pool, resource.usage)?;
        let buffer = self.buffer_mut(handle, owner)?;
        if !gpu_available {
            buffer.gpu = None;
        }
        let end = if size == 0 {
            buffer.size
        } else {
            offset.checked_add(size).ok_or(Error::INVALID_CALL)?
        };
        if buffer.lease.is_some()
            || end > buffer.size
            || offset >= end
            || buffer.buffer_type.index_type().is_some_and(|index| {
                !(offset.is_multiple_of(index.size()) && end.is_multiple_of(index.size()))
            })
        {
            return Err(Error::INVALID_CALL);
        }
        if flags.has(LockFlags::DO_NOT_WAIT)
            && !flags.has(LockFlags::DISCARD | LockFlags::NO_OVERWRITE)
            && buffer
                .gpu
                .as_ref()
                .is_some_and(|buffer| graphics.buffer_busy(buffer))
        {
            return Err(Error::WAS_STILL_DRAWING);
        }
        let range = offset..end;
        if flags.has(LockFlags::NO_OVERWRITE) {
            buffer.trim_uses(graphics.completed_sequence());
            if buffer
                .uses
                .iter()
                .any(|(used, _)| range.start < used.end && used.start < range.end)
            {
                return Err(Error::INVALID_CALL);
            }
        }
        let bytes = if flags.has(LockFlags::DISCARD) {
            zero_bytes((end - offset) as usize)?
        } else {
            buffer.bytes[offset as usize..end as usize].to_vec()
        };
        let token = self.next_lease()?;
        self.buffer_mut(handle, owner)?.lease = Some(LockedBuffer {
            holder: handle,
            token,
            range,
            flags,
        });
        Ok(BufferLease {
            token,
            offset,
            bytes,
        })
    }

    pub(super) fn unlock_buffer(
        &mut self,
        graphics: &mut Graphics,
        owner: Handle,
        handle: Handle,
        token: u64,
        bytes: Vec<u8>,
    ) -> Result<()> {
        let gpu_available = self.resource_gpu_available(owner)?;
        let buffer = self.buffer_mut(handle, owner)?;
        if !gpu_available {
            buffer.gpu = None;
        }
        let lease = buffer.lease.as_ref().ok_or(Error::INVALID_CALL)?;
        if lease.token != token || lease.holder != handle {
            return Err(Error::INVALID_CALL);
        }
        if lease.flags.has(LockFlags::READ_ONLY) {
            if !bytes.is_empty() {
                return Err(Error::INVALID_CALL);
            }
            buffer.lease = None;
            return Ok(());
        }
        let start = lease.range.start as usize;
        let end = lease.range.end as usize;
        if bytes.len() != end - start {
            return Err(Error::INVALID_CALL);
        }
        if gpu_available && lease.flags.has(LockFlags::DISCARD) {
            let fresh = graphics.create_buffer(buffer.size)?;
            let aligned = aligned_upload(start, end, &bytes, None)?;
            graphics.upload_buffer(&fresh, (start & !3) as u32, aligned)?;
            buffer.gpu = Some(fresh);
            buffer.bytes.fill(0);
            buffer.uses.clear();
        } else if let Some(gpu) = &buffer.gpu {
            let aligned = aligned_upload(start, end, &bytes, Some(&buffer.bytes))?;
            graphics.upload_buffer(gpu, (start & !3) as u32, aligned)?;
        }
        buffer.bytes[start..end].copy_from_slice(&bytes);
        buffer.lease = None;
        buffer.index_cache = None;
        buffer.repeated_stream = None;
        Ok(())
    }

    pub(super) fn lock_image(
        &mut self,
        graphics: &mut Graphics,
        owner: Handle,
        handle: Handle,
        level: u32,
        rect: Option<Rect>,
        flags: LockFlags,
    ) -> Result<ImageLease> {
        let gpu_available = self.resource_gpu_available(owner)?;
        let resource = self.resource(handle, owner)?;
        flags.validate(LockKind::Image, resource.pool, resource.usage)?;
        let image = self.image(handle, owner)?;
        if !image.lockable {
            return Err(Error::INVALID_CALL);
        }
        let image = Rc::clone(image.level(level)?);
        let mut image = image.borrow_mut();
        if !gpu_available {
            image.detach_after_loss(graphics);
        }
        let full = image.desc.rect();
        let rect = rect.unwrap_or(full);
        if image.lease.is_some()
            || !full.contains(rect)
            || flags.has(LockFlags::DISCARD) && rect != full
        {
            return Err(Error::INVALID_CALL);
        }
        if flags.has(LockFlags::DO_NOT_WAIT)
            && !flags.has(LockFlags::DISCARD)
            && image
                .gpu
                .as_ref()
                .is_some_and(|texture| graphics.texture_busy(texture))
        {
            return Err(Error::WAS_STILL_DRAWING);
        }
        let output_desc = TextureDesc {
            width: rect.width(),
            height: rect.height(),
            format: image.desc.format,
        };
        let mut pixels = if image.caller_backed {
            let pitch = image.caller_pixels()?.pitch;
            let row = u64::from(
                output_desc
                    .format
                    .row_bytes(output_desc.width)
                    .ok_or(Error::INVALID_CALL)?,
            );
            let length = u64::from(rect.height() - 1) * u64::from(pitch) + row;
            let length = usize::try_from(length).map_err(|_| Error::OUT_OF_VIDEO_MEMORY)?;
            let mut bytes = Vec::new();
            bytes
                .try_reserve_exact(length)
                .map_err(|_| Error::OUT_OF_VIDEO_MEMORY)?;
            bytes.resize(length, 0);
            PixelData { bytes, pitch }
        } else {
            PixelData::zeroed(output_desc)?
        };
        if !flags.has(LockFlags::DISCARD) {
            if let Some(texture) = &image.gpu {
                let current = graphics.pixels(texture).ok_or_else(|| Error::Readback {
                    texture: texture.clone(),
                })?;
                copy_rows(current, &mut pixels, image.desc, rect, (0, 0));
            } else if let Some(cpu) = &image.cpu {
                copy_rows(cpu, &mut pixels, image.desc, rect, (0, 0));
            }
        }
        let token = self.next_lease()?;
        image.lease = Some(LockedImage {
            token,
            holder: handle,
            rect,
            pitch: pixels.pitch,
            flags,
        });
        Ok(ImageLease {
            token,
            rect,
            pixels,
        })
    }

    pub(super) fn unlock_image(
        &mut self,
        graphics: &mut Graphics,
        owner: Handle,
        handle: Handle,
        level: u32,
        token: u64,
        pixels: Option<PixelData>,
    ) -> Result<()> {
        let gpu_available = match self.resource_gpu_available(owner) {
            Ok(available) => available,
            Err(_) if self.resource(handle, owner)?.pool == Pool::SystemMem => false,
            Err(error) => return Err(error),
        };
        let image = self.image(handle, owner)?;
        if !image.lockable {
            return Err(Error::INVALID_CALL);
        }
        let mut image = image.level(level)?.borrow_mut();
        if !gpu_available {
            image.detach_after_loss(graphics);
        }
        let lease = image.lease.as_ref().ok_or(Error::INVALID_CALL)?;
        if lease.token != token || lease.holder != handle {
            return Err(Error::INVALID_CALL);
        }
        if lease.flags.has(LockFlags::READ_ONLY) {
            if pixels.is_some() {
                return Err(Error::INVALID_CALL);
            }
        } else {
            let pixels = pixels.ok_or(Error::INVALID_CALL)?;
            let rect = lease.rect;
            let mark_dirty = !lease.flags.has(LockFlags::NO_DIRTY_UPDATE);
            if pixels.pitch != lease.pitch {
                return Err(Error::INVALID_CALL);
            }
            if gpu_available && lease.flags.has(LockFlags::DISCARD) {
                let fresh = graphics.create_texture(image.desc)?;
                graphics.upload(&fresh, rect, pixels)?;
                image.gpu = Some(fresh);
            } else if let Some(texture) = &image.gpu {
                graphics.upload(texture, rect, pixels)?;
            } else {
                let desc = image.desc;
                pixels.validate(rect.width(), rect.height(), desc.format)?;
                let cpu = image.cpu_storage()?;
                copy_rows(
                    &pixels,
                    cpu,
                    desc,
                    Rect::new(0, 0, rect.width() as i32, rect.height() as i32),
                    (rect.left as u32, rect.top as u32),
                );
            }
            if mark_dirty {
                image.mark_dirty(rect);
            }
        }
        image.lease = None;
        Ok(())
    }

    pub(super) fn copy_image(
        &self,
        graphics: &mut Graphics,
        owner: Handle,
        copy: CopyImage,
    ) -> Result<()> {
        let gpu_available = self.resource_gpu_available(owner)?;
        let target = self.image(copy.target, owner)?;
        let source = self.image(copy.source, owner)?;
        if !gpu_available {
            target
                .level(copy.target_level)?
                .borrow_mut()
                .detach_after_loss(graphics);
            source
                .level(copy.source_level)?
                .borrow_mut()
                .detach_after_loss(graphics);
        }
        let target = target.level(copy.target_level)?.borrow();
        let source = source.level(copy.source_level)?.borrow();
        if target.gpu.as_ref().is_some_and(|t| t.sample_count() > 1)
            || target.lease.is_some()
            || source.lease.is_some()
            || target.desc.format != source.desc.format
            || target.desc.format.is_depth()
        {
            return Err(Error::INVALID_CALL);
        }
        let source_rect = copy.source_rect.unwrap_or(source.desc.rect());
        let target_rect = copy.target_rect.unwrap_or(target.desc.rect());
        if !source.desc.rect().contains(source_rect) || !target.desc.rect().contains(target_rect) {
            return Err(Error::INVALID_CALL);
        }
        let gpu_target = target.gpu.clone();
        let gpu_source = source.gpu.clone();
        if let (Some(target), Some(source)) = (gpu_target, gpu_source) {
            graphics.record(Command::Blit(exact_copy(
                source,
                target,
                source_rect,
                target_rect,
            )));
            return Ok(());
        }
        if source_rect.width() != target_rect.width()
            || source_rect.height() != target_rect.height()
        {
            return Err(Error::INVALID_CALL);
        }
        let packed_desc = TextureDesc {
            width: source_rect.width(),
            height: source_rect.height(),
            format: source.desc.format,
        };
        let mut packed = PixelData::zeroed(packed_desc)?;
        if let Some(texture) = &source.gpu {
            let pixels = graphics.pixels(texture).ok_or_else(|| Error::Readback {
                texture: texture.clone(),
            })?;
            copy_rows(pixels, &mut packed, source.desc, source_rect, (0, 0));
        } else if let Some(pixels) = &source.cpu {
            copy_rows(pixels, &mut packed, source.desc, source_rect, (0, 0));
        }
        if let Some(texture) = &target.gpu {
            graphics.upload(texture, target_rect, packed)?;
            return Ok(());
        }
        drop(target);
        drop(source);
        let mut target = self
            .image(copy.target, owner)?
            .level(copy.target_level)?
            .borrow_mut();
        let cpu = target.cpu_storage()?;
        copy_rows(
            &packed,
            cpu,
            packed_desc,
            packed_desc.rect(),
            (target_rect.left as u32, target_rect.top as u32),
        );
        Ok(())
    }

    pub(super) fn copy_batch(
        &self,
        graphics: &mut Graphics,
        owner: Handle,
        copies: Vec<CopyImage>,
    ) -> Result<()> {
        self.device(owner)?.state.check()?;
        for copy in &copies {
            let source = self
                .image(copy.source, owner)?
                .level(copy.source_level)?
                .borrow();
            let target = self
                .image(copy.target, owner)?
                .level(copy.target_level)?
                .borrow();
            let original = copy.source_rect.unwrap_or(source.desc.rect());
            let destination = copy.target_rect.unwrap_or(target.desc.rect());
            if target.gpu.as_ref().is_some_and(|t| t.sample_count() > 1)
                || source.locked()
                || target.locked()
                || source.desc.format != target.desc.format
                || source.desc.format.is_depth()
                || !source.desc.rect().contains(original)
                || !target.desc.rect().contains(destination)
                || (source.gpu.is_none() || target.gpu.is_none())
                    && (original.width() != destination.width()
                        || original.height() != destination.height())
            {
                return Err(Error::INVALID_CALL);
            }
            if target.gpu.is_none()
                && let Some(texture) = &source.gpu
            {
                graphics.pixels(texture).ok_or_else(|| Error::Readback {
                    texture: texture.clone(),
                })?;
            }
        }
        for copy in copies {
            self.copy_image(graphics, owner, copy)?;
        }
        Ok(())
    }

    pub(super) fn update_texture(
        &self,
        graphics: &mut Graphics,
        owner: Handle,
        source: Handle,
        target: Handle,
    ) -> Result<()> {
        self.device(owner)?.state.check()?;
        let source_pool = self.resource(source, owner)?.pool;
        let target_pool = self.resource(target, owner)?.pool;
        let source = self.image(source, owner)?;
        let target = self.image(target, owner)?;
        if source_pool != Pool::SystemMem
            || target_pool != Pool::Default
            || source.shape.dimension() != target.shape.dimension()
            || source.surface
            || target.surface
            || source.level_count() < target.level_count()
        {
            return Err(Error::INVALID_CALL);
        }
        let start = source.level_count() - target.level_count();
        let top = source.level_planes(0)?;
        let mut writes = Vec::new();
        for level in 0..target.level_count() {
            let src_level = start + level;
            let src_planes = source.level_planes(src_level)?;
            let dst_planes = target.level_planes(level)?;
            if src_planes.len() != dst_planes.len() {
                return Err(Error::INVALID_CALL);
            }
            for (z, (src, dst)) in src_planes.iter().zip(dst_planes).enumerate() {
                let src = src.borrow();
                let dst = dst.borrow();
                if src.desc != dst.desc
                    || src.desc.format.is_depth()
                    || src.locked()
                    || dst.locked()
                {
                    return Err(Error::INVALID_CALL);
                }
                let texture = dst.gpu.clone().ok_or(Error::INVALID_CALL)?;
                let top_range = match source.shape {
                    Shape::Volume(_) => {
                        let end = if z + 1 == src_planes.len() {
                            top.len()
                        } else {
                            (z + 1) << src_level
                        };
                        (z << src_level)..end
                    }
                    _ => z..z + 1,
                };
                let mut regions = Vec::new();
                for plane in &top[top_range] {
                    let plane = plane.borrow();
                    for original in plane.dirty.iter().flatten() {
                        let scale = 1u32 << src_level;
                        let rect = Rect::new(
                            original.left / scale as i32,
                            original.top / scale as i32,
                            (original.right as u32).div_ceil(scale) as i32,
                            (original.bottom as u32).div_ceil(scale) as i32,
                        );
                        if let Some(rect) = rect.intersect(src.desc.rect())
                            && !regions.contains(&rect)
                        {
                            regions.push(rect);
                        }
                    }
                }
                for rect in regions {
                    let pixels = if rect == src.desc.rect() {
                        if let Some(cpu) = &src.cpu {
                            cpu.as_ref().clone()
                        } else {
                            PixelData::zeroed(src.desc)?
                        }
                    } else {
                        let desc = TextureDesc {
                            width: rect.width(),
                            height: rect.height(),
                            ..src.desc
                        };
                        let mut packed = PixelData::zeroed(desc)?;
                        if let Some(cpu) = &src.cpu {
                            copy_rows(cpu, &mut packed, src.desc, rect, (0, 0));
                        }
                        packed
                    };
                    writes.push((texture.clone(), rect, pixels));
                }
            }
        }
        for (texture, rect, pixels) in writes {
            graphics.upload(&texture, rect, pixels)?;
        }
        for plane in top {
            if let Some(regions) = &mut plane.borrow_mut().dirty {
                regions.clear();
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct CopyImage {
    pub source: Handle,
    pub target: Handle,
    #[serde(default)]
    pub source_level: u32,
    #[serde(default)]
    pub target_level: u32,
    pub source_rect: Option<Rect>,
    pub target_rect: Option<Rect>,
}

pub(super) fn exact_copy(
    source: Texture,
    target: Texture,
    source_rect: Rect,
    target_rect: Rect,
) -> Blit {
    Blit {
        source: Some(source),
        target,
        source_rect,
        target_rect,
        clips: Vec::new(),
        source_palette: None,
        target_palette: None,
        source_key: None,
        target_key: None,
        fill: None,
        rop: 0xcc,
        mirror_x: false,
        mirror_y: false,
    }
}

fn copy_rows(
    source: &PixelData,
    target: &mut PixelData,
    desc: TextureDesc,
    rect: Rect,
    dst: (u32, u32),
) {
    target.copy_rect(source, desc.format, rect, dst);
}

fn zero_bytes(size: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(size)
        .map_err(|_| Error::OUT_OF_VIDEO_MEMORY)?;
    bytes.resize(size, 0);
    Ok(bytes)
}

fn aligned_upload(start: usize, end: usize, write: &[u8], old: Option<&[u8]>) -> Result<Vec<u8>> {
    let first = start & !3;
    let last = end.checked_next_multiple_of(4).ok_or(Error::INVALID_CALL)?;
    let mut upload = zero_bytes(last - first)?;
    if let Some(old) = old {
        let prefix = start - first;
        let padded_end = last.min(old.len());
        upload[..prefix].copy_from_slice(&old[first..start]);
        upload[end - first..padded_end - first].copy_from_slice(&old[end..padded_end]);
    }
    upload[start - first..end - first].copy_from_slice(write);
    Ok(upload)
}
