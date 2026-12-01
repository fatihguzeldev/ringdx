use super::*;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Offscreen,
    Primary,
    BackBuffer,
    Texture,
    Depth,
    Overlay,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SurfaceDesc {
    pub width: u32,
    pub height: u32,
    pub format: PixelFormat,
    pub pitch: Option<u32>,
    pub role: Role,
    pub render_target: bool,
    pub system_memory: bool,
    pub managed: bool,
    pub back_buffers: u32,
    pub mip_levels: u32,
}
impl SurfaceDesc {
    pub fn offscreen(width: u32, height: u32, format: PixelFormat) -> Self {
        Self {
            width,
            height,
            format,
            pitch: None,
            role: Role::Offscreen,
            render_target: false,
            system_memory: false,
            managed: false,
            back_buffers: 0,
            mip_levels: 1,
        }
    }
    pub fn render_target(w: u32, h: u32, f: PixelFormat) -> Self {
        Self {
            render_target: true,
            ..Self::offscreen(w, h, f)
        }
    }
    pub fn primary(w: u32, h: u32, f: PixelFormat) -> Self {
        Self {
            role: Role::Primary,
            ..Self::offscreen(w, h, f)
        }
    }
    pub fn flip_chain(w: u32, h: u32, f: PixelFormat, count: u32) -> Self {
        Self {
            role: Role::Primary,
            back_buffers: count,
            render_target: true,
            ..Self::offscreen(w, h, f)
        }
    }
    pub fn texture(w: u32, h: u32, f: PixelFormat) -> Self {
        Self {
            role: Role::Texture,
            ..Self::offscreen(w, h, f)
        }
    }
    pub fn depth(w: u32, h: u32, f: PixelFormat) -> Self {
        Self {
            role: Role::Depth,
            ..Self::offscreen(w, h, f)
        }
    }
    fn validate(self) -> Result<(), Error> {
        if self.width == 0
            || self.height == 0
            || self.width > i32::MAX as u32
            || self.height > i32::MAX as u32
        {
            return Err(Error::InvalidParams);
        }
        if depth_format(self.format) != (self.role == Role::Depth)
            || (self.render_target && depth_format(self.format))
        {
            return Err(Error::InvalidFormat);
        }
        if self.role == Role::BackBuffer
            || (self.back_buffers > 0 && (self.role != Role::Primary || self.system_memory))
            || self.mip_levels == 0
            || (self.mip_levels > 1 && self.role != Role::Texture)
            || self.mip_levels > 32 - self.width.max(self.height).leading_zeros()
            || (self.managed && (self.role != Role::Texture || self.system_memory))
        {
            return Err(Error::InvalidCaps);
        }
        self.checked_pitch()?;
        Ok(())
    }
    pub(super) fn checked_pitch(self) -> Result<u32, Error> {
        let row = self
            .width
            .checked_mul(self.format.bytes_per_pixel())
            .ok_or(Error::InvalidParams)?;
        match self.pitch {
            Some(pitch) if pitch >= row => Ok(pitch),
            Some(_) => Err(Error::InvalidParams),
            None => row.checked_next_multiple_of(4).ok_or(Error::InvalidParams),
        }
    }
}

#[derive(Clone)]
pub struct Surface {
    pub(super) inner: Rc<Record>,
    pub(super) version: Version,
}
pub(super) struct Record {
    id: u64,
    creator: DirectDraw,
    desc: Cell<SurfaceDesc>,
    creation_mode: super::DisplayMode,
    pub(super) mapped_address: Cell<Option<u64>>,
    storage: RefCell<Rc<Storage>>,
    implicit: bool,
    backs: RefCell<Vec<Surface>>,
    mip: RefCell<Option<Surface>>,
    depth: RefCell<Option<Surface>>,
    original_gdi: Cell<u64>,
    pub(super) clipper: RefCell<Option<Clipper>>,
    pub(super) palette: RefCell<Option<Palette>>,
    src_key: Cell<Option<(u32, u32)>>,
    dst_key: Cell<Option<(u32, u32)>>,
    pin_count: Cell<u32>,
    priority: Cell<u32>,
    lod: Cell<u32>,
    unique: Cell<u32>,
    private: RefCell<HashMap<[u8; 16], PrivateEntry>>,
}
// All duplicated surfaces follow one allocation across loss and restoration.
struct Storage {
    image: RefCell<Option<Image>>,
}
impl Storage {
    fn new(image: Image) -> Rc<Self> {
        Rc::new(Self {
            image: RefCell::new(Some(image)),
        })
    }
}

