use super::SwapChain;
use super::{Error, Result, new_id};
use crate::graphics::{Image, ImageMapping, PixelFormat, Rect};
use std::{
    cell::{Cell, RefCell},
    ops::Range,
    rc::{Rc, Weak},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Pool {
    Default,
    Managed,
    SystemMemory,
    Scratch,
}
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Usage(pub u32);
impl Usage {
    pub const RENDER_TARGET: u32 = 1;
    pub const DEPTH_STENCIL: u32 = 2;
    pub const WRITE_ONLY: u32 = 8;
    pub const SOFTWARE_PROCESSING: u32 = 0x10;
    pub const DYNAMIC: u32 = 0x200;
    pub const TEXT_API: u32 = 0x1000_0000;
    pub fn contains(self, bit: u32) -> bool {
        self.0 & bit != 0
    }
}
#[derive(Clone, Copy, Default, Debug, Eq, PartialEq)]
pub struct LockFlags(pub u32);
impl LockFlags {
    pub const READ_ONLY: u32 = 0x10;
    pub const NO_OVERWRITE: u32 = 0x1000;
    pub const DISCARD: u32 = 0x2000;
    pub const DO_NOT_WAIT: u32 = 0x4000;
    pub const NO_DIRTY_UPDATE: u32 = 0x8000;
    fn check(self, usage: Usage, buffer: bool) -> Result<()> {
        if self.0
            & !(Self::READ_ONLY
                | Self::DISCARD
                | Self::NO_OVERWRITE
                | Self::DO_NOT_WAIT
                | Self::NO_DIRTY_UPDATE)
            != 0
            || self.0 & Self::READ_ONLY != 0
                && (usage.contains(Usage::WRITE_ONLY)
                    || self.0 & (Self::DISCARD | Self::NO_OVERWRITE) != 0)
            || self.0 & (Self::DISCARD | Self::NO_OVERWRITE) != 0 && !usage.contains(Usage::DYNAMIC)
            || self.0 & Self::NO_OVERWRITE != 0 && (!buffer || self.0 & Self::DISCARD != 0)
        {
            return Err(Error::INVALID_CALL);
        }
        Ok(())
    }
}

// Reset counts guest-visible references independently of the device's own bindings.
pub(super) struct Life {
    pub(super) interop: std::cell::OnceCell<super::on12::View>,
    pub(super) private: std::cell::OnceCell<Rc<super::private_data::Store>>,
    pub owner: u64,
    pub generation: u64,
    pub pool: Pool,
    managed_images: RefCell<Vec<crate::graphics::WeakImage>>,
    texture_lod: Cell<u32>,
    managed_buffer: RefCell<Weak<BufferData>>,
    pub(super) shared: std::cell::OnceCell<Rc<super::sharing::SharedBacking>>,
    pub(super) priority: Cell<u32>,
    pub(super) can_lock: Cell<bool>,
    pub external: Cell<usize>,
    pub leases: Cell<usize>,
    pub id: u64,
}
#[derive(Debug)]
pub(super) struct Handle {
    pub(super) life: Rc<Life>,
    external: bool,
}
impl std::fmt::Debug for Life {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Resource").field(&self.id).finish()
    }
}
impl Handle {
    pub fn new(owner: u64, generation: u64, pool: Pool) -> Result<Self> {
        Ok(Self {
            life: Rc::new(Life {
                interop: Default::default(),
                private: Default::default(),
                owner,
                generation,
                pool,
                shared: Default::default(),
                priority: Cell::new(0),
                can_lock: Cell::new(true),
                managed_images: Default::default(),
                texture_lod: Cell::new(0),
                managed_buffer: Default::default(),
                external: Cell::new(0),
                leases: Cell::new(0),
                id: new_id()?,
            }),
            external: false,
        })
    }
    pub fn weak(&self) -> Weak<Life> {
        Rc::downgrade(&self.life)
    }
    pub(super) fn reference(&self, external: bool) -> Self {
        if external {
            self.life.external.set(self.life.external.get() + 1);
        }
        Self {
            life: self.life.clone(),
            external,
        }
    }
}
impl Clone for Handle {
    fn clone(&self) -> Self {
        self.reference(self.external)
    }
}
impl Drop for Handle {
    fn drop(&mut self) {
        if self.external {
            self.life.external.set(self.life.external.get() - 1)
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BufferKind {
    Vertex,
    Index16,
    Index32,
}
#[derive(Debug)]
pub(super) struct BufferData {
    fvf: Cell<u32>,
    bytes: RefCell<Rc<[u8]>>,
    locked: Cell<bool>,
    usage: Usage,
    kind: BufferKind,
}
#[derive(Clone, Debug)]
pub struct Buffer {
    pub(super) handle: Handle,
    pub(super) data: Rc<BufferData>,
}
impl Buffer {
    pub(super) fn new(handle: Handle, kind: BufferKind, len: usize, usage: Usage) -> Result<Self> {
        if len == 0
            || kind == BufferKind::Index16 && !len.is_multiple_of(2)
            || kind == BufferKind::Index32 && !len.is_multiple_of(4)
        {
            return Err(Error::INVALID_CALL);
        }
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(len)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        bytes.resize(len, 0);
        let data = Rc::new(BufferData {
            fvf: Cell::new(0),
            bytes: RefCell::new(bytes.into()),
            locked: Cell::new(false),
            usage,
            kind,
        });
        if handle.life.pool == Pool::Managed {
            handle.life.managed_buffer.replace(Rc::downgrade(&data));
        }
        Ok(Self {
            handle: handle.reference(true),
            data,
        })
    }
    fn reference(&self, external: bool) -> Self {
        Self {
            handle: self.handle.reference(external),
            data: self.data.clone(),
        }
    }
    pub(super) fn retained(&self) -> Self {
        self.reference(false)
    }
    pub(super) fn exposed(&self) -> Self {
        self.reference(true)
    }
    pub(super) fn life(&self) -> &Life {
        &self.handle.life
    }
    pub fn id(&self) -> u64 {
        self.handle.life.id
    }
    pub fn usage(&self) -> Usage {
        self.data.usage
    }
    pub fn fvf(&self) -> u32 {
        self.data.fvf.get()
    }
    pub(super) fn declare_fvf(&self, fvf: u32) {
        self.data.fvf.set(fvf)
    }
    pub fn owner_id(&self) -> u64 {
        self.handle.life.owner
    }
    pub fn is_locked(&self) -> bool {
        self.data.locked.get()
    }
    pub fn kind(&self) -> BufferKind {
        self.data.kind
    }
    pub fn pool(&self) -> Pool {
        self.handle.life.pool
    }
    pub fn len(&self) -> usize {
        self.data.bytes.borrow().len()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub(super) fn matches(&self, version: &Rc<[u8]>) -> bool {
        !self.data.locked.get()
            && self.refresh_interop().is_ok()
            && Rc::ptr_eq(&self.data.bytes.borrow(), version)
    }
    pub(super) fn replace_snapshot(&self, bytes: Rc<[u8]>) {
        self.data.bytes.replace(bytes);
    }
    pub(super) fn geometry(&self) -> Result<crate::graphics::modern::BufferData> {
        use crate::graphics::modern::BufferData as Data;
        if self.is_locked() {
            return Err(Error::INVALID_CALL);
        }
        self.life().check_interop()?;
        if let Some(memory) = self.life().interop_memory() {
            return Ok(match memory.cpu_contents() {
                Some(bytes) => Data::Host(bytes),
                None => Data::Device(memory.clone()),
            });
        }
        Ok(Data::Host(self.data.bytes.borrow().clone()))
    }
    pub fn snapshot(&self) -> Result<Rc<[u8]>> {
        self.refresh_interop()?;
        if self.data.locked.get() {
            return Err(Error::INVALID_CALL);
        }
        Ok(self.data.bytes.borrow().clone())
    }
    pub fn lock(&self, offset: usize, size: usize, flags: LockFlags) -> Result<BufferLock> {
        if !self.life().can_lock.get() {
            return Err(Error::INVALID_CALL);
        }
        self.lock_storage(offset, size, flags)
    }
    pub(super) fn lock_storage(
        &self,
        offset: usize,
        size: usize,
        flags: LockFlags,
    ) -> Result<BufferLock> {
        self.refresh_interop()?;
        flags.check(self.data.usage, true)?;
        let old = self.data.bytes.borrow();
        let end = if size == 0 {
            old.len()
        } else {
            offset.checked_add(size).ok_or(Error::INVALID_CALL)?
        };
        let slice = old
            .get(offset..end)
            .filter(|s| !s.is_empty())
            .ok_or(Error::INVALID_CALL)?;
        if self.data.locked.get() {
            return Err(Error::INVALID_CALL);
        }
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(slice.len())
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        if flags.0 & LockFlags::DISCARD != 0 {
            bytes.resize(slice.len(), 0)
        } else {
            bytes.extend_from_slice(slice)
        }
        self.data.locked.set(true);
        self.handle.life.leases.set(1);
        Ok(BufferLock {
            buffer: self.retained(),
            range: offset..end,
            flags,
            bytes,
        })
    }
}
pub struct BufferLock {
    buffer: Buffer,
    range: Range<usize>,
    flags: LockFlags,
    bytes: Vec<u8>,
}
impl BufferLock {
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
    pub fn bytes_mut(&mut self) -> Result<&mut [u8]> {
        if self.flags.0 & LockFlags::READ_ONLY != 0 {
            return Err(Error::INVALID_CALL);
        }
        Ok(&mut self.bytes)
    }
    pub fn unlock(mut self) -> Result<()> {
        if self.flags.0 & LockFlags::READ_ONLY != 0 {
            return Ok(());
        }
        self.commit_bytes()?;
        if let Some(memory) = self.buffer.life().interop_memory() {
            memory.replace_cpu_contents(self.buffer.data.bytes.borrow().clone());
        }
        Ok(())
    }
    fn commit_bytes(&mut self) -> Result<()> {
        let mut data = self.buffer.data.bytes.borrow_mut();
        let discard = self.flags.0 & LockFlags::DISCARD != 0;
        if !discard && let Some(current) = Rc::get_mut(&mut data) {
            current[self.range.clone()].copy_from_slice(&self.bytes);
            return Ok(());
        }
        if self.bytes.len() == data.len() {
            *data = std::mem::take(&mut self.bytes).into();
            return Ok(());
        }
        let mut next = Vec::new();
        next.try_reserve_exact(data.len())
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        if discard {
            next.resize(data.len(), 0)
        } else {
            next.extend_from_slice(&data)
        }
        next[self.range.clone()].copy_from_slice(&self.bytes);
        *data = next.into();
        Ok(())
    }
}
impl Drop for BufferLock {
    fn drop(&mut self) {
        self.buffer.data.locked.set(false);
        self.buffer.handle.life.leases.set(0)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SurfaceKind {
    Plain,
    RenderTarget,
    Depth,
    Texture,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TextureKind {
    Texture2D,
    Cube,
    Volume,
}
#[derive(Clone)]
pub(super) enum SurfaceParent {
    Texture(Texture),
    Additional(SwapChain),
}
impl std::fmt::Debug for SurfaceParent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Texture(t) => f.debug_tuple("Texture").field(&t.life().id).finish(),
            Self::Additional(c) => f.debug_tuple("SwapChain").field(&c.id()).finish(),
        }
    }
}
#[derive(Clone, Debug)]
pub struct Surface {
    pub(super) discardable: bool,
    pub(super) dirty: super::dirty::DirtyRegion,
    pub(super) parent: Option<Rc<SurfaceParent>>,
    pub(super) handle: Handle,
    pub(super) image: Image,
    pub(super) kind: SurfaceKind,
    pub(super) usage: Usage,
    pub(super) lockable: bool,
}
impl Surface {
    pub(super) fn new(
        handle: Handle,
        [width, height]: [u32; 2],
        format: PixelFormat,
        kind: SurfaceKind,
        usage: Usage,
        lockable: bool,
        samples: u32,
    ) -> Result<Self> {
        let image = match (handle.life.pool, samples) {
            (Pool::Default, 1) => Image::gpu_surface(width, height, format)?,
            (Pool::Default, samples) => {
                Image::gpu_surface_with_samples(width, height, format, samples)?
            }
            (_, 1) => Image::new(width, height, format)?,
            _ => return Err(Error::INVALID_CALL),
        };
        if handle.life.pool == Pool::Managed {
            let mut list = handle.life.managed_images.borrow_mut();
            list.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
            list.push(image.downgrade());
        }
        Ok(Self {
            dirty: Default::default(),
            discardable: false,
            parent: None,
            handle,
            image,
            kind,
            usage,
            lockable,
        })
    }
    pub fn image(&self) -> &Image {
        &self.image
    }
    pub(super) fn multisample_type(&self) -> u32 {
        match self.image.sample_count() {
            1 => 0,
            samples => samples,
        }
    }
    pub fn kind(&self) -> SurfaceKind {
        self.kind
    }
    pub fn pool(&self) -> Pool {
        self.handle.life.pool
    }
    pub fn id(&self) -> u64 {
        self.image.id()
    }
    pub(super) fn life(&self) -> &Life {
        &self.handle.life
    }
    pub(super) fn reference(&self, external: bool) -> Self {
        Self {
            parent: self.parent.clone(),
            discardable: self.discardable,
            handle: self.handle.reference(external),
            image: self.image.clone(),
            dirty: self.dirty.clone(),
            kind: self.kind,
            usage: self.usage,
            lockable: self.lockable,
        }
    }
    pub fn lock(&self, rect: Option<Rect>, flags: LockFlags) -> Result<SurfaceLock> {
        self.life().check_interop()?;
        flags.check(self.usage, false)?;
        if !self.lockable || !self.life().can_lock.get() {
            return Err(Error::INVALID_CALL);
        }
        let rect = rect.unwrap_or(Rect {
            left: 0,
            top: 0,
            right: self.image.width(),
            bottom: self.image.height(),
        });
        let map = self
            .image
            .lock_region(rect, flags.0 & LockFlags::DISCARD != 0)?;
        self.handle
            .life
            .leases
            .set(self.handle.life.leases.get() + 1);
        Ok(SurfaceLock {
            surface: self.reference(false),
            mapping: Some(map),
            dirty_rect: (flags.0 & LockFlags::NO_DIRTY_UPDATE == 0).then_some(rect),
            readonly: flags.0 & LockFlags::READ_ONLY != 0,
        })
    }
}
pub struct SurfaceLock {
    dirty_rect: Option<Rect>,
    surface: Surface,
    mapping: Option<ImageMapping>,
    readonly: bool,
}
impl SurfaceLock {
    pub fn pitch(&self) -> u32 {
        self.surface.image.pitch()
    }
    pub fn bytes(&self) -> &[u8] {
        self.mapping.as_ref().unwrap().bytes()
    }
    pub fn bytes_mut(&mut self) -> Result<&mut [u8]> {
        if self.readonly {
            return Err(Error::INVALID_CALL);
        }
        Ok(self.mapping.as_mut().unwrap().bytes_mut())
    }
    pub fn unlock(mut self) -> Result<()> {
        if !self.readonly {
            self.mapping.take().unwrap().commit()?;
            if let Some(r) = self.dirty_rect {
                self.surface.dirty.add(r);
            }
        }
        Ok(())
    }
}
impl Drop for SurfaceLock {
    fn drop(&mut self) {
        let n = &self.surface.handle.life.leases;
        n.set(n.get() - 1)
    }
}

#[derive(Clone, Debug)]
pub struct Texture {
    pub(super) handle: Handle,
    pub(super) levels: Rc<[Vec<Surface>]>,
    pub kind: TextureKind,
    pub usage: Usage,
}
impl Texture {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        handle: Handle,
        kind: TextureKind,
        width: u32,
        height: u32,
        depth: u32,
        requested: u32,
        format: PixelFormat,
        usage: Usage,
    ) -> Result<Self> {
        if width == 0
            || height == 0
            || depth == 0
            || kind == TextureKind::Cube && width != height
            || kind != TextureKind::Volume && depth != 1
        {
            return Err(Error::INVALID_CALL);
        }
        let max = width.max(height).max(depth).ilog2() + 1;
        let count = if requested == 0 { max } else { requested };
        if count > max {
            return Err(Error::INVALID_CALL);
        }
        let lockable = handle.life.pool != Pool::Default || usage.contains(Usage::DYNAMIC);
        let mut levels = Vec::new();
        for level in 0..count {
            let mut images = Vec::new();
            let slices = match kind {
                TextureKind::Cube => 6,
                TextureKind::Volume => (depth >> level).max(1),
                TextureKind::Texture2D => 1,
            };
            images
                .try_reserve_exact(slices as usize)
                .map_err(|_| Error::OUT_OF_MEMORY)?;
            for _ in 0..slices {
                let mut s = Surface::new(
                    handle.reference(false),
                    [(width >> level).max(1), (height >> level).max(1)],
                    format,
                    SurfaceKind::Texture,
                    usage,
                    lockable,
                    1,
                )?;
                if level == 0 && matches!(handle.life.pool, Pool::SystemMemory | Pool::Managed) {
                    s.dirty = super::dirty::DirtyRegion::full(width, height);
                }
                images.push(s);
            }
            levels.push(images);
        }
        Ok(Self {
            handle: handle.reference(true),
            levels: levels.into(),
            kind,
            usage,
        })
    }
    pub fn lod(&self) -> u32 {
        self.handle.life.texture_lod.get()
    }
    /// Return the previous clamped level. Only the managed pool has texture-manager state.
    pub fn set_lod(&self, level: u32) -> u32 {
        if self.pool() != Pool::Managed {
            return 0;
        }
        self.handle
            .life
            .texture_lod
            .replace(level.min(self.level_count() as u32 - 1))
    }
    pub(super) fn sampled_levels(&self, mipmapped: bool, maximum_mip: u32) -> &[Vec<Surface>] {
        if !mipmapped {
            return std::slice::from_ref(&self.levels[self.lod() as usize]);
        }
        let first = self
            .lod()
            .max(maximum_mip)
            .min(self.level_count() as u32 - 1);
        &self.levels[first as usize..]
    }
    pub fn level_count(&self) -> usize {
        self.levels.len()
    }
    pub fn surface(&self, level: usize, slice: usize) -> Result<Surface> {
        let mut surface = self
            .levels
            .get(level)
            .and_then(|s| s.get(slice))
            .ok_or(Error::INVALID_CALL)?
            .reference(true);
        surface.parent = Some(Rc::new(SurfaceParent::Texture(self.reference(false))));
        Ok(surface)
    }
    pub fn pool(&self) -> Pool {
        self.handle.life.pool
    }
    pub(super) fn life(&self) -> &Life {
        &self.handle.life
    }
    pub(super) fn reference(&self, external: bool) -> Self {
        Self {
            handle: self.handle.reference(external),
            levels: self.levels.clone(),
            kind: self.kind,
            usage: self.usage,
        }
    }
}

impl super::Device {
    pub fn evict_managed_resources(
        &self,
        renderer: &mut impl crate::graphics::Renderer,
    ) -> Result<()> {
        self.live()?;
        if self.version == super::Version::D3d9Ex {
            return Err(Error::INVALID_CALL);
        }
        for life in self
            .resources
            .iter()
            .filter_map(Weak::upgrade)
            .filter(|l| l.pool == Pool::Managed)
        {
            if let Some(buffer) = life.managed_buffer.borrow().upgrade() {
                let bytes = buffer.bytes.borrow();
                if !buffer.locked.get() && renderer.buffer_resident(&bytes) {
                    renderer.evict_buffer(&bytes)?
                }
            }
            for img in life
                .managed_images
                .borrow()
                .iter()
                .filter_map(crate::graphics::WeakImage::upgrade)
            {
                if !img.leased() && img.cpu_is_current() && renderer.image_resident(&img) {
                    renderer.evict(&img)?
                }
            }
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn discard_renames_the_buffer_while_a_submitted_draw_keeps_its_bytes() {
        let h = Handle::new(1, 1, Pool::Default).unwrap();
        let b = Buffer::new(h, BufferKind::Vertex, 8, Usage(Usage::DYNAMIC)).unwrap();
        let mut lock = b.lock(0, 0, LockFlags(0)).unwrap();
        lock.bytes_mut().unwrap().fill(9);
        assert!(b.snapshot().is_err());
        lock.unlock().unwrap();
        let before = b.snapshot().unwrap();
        let mut lock = b.lock(4, 4, LockFlags(LockFlags::DISCARD)).unwrap();
        lock.bytes_mut().unwrap().fill(3);
        lock.unlock().unwrap();
        assert_eq!(&*before, &[9; 8]);
        assert_eq!(&*b.snapshot().unwrap(), &[0, 0, 0, 0, 3, 3, 3, 3]);
        assert!(b.lock(5, usize::MAX, LockFlags::default()).is_err());
    }
}