struct PrivateEntry {
    value: PrivateData,
    stamp: Option<(u32, u64, u64)>,
}
impl Surface {
    fn allocate(dd: &DirectDraw, desc: SurfaceDesc) -> Result<Image, Error> {
        let pitch = desc.checked_pitch()?;
        if desc.system_memory {
            Image::with_pitch(desc.width, desc.height, desc.format, pitch)
        } else {
            Image::with_video_memory(
                desc.width,
                desc.height,
                desc.format,
                pitch,
                &dd.inner.adapter.memory,
                desc.managed,
            )
        }
        .map_err(|_| Error::OutOfVideoMemory)
    }
    fn record(
        dd: &DirectDraw,
        desc: SurfaceDesc,
        storage: Rc<Storage>,
        implicit: bool,
    ) -> Result<Self, Error> {
        let image_id = storage
            .image
            .borrow()
            .as_ref()
            .ok_or(Error::SurfaceLost)?
            .id();
        Ok(Self {
            version: dd.surface_version(),
            inner: Rc::new(Record {
                id: next_id(),
                creator: dd.clone(),
                desc: Cell::new(desc),
                mapped_address: Cell::new(None),
                creation_mode: dd.display_mode(),
                original_gdi: Cell::new(image_id),
                storage: RefCell::new(storage),
                implicit,
                backs: RefCell::default(),
                mip: RefCell::default(),
                depth: RefCell::default(),
                clipper: RefCell::default(),
                palette: RefCell::default(),
                src_key: Cell::default(),
                dst_key: Cell::default(),
                pin_count: Cell::default(),
                priority: Cell::default(),
                lod: Cell::default(),
                unique: Cell::new(1),
                private: RefCell::default(),
            }),
        })
    }
    pub(super) fn create(dd: &DirectDraw, desc: SurfaceDesc) -> Result<Self, Error> {
        Self::create_with_image(dd, desc, None)
    }
    pub(super) fn create_with_image(
        dd: &DirectDraw,
        desc: SurfaceDesc,
        image: Option<Image>,
    ) -> Result<Self, Error> {
        dd.test_cooperative_level()?;
        desc.validate()?;
        if desc.role == Role::Primary
            && dd
                .live_surfaces()
                .iter()
                .any(|s| s.descriptor().role == Role::Primary)
        {
            return Err(Error::AlreadyPrimary);
        }
        if desc.back_buffers > 0
            && !matches!(
                dd.cooperative_level(),
                Some(CooperativeLevel::Exclusive { .. })
            )
        {
            return Err(Error::NoExclusiveMode);
        }
        let allocation_bytes = u64::from(desc.checked_pitch()?) * u64::from(desc.height);
        if allocation_bytes
            .checked_mul(u64::from(desc.back_buffers) + 1)
            .is_none_or(|n| {
                !desc.system_memory && !desc.managed && n > dd.available_video_memory().1
            })
        {
            return Err(Error::OutOfVideoMemory);
        }
        let image = match image {
            Some(mapped) => mapped,
            None => Self::allocate(dd, desc)?,
        };
        let root = Self::record(dd, desc, Storage::new(image), false)?;
        let mut created = vec![Rc::downgrade(&root.inner)];
        for _ in 0..desc.back_buffers {
            let d = SurfaceDesc {
                role: Role::BackBuffer,
                back_buffers: 0,
                ..desc
            };
            let child = Self::record(dd, d, Storage::new(Self::allocate(dd, d)?), true)?;
            created.push(Rc::downgrade(&child.inner));
            root.inner.backs.borrow_mut().push(child);
        }
        let mut parent = root.clone();
        for level in 1..desc.mip_levels {
            let d = SurfaceDesc {
                width: (desc.width >> level).max(1),
                height: (desc.height >> level).max(1),
                pitch: None,
                mip_levels: desc.mip_levels - level,
                ..desc
            };
            let child = Self::record(dd, d, Storage::new(Self::allocate(dd, d)?), true)?;
            created.push(Rc::downgrade(&child.inner));
            *parent.inner.mip.borrow_mut() = Some(child.clone());
            parent = child;
        }
        if desc.role == Role::Primary && !desc.system_memory {
            dd.inner
                .adapter
                .primaries
                .borrow_mut()
                .push(Rc::downgrade(&root.inner));
        }
        dd.inner.surfaces.borrow_mut().extend(created);
        Ok(root)
    }
    pub(super) fn duplicate(dd: &DirectDraw, source: &Self) -> Result<Self, Error> {
        if dd.id() != source.inner.creator.id() {
            return Err(Error::InvalidObject);
        }
        let d = source.descriptor();
        if source.inner.implicit || d.render_target || d.role == Role::Primary || d.mip_levels > 1 {
            return Err(Error::CantDuplicate);
        }
        let surface = Self::record(dd, d, source.inner.storage.borrow().clone(), false)?;
        surface
            .inner
            .mapped_address
            .set(source.inner.mapped_address.get());
        dd.inner
            .surfaces
            .borrow_mut()
            .push(Rc::downgrade(&surface.inner));
        Ok(surface)
    }
    pub fn id(&self) -> u64 {
        self.inner.id
    }
    pub fn version(&self) -> Version {
        self.version
    }
    pub fn same_device(&self, other: &Self) -> bool {
        self.inner.creator.id() == other.inner.creator.id()
    }
    pub fn query_interface(&self, version: Version) -> Self {
        Self {
            version,
            inner: self.inner.clone(),
        }
    }
    pub fn creator(&self) -> DirectDraw {
        self.inner.creator.clone()
    }
    pub fn descriptor(&self) -> SurfaceDesc {
        self.inner.desc.get()
    }
    pub fn backing_image(&self) -> Result<Image, Error> {
        self.inner
            .storage
            .borrow()
            .image
            .borrow()
            .clone()
            .ok_or(Error::SurfaceLost)
    }
    pub(super) fn idle_image(&self) -> Result<Image, Error> {
        let i = self.backing_image()?;
        if i.leased() {
            return Err(Error::SurfaceBusy);
        }
        Ok(i)
    }
    pub fn read_image(&self) -> Result<Image, Error> {
        let i = self.idle_image()?;
        if !i.cpu_is_current() {
            return Err(Error::ReadbackRequired(i.id()));
        }
        Ok(i)
    }
    pub fn render_image(&self) -> Result<Image, Error> {
        let image = self.idle_image()?;
        if !self.descriptor().render_target {
            return Err(Error::InvalidCaps);
        }
        Ok(image)
    }
    pub fn texture_image(&self) -> Result<Image, Error> {
        let image = self.idle_image()?;
        if self.descriptor().role != Role::Texture {
            return Err(Error::InvalidCaps);
        }
        Ok(image)
    }
    pub fn depth_image(&self) -> Result<Option<Image>, Error> {
        self.inner
            .depth
            .borrow()
            .as_ref()
            .map(Self::idle_image)
            .transpose()
    }
    pub fn attach_depth(&self, depth: &Self) -> Result<(), Error> {
        let color = self.render_image()?;
        let z = depth.idle_image()?;
        if !self.same_device(depth)
            || depth.descriptor().role != Role::Depth
            || z.width() != color.width()
            || z.height() != color.height()
        {
            return Err(Error::CannotAttach);
        }
        if self.inner.depth.borrow().is_some() {
            return Err(Error::AlreadyAttached);
        }
        *self.inner.depth.borrow_mut() = Some(depth.clone());
        Ok(())
    }
    pub fn detach_depth(&self) -> Result<Self, Error> {
        self.inner.depth.borrow_mut().take().ok_or(Error::NotFound)
    }
    pub fn back_buffer(&self, index: usize) -> Result<Self, Error> {
        self.inner
            .backs
            .borrow()
            .get(index)
            .map(|s| s.query_interface(self.version))
            .ok_or(Error::NotFound)
    }
    pub fn is_mip_sublevel(&self) -> bool {
        self.inner.implicit && self.descriptor().role == Role::Texture
    }
    pub fn mip_level(&self, level: u32) -> Result<Self, Error> {
        let mut current = self.clone();
        for _ in 0..level {
            let next = current.inner.mip.borrow().clone().ok_or(Error::NotFound)?;
            current = next
        }
        Ok(current.query_interface(self.version))
    }
    pub fn flip(&self, target: Option<&Self>) -> Result<Image, Error> {
        if self.descriptor().role != Role::Primary || self.inner.backs.borrow().is_empty() {
            return Err(Error::NotFlippable);
        }
        self.inner.creator.test_cooperative_level()?;
        if !matches!(
            self.inner.creator.cooperative_level(),
            Some(CooperativeLevel::Exclusive { .. })
        ) {
            return Err(Error::NoExclusiveMode);
        }
        let backs = self.inner.backs.borrow();
        let target = match target {
            None => 1,
            Some(s) => backs
                .iter()
                .position(|b| b.id() == s.id())
                .map(|i| i + 1)
                .ok_or(Error::InvalidParams)?,
        };
        // Validate the whole ring before changing any surface role.
        for member in std::iter::once(self).chain(backs.iter()) {
            member.idle_image()?;
        }
        // Rotate image references without copying pixels or allocating a command list.
        let n = backs.len() + 1;
        let at = |index: usize| if index == 0 { self } else { &backs[index - 1] };
        fn reverse<F: Fn(usize) -> S, S: AsRef<Record>>(get: F, mut first: usize, mut end: usize) {
            while first + 1 < end {
                end -= 1;
                get(first).as_ref().storage.swap(&get(end).as_ref().storage);
                first += 1;
            }
        }
        let get = |i| at(i).inner.clone();
        reverse(get, 0, target);
        reverse(get, target, n);
        reverse(get, 0, n);
        let count = &self.inner.creator.inner.present_count;
        count.set(count.get().wrapping_add(1));
        self.backing_image()
    }
    pub fn gdi_surface(&self) -> Result<Self, Error> {
        let original = self.inner.original_gdi.get();
        for s in std::iter::once(self).chain(self.inner.backs.borrow().iter()) {
            if s.backing_image()?.id() == original {
                return Ok(s.query_interface(self.version));
            }
        }
        Err(Error::NotFound)
    }
    pub fn flip_to_gdi_surface(&self) -> Result<Image, Error> {
        let target = self.gdi_surface()?;
        if target.id() == self.id() {
            self.idle_image()
        } else {
            self.flip(Some(&target))
        }
    }
    pub fn is_lost(&self) -> bool {
        self.inner.storage.borrow().image.borrow().is_none()
    }
    pub fn lose(&self) {
        self.inner.storage.borrow().image.borrow_mut().take();
    }
    pub fn restore(&self) -> Result<(), Error> {
        if self.inner.implicit {
            return Err(Error::ImplicitlyCreated);
        }
        self.restore_group()
    }
    pub(super) fn restore_group(&self) -> Result<(), Error> {
        self.inner.creator.test_cooperative_level()?;
        if self.is_lost() && self.descriptor().role == Role::Primary {
            let expected = self.inner.creation_mode;
            let current = self.inner.creator.display_mode();
            if (expected.width, expected.height, expected.bits)
                != (current.width, current.height, current.bits)
            {
                return Err(Error::WrongMode);
            }
        }
        let mut replacements = Vec::new();
        let mut prepare = |s: &Self| -> Result<(), Error> {
            if s.is_lost() {
                replacements.push((s.clone(), Self::allocate(&s.inner.creator, s.descriptor())?));
            }
            Ok(())
        };
        prepare(self)?;
        for back in self.inner.backs.borrow().iter() {
            prepare(back)?;
        }
        let mut next = self.inner.mip.borrow().clone();
        while let Some(level) = next {
            prepare(&level)?;
            next = level.inner.mip.borrow().clone();
        }
        for (s, image) in replacements {
            s.inner.original_gdi.set(image.id());
            *s.inner.storage.borrow().image.borrow_mut() = Some(image);
        }
        Ok(())
    }
    pub fn set_surface_image(&self, image: Image) -> Result<(), Error> {
        let d = self.descriptor();
        if self.version < Version::V3
            || !d.system_memory
            || !matches!(d.role, Role::Offscreen | Role::Texture)
            || self.inner.implicit
            || d.mip_levels != 1
            || image.format().is_depth()
            || image.width() != d.width
            || image.height() != d.height
        {
            return Err(Error::InvalidParams);
        }
        self.idle_image()?;
        if image.leased() {
            return Err(Error::SurfaceBusy);
        }
        self.inner.mapped_address.set(None);
        self.inner.desc.set(SurfaceDesc {
            format: image.format(),
            pitch: Some(image.pitch()),
            ..d
        });
        *self.inner.storage.borrow_mut() = Storage::new(image);
        Ok(())
    }
    pub fn page_lock(&self) -> Result<(), Error> {
        self.backing_image()?;
        if self.descriptor().system_memory {
            self.inner.pin_count.set(
                self.inner
                    .pin_count
                    .get()
                    .checked_add(1)
                    .ok_or(Error::InvalidParams)?,
            )
        }
        Ok(())
    }
    pub fn page_unlock(&self) -> Result<(), Error> {
        self.backing_image()?;
        if self.descriptor().system_memory {
            self.inner.pin_count.set(
                self.inner
                    .pin_count
                    .get()
                    .checked_sub(1)
                    .ok_or(Error::NotPageLocked)?,
            )
        }
        Ok(())
    }
    pub fn set_palette(&self, palette: Option<Palette>) -> Result<(), Error> {
        if self.descriptor().format != PixelFormat::Index8 {
            return Err(Error::InvalidFormat);
        }
        *self.inner.palette.borrow_mut() = palette;
        Ok(())
    }
    pub fn palette(&self) -> Result<Palette, Error> {
        self.inner.palette.borrow().clone().ok_or(Error::NoPalette)
    }
    pub fn set_clipper(&self, clipper: Option<Clipper>) {
        *self.inner.clipper.borrow_mut() = clipper;
    }
    pub fn clipper(&self) -> Result<Clipper, Error> {
        self.inner.clipper.borrow().clone().ok_or(Error::NoClipper)
    }
    pub fn set_color_key(&self, source: bool, key: Option<(u32, u32)>) -> Result<(), Error> {
        if key.is_some_and(|(lo, hi)| lo > hi) {
            return Err(Error::InvalidParams);
        }
        (if source {
            &self.inner.src_key
        } else {
            &self.inner.dst_key
        })
        .set(key);
        Ok(())
    }
    pub fn color_key(&self, source: bool) -> Result<(u32, u32), Error> {
        (if source {
            self.inner.src_key.get()
        } else {
            self.inner.dst_key.get()
        })
        .ok_or(Error::NoColorKey)
    }
    fn stamp(&self) -> (u32, u64, u64) {
        let storage = self.inner.storage.borrow();
        let (id, rev) = storage
            .image
            .borrow()
            .as_ref()
            .map(|i| (i.id(), i.revision()))
            .unwrap_or_default();
        (self.inner.unique.get(), id, rev)
    }
    pub fn change_uniqueness(&self) {
        self.inner
            .unique
            .set(self.inner.unique.get().wrapping_add(1).max(1))
    }
    pub fn uniqueness_value(&self) -> u32 {
        let (u, id, r) = self.stamp();
        u.wrapping_add(id as u32).wrapping_add(r as u32).max(1)
    }
    pub fn set_private_data(&self, key: [u8; 16], data: PrivateData, volatile: bool) {
        let stamp = volatile.then(|| self.stamp());
        self.inner
            .private
            .borrow_mut()
            .insert(key, PrivateEntry { value: data, stamp });
    }
    pub fn private_data(&self, key: &[u8; 16]) -> Result<PrivateData, Error> {
        let entries = self.inner.private.borrow();
        let e = entries.get(key).ok_or(Error::NotFound)?;
        if e.stamp.is_some_and(|s| s != self.stamp()) {
            return Err(Error::Expired);
        }
        Ok(e.value.clone())
    }
    pub fn free_private_data(&self, key: &[u8; 16]) -> Result<(), Error> {
        self.inner
            .private
            .borrow_mut()
            .remove(key)
            .map(|_| ())
            .ok_or(Error::NotFound)
    }
    pub fn set_priority(&self, priority: u32) -> Result<(), Error> {
        if !self.descriptor().managed {
            return Err(Error::InvalidCaps);
        }
        self.inner.priority.set(priority);
        Ok(())
    }
    pub fn priority(&self) -> Result<u32, Error> {
        if !self.descriptor().managed {
            return Err(Error::InvalidCaps);
        }
        Ok(self.inner.priority.get())
    }
    pub fn set_lod(&self, lod: u32) -> Result<(), Error> {
        let d = self.descriptor();
        if !d.managed {
            return Err(Error::InvalidCaps);
        }
        self.inner.lod.set(lod.min(d.mip_levels - 1));
        Ok(())
    }
    pub fn lod(&self) -> Result<u32, Error> {
        if !self.descriptor().managed {
            return Err(Error::InvalidCaps);
        }
        Ok(self.inner.lod.get())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    Read,
    Write,
    ReadWrite,
}
pub struct Lock {
    surface: Surface,
    image: Image,
    rect: Rect,
    access: Access,
    bytes: Vec<u8>,
    leased: bool,
}
impl Surface {
    pub fn lock(&self, rect: Option<Rect>, access: Access) -> Result<Lock, Error> {
        let image = self.idle_image()?;
        let rect = rect.unwrap_or_else(|| Rect::full(&image));
        if !rect.inside(Rect::full(&image)) {
            return Err(Error::InvalidRect);
        }
        let full_write = access == Access::Write && rect == Rect::full(&image);
        if !image.cpu_is_current() && !full_write {
            return Err(Error::ReadbackRequired(image.id()));
        }
        let bpp = image.format().bytes_per_pixel() as usize;
        let row = (rect.right - rect.left) as usize * bpp;
        let length = if full_write {
            image.height() as usize * image.pitch() as usize
        } else {
            (rect.bottom - rect.top - 1) as usize * image.pitch() as usize + row
        };
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(length)
            .map_err(|_| Error::OutOfVideoMemory)?;
        bytes.resize(length, 0);
        if access != Access::Write {
            let start = rect.top as usize * image.pitch() as usize + rect.left as usize * bpp;
            image
                .try_read(|data| bytes.copy_from_slice(&data[start..start + length]))
                .map_err(|e| image_error(&image, e))?;
        }
        if !image.try_lease() {
            return Err(Error::SurfaceBusy);
        }
        Ok(Lock {
            surface: self.clone(),
            image,
            rect,
            access,
            bytes,
            leased: true,
        })
    }
}
impl Lock {
    pub fn rect(&self) -> Rect {
        self.rect
    }
    pub fn pitch(&self) -> u32 {
        self.image.pitch()
    }
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
    pub fn bytes_mut(&mut self) -> Result<&mut [u8], Error> {
        if self.access == Access::Read {
            return Err(Error::InvalidParams);
        }
        Ok(&mut self.bytes)
    }
    fn release_lease(&mut self) {
        if self.leased {
            self.image.release_lease();
            self.leased = false;
        }
    }
    pub fn unlock(mut self) -> Result<(), Error> {
        if self.surface.backing_image()?.id() != self.image.id() {
            return Err(Error::SurfaceLost);
        }
        // No host callback runs between releasing the exclusive lease and publishing its bytes.
        self.release_lease();
        if self.access == Access::Write && self.rect == Rect::full(&self.image) {
            return self
                .image
                .replace_bytes(&self.bytes)
                .map_err(|e| image_error(&self.image, e));
        }
        if self.access != Access::Read {
            let bpp = self.image.format().bytes_per_pixel() as usize;
            let pitch = self.pitch() as usize;
            let start = self.rect.top as usize * pitch + self.rect.left as usize * bpp;
            let width = (self.rect.right - self.rect.left) as usize * bpp;
            self.image
                .try_write(|data| {
                    for (y, row) in self.bytes.chunks(pitch).enumerate() {
                        let offset = start + y * pitch;
                        data[offset..offset + width].copy_from_slice(&row[..width]);
                    }
                })
                .map_err(|e| image_error(&self.image, e))?;
        }
        Ok(())
    }
}
impl Drop for Lock {
    fn drop(&mut self) {
        self.release_lease();
    }
}
