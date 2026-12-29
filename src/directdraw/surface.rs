use super::*;
#[path = "cube.rs"]
mod cube;
use cube::Cube;
pub use cube::CubeFace;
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
    /// DDSCAPS2 cube face bits. A returned descriptor names only its own face.
    pub cube_faces: Option<u32>,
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
            cube_faces: None,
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
        if matches!(
            self.format,
            PixelFormat::Compressed(_)
                | PixelFormat::Typed(_)
                | PixelFormat::Z32Float
                | PixelFormat::Z32FloatS8
        ) || depth_format(self.format) != (self.role == Role::Depth)
            || (self.render_target && depth_format(self.format))
            || (self.format.is_bump() && (self.role != Role::Texture || self.render_target))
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
        if let Some(faces) = self.cube_faces {
            if faces == 0 {
                return Err(Error::InvalidParams);
            }
            if self.role != Role::Texture
                || self.width != self.height
                || faces & !CubeFace::ALL_CAPS != 0
            {
                return Err(Error::InvalidCaps);
            }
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
    cube: Option<Rc<Cube>>,
    mip_owner: Option<Rc<Record>>,
    pub(super) version: Version,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Attachment {
    Root,
    FlipBuffer(u32),
    Mip,
    CubeFace,
}
pub(super) struct Record {
    id: u64,
    pub(super) creator: DirectDraw,
    pub(super) texture: std::cell::OnceCell<std::sync::Arc<super::texture_stats::Texture>>,
    desc: Cell<SurfaceDesc>,
    creation_mode: super::DisplayMode,
    pub(super) mapped_address: Cell<Option<u64>>,
    storage: RefCell<Rc<Storage>>,
    attachment: Attachment,
    cube: std::cell::OnceCell<Weak<Cube>>,
    mip_root: std::cell::OnceCell<Weak<Record>>,
    backs: RefCell<Vec<Surface>>,
    mip: RefCell<Option<Surface>>,
    next_flip: RefCell<Weak<Record>>,
    pub(super) flip_timeline: std::cell::OnceCell<Rc<super::timeline::FlipTimeline>>,
    depth: RefCell<Option<Surface>>,
    original_gdi: Cell<u64>,
    pub(super) clipper: RefCell<Option<Clipper>>,
    pub(super) palette: RefCell<Option<Palette>>,
    src_key: Cell<Option<(u32, u32)>>,
    dst_key: Cell<Option<(u32, u32)>>,
    pin_count: Cell<u32>,
    management: std::cell::OnceCell<Rc<TextureManagement>>,
    unique: Cell<u32>,
    observed_image: Cell<(u64, u64)>,
    private: RefCell<HashMap<[u8; 16], PrivateEntry>>,
}
impl Record {
    pub(super) fn wrong_mode(&self) -> bool {
        if self.desc.get().role != Role::Primary || self.storage.borrow().image.borrow().is_some() {
            return false;
        }
        let expected = self.creation_mode;
        let current = self.creator.display_mode();
        (expected.width, expected.height, expected.bits)
            != (current.width, current.height, current.bits)
    }
}
// All duplicated surfaces follow one allocation across loss and restoration.
struct Storage {
    blit: RefCell<Option<crate::graphics::BlitCompletion>>,
    image: RefCell<Option<Image>>,
}
struct TextureManagement {
    caps: Cell<u32>,
    priority: Rc<Cell<u32>>,
    lod: Cell<u32>,
    levels: u32,
}
impl Storage {
    fn new(image: Image) -> Rc<Self> {
        Rc::new(Self {
            image: RefCell::new(Some(image)),
            blit: Default::default(),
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
        attachment: Attachment,
    ) -> Result<Self, Error> {
        let image_id = storage
            .image
            .borrow()
            .as_ref()
            .ok_or(Error::SurfaceLost)?
            .id();
        Ok(Self {
            version: dd.surface_version(),
            cube: None,
            mip_owner: None,
            inner: Rc::new(Record {
                id: next_id(),
                creator: dd.clone(),
                texture: Default::default(),
                desc: Cell::new(desc),
                mapped_address: Cell::new(None),
                creation_mode: dd.display_mode(),
                original_gdi: Cell::new(image_id),
                storage: RefCell::new(storage),
                attachment,
                cube: Default::default(),
                mip_root: Default::default(),
                backs: RefCell::default(),
                mip: RefCell::default(),
                next_flip: RefCell::default(),
                flip_timeline: Default::default(),
                depth: RefCell::default(),
                clipper: RefCell::default(),
                palette: RefCell::default(),
                src_key: Cell::default(),
                dst_key: Cell::default(),
                pin_count: Cell::default(),
                management: Default::default(),
                unique: Cell::new(1),
                observed_image: Cell::new((image_id, 0)),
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
        dd.check_ownership()?;
        desc.validate()?;
        if desc.cube_faces.is_some() {
            if dd.version() < Version::V4 || image.is_some() {
                return Err(Error::InvalidCaps);
            }
            return Self::create_cube(dd, desc);
        }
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
        let root = Self::record(dd, desc, Storage::new(image), Attachment::Root)?;
        let mut created = vec![Rc::downgrade(&root.inner)];
        let mut previous = root.clone();
        for index in 0..desc.back_buffers {
            let d = SurfaceDesc {
                role: Role::BackBuffer,
                back_buffers: 0,
                ..desc
            };
            let child = Self::record(
                dd,
                d,
                Storage::new(Self::allocate(dd, d)?),
                Attachment::FlipBuffer(index),
            )?;
            created.push(Rc::downgrade(&child.inner));
            *previous.inner.next_flip.borrow_mut() = Rc::downgrade(&child.inner);
            previous = child.clone();
            root.inner.backs.borrow_mut().push(child);
        }
        if desc.back_buffers != 0 {
            *previous.inner.next_flip.borrow_mut() = Rc::downgrade(&root.inner);
            let timeline = Rc::new(super::timeline::FlipTimeline::new(Rc::downgrade(
                &root.inner,
            )));
            for s in std::iter::once(&root).chain(root.inner.backs.borrow().iter()) {
                let _ = s.inner.flip_timeline.set(timeline.clone());
            }
        }
        Self::create_mips(dd, &root, desc, &mut created)?;
        if desc.role == Role::Primary && !desc.system_memory {
            dd.inner
                .adapter
                .primaries
                .borrow_mut()
                .push(Rc::downgrade(&root.inner));
        }
        Self::publish(dd, desc, created);
        Ok(root)
    }
    fn publish(dd: &DirectDraw, desc: SurfaceDesc, created: Vec<Weak<Record>>) {
        if desc.managed {
            let management = Rc::new(TextureManagement {
                caps: Cell::new(super::descriptor::MANAGE),
                priority: Rc::default(),
                lod: Cell::default(),
                levels: desc.mip_levels,
            });
            for member in created.iter().filter_map(Weak::upgrade) {
                if let Some(image) = member.storage.borrow().image.borrow().as_ref() {
                    image.bind_managed_priority(management.priority.clone());
                }
                let _ = member.management.set(management.clone());
            }
        }
        if desc.role == Role::Texture
            && let Some(stats) = &dd.inner.texture_stats
        {
            let members = || created.iter().filter_map(Weak::upgrade);
            let root = members().next().unwrap();
            let bytes = if desc.managed {
                members()
                    .map(|member| {
                        let d = member.desc.get();
                        u64::from(d.checked_pitch().unwrap()) * u64::from(d.height)
                    })
                    .sum()
            } else {
                0
            };
            let texture = stats.create(root.id, bytes, !desc.system_memory && !desc.managed);
            for member in members() {
                if desc.managed
                    && let Some(image) = member.storage.borrow().image.borrow().as_ref()
                {
                    image.bind_managed_observer(&texture);
                }
                let _ = member.texture.set(texture.clone());
            }
        }
        dd.inner.surfaces.borrow_mut().extend(created);
    }
    fn create_mips(
        dd: &DirectDraw,
        root: &Self,
        desc: SurfaceDesc,
        created: &mut Vec<Weak<Record>>,
    ) -> Result<(), Error> {
        let mut parent = root.clone();
        for level in 1..desc.mip_levels {
            let d = SurfaceDesc {
                width: (desc.width >> level).max(1),
                height: (desc.height >> level).max(1),
                pitch: None,
                mip_levels: desc.mip_levels - level,
                ..desc
            };
            let child = Self::record(dd, d, Storage::new(Self::allocate(dd, d)?), Attachment::Mip)?;
            // Internal parent-to-child handles do not pin their parent. Public
            // mip views retain the whole resource in from_record.
            let _ = child.inner.mip_root.set(Rc::downgrade(&root.inner));
            created.push(Rc::downgrade(&child.inner));
            *parent.inner.mip.borrow_mut() = Some(child.clone());
            parent = child;
        }
        Ok(())
    }
    pub(super) fn duplicate(dd: &DirectDraw, source: &Self) -> Result<Self, Error> {
        if dd.id() != source.inner.creator.id() {
            return Err(Error::InvalidObject);
        }
        let d = source.descriptor();
        if source.inner.attachment != Attachment::Root
            || d.render_target
            || d.role == Role::Primary
            || d.mip_levels > 1
            || d.cube_faces.is_some()
        {
            return Err(Error::CantDuplicate);
        }
        let surface = Self::record(
            dd,
            d,
            source.inner.storage.borrow().clone(),
            Attachment::Root,
        )?;
        if let Some(texture) = source.inner.texture.get() {
            let _ = surface.inner.texture.set(texture.clone());
        }
        if let Some(management) = source.inner.management.get() {
            let _ = surface.inner.management.set(management.clone());
        }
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
    pub(super) fn from_record(inner: Rc<Record>, version: Version) -> Self {
        let cube = inner.cube.get().and_then(Weak::upgrade);
        let mip_owner = inner.mip_root.get().and_then(Weak::upgrade);
        Self {
            version,
            inner,
            cube,
            mip_owner,
        }
    }
    pub fn query_interface(&self, version: Version) -> Self {
        Self::from_record(self.inner.clone(), version)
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
        self.check_flip_access()?;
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
    pub fn attached_depth(&self) -> Option<Self> {
        self.inner.depth.borrow().clone()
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
    pub fn enumerate_attachments(
        &self,
        mut visit: impl FnMut(Surface) -> bool,
    ) -> Result<(), Error> {
        self.backing_image()?;
        let flip = self
            .inner
            .next_flip
            .borrow()
            .upgrade()
            .map(|inner| Self::from_record(inner, self.version));
        let attached = [
            flip,
            self.inner.mip.borrow().clone(),
            self.inner.depth.borrow().clone(),
        ];
        if let Some(group) = &self.cube
            && group.faces[0].id() == self.id()
        {
            for face in group.faces[1..].iter().rev() {
                if !visit(face.query_interface(self.version)) {
                    return Ok(());
                }
            }
        }
        for surface in attached.into_iter().flatten() {
            if !visit(surface.query_interface(self.version)) {
                break;
            }
        }
        Ok(())
    }
    pub fn back_buffer(&self, index: usize) -> Result<Self, Error> {
        self.inner
            .backs
            .borrow()
            .get(index)
            .map(|s| s.query_interface(self.version))
            .ok_or(Error::NotFound)
    }
    pub(super) fn is_first_back_buffer(&self) -> bool {
        self.inner.attachment == Attachment::FlipBuffer(0)
    }
    pub(crate) fn texture_root(&self) -> Self {
        match &self.mip_owner {
            Some(owner) => Self::from_record(owner.clone(), self.version),
            None => self.clone(),
        }
    }
    pub fn is_mip_sublevel(&self) -> bool {
        self.inner.attachment == Attachment::Mip
    }
    pub fn mip_level(&self, level: u32) -> Result<Self, Error> {
        let mut current = self.clone();
        for _ in 0..level {
            let next = current.inner.mip.borrow().clone().ok_or(Error::NotFound)?;
            current = next
        }
        Ok(current.query_interface(self.version))
    }
    pub(super) fn flip_index(&self, target: Option<&Self>) -> Result<usize, Error> {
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
        Ok(target)
    }
    pub fn flip(&self, target: Option<&Self>) -> Result<Image, Error> {
        let index = self.flip_index(target)?;
        self.check_flip_access()?;
        self.rotate_flip(index)
    }
    pub(super) fn rotate_flip(&self, target: usize) -> Result<Image, Error> {
        let backs = self.inner.backs.borrow();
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
        // A full rotation between two queries must still invalidate volatile data.
        for member in std::iter::once(self).chain(backs.iter()) {
            member.change_uniqueness();
        }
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
    pub(super) fn set_blt_completion(&self, fence: Option<crate::graphics::BlitCompletion>) {
        *self.inner.storage.borrow().blit.borrow_mut() = fence;
    }
    pub(super) fn blt_busy(&self) -> bool {
        self.inner
            .storage
            .borrow()
            .blit
            .borrow()
            .as_ref()
            .is_some_and(|f| !f.is_complete())
    }
    pub fn lose(&self) {
        if let Some(t) = self.inner.flip_timeline.get() {
            t.invalidate();
        }
        self.set_blt_completion(None);
        self.inner.storage.borrow().image.borrow_mut().take();
    }
    pub fn restore(&self) -> Result<(), Error> {
        if self.inner.attachment != Attachment::Root {
            return Err(Error::ImplicitlyCreated);
        }
        self.restore_group()
    }
    pub(super) fn restore_group(&self) -> Result<(), Error> {
        self.inner.creator.check_ownership()?;
        if self.inner.wrong_mode() {
            return Err(Error::WrongMode);
        }
        let mut replacements = Vec::new();
        let mut prepare = |s: &Self| -> Result<(), Error> {
            if s.is_lost() {
                replacements.push((s.clone(), Self::allocate(&s.inner.creator, s.descriptor())?));
            }
            Ok(())
        };
        for back in self.inner.backs.borrow().iter() {
            prepare(back)?;
        }
        let faces = self
            .cube
            .as_ref()
            .filter(|cube| cube.faces[0].id() == self.id())
            .map_or_else(|| std::slice::from_ref(self), |cube| cube.faces.as_slice());
        for face in faces {
            prepare(face)?;
            let mut next = face.inner.mip.borrow().clone();
            while let Some(level) = next {
                prepare(&level)?;
                next = level.inner.mip.borrow().clone();
            }
        }
        for (s, image) in replacements {
            if let Some(management) = s.inner.management.get() {
                image.bind_managed_priority(management.priority.clone());
                if let Some(texture) = s.inner.texture.get() {
                    image.bind_managed_observer(texture);
                }
            }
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
            || self.inner.attachment != Attachment::Root
            || d.mip_levels != 1
            || d.cube_faces.is_some()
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
        self.page_lock_native(0)
    }
    pub fn page_lock_native(&self, flags: u32) -> Result<(), Error> {
        if flags != 0 {
            return Err(Error::InvalidParams);
        }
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
        self.page_unlock_native(0)
    }
    pub fn page_unlock_native(&self, flags: u32) -> Result<(), Error> {
        if flags != 0 {
            return Err(Error::InvalidParams);
        }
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
        if self.version() == Version::V7 && self.is_mip_sublevel() {
            return Err(Error::NotOnMipSublevel);
        }
        self.backing_image()?;
        if self.descriptor().role != Role::Texture
            && palette.as_ref().is_some_and(Palette::has_alpha)
        {
            return Err(Error::InvalidSurfaceType);
        }
        if self.descriptor().format != PixelFormat::Index8 {
            return Err(Error::InvalidFormat);
        }
        *self.inner.palette.borrow_mut() = palette;
        Ok(())
    }
    pub fn palette(&self) -> Result<Palette, Error> {
        self.backing_image()?;
        self.inner.palette.borrow().clone().ok_or(Error::NoPalette)
    }
    pub fn set_clipper(&self, clipper: Option<Clipper>) {
        *self.inner.clipper.borrow_mut() = clipper;
    }
    pub fn clipper(&self) -> Result<Clipper, Error> {
        self.inner.clipper.borrow().clone().ok_or(Error::NoClipper)
    }
    pub fn set_color_key(&self, source: bool, key: Option<(u32, u32)>) -> Result<(), Error> {
        if self.version() == Version::V7 && self.is_mip_sublevel() {
            return Err(Error::NotOnMipSublevel);
        }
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
        // Image IDs and revisions can move in opposite directions on a flip.
        // Compare the pair instead of summing them into a potentially unchanged token.
        if self.inner.observed_image.replace((id, rev)) != (id, rev) {
            self.change_uniqueness();
        }
        (self.inner.unique.get(), id, rev)
    }
    pub fn change_uniqueness(&self) {
        self.inner
            .unique
            .set(self.inner.unique.get().wrapping_add(1).max(1))
    }
    pub fn uniqueness_value(&self) -> u32 {
        self.stamp().0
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
    pub(super) fn set_managed_caps(&self, caps: u32) {
        if let Some(m) = self.inner.management.get() {
            m.caps.set(caps);
        }
    }
    pub(super) fn managed_caps(&self) -> u32 {
        self.inner.management.get().map_or(0, |m| m.caps.get())
    }
    fn priority_state(&self) -> Result<&TextureManagement, Error> {
        if self.version != Version::V7 {
            return Err(Error::Unsupported);
        }
        if self.inner.attachment != Attachment::Root {
            return Err(Error::InvalidParams);
        }
        self.inner
            .management
            .get()
            .map(Rc::as_ref)
            .ok_or(Error::InvalidParams)
    }
    pub fn set_priority(&self, priority: u32) -> Result<(), Error> {
        self.priority_state()?.priority.set(priority);
        if let Some(texture) = self.inner.texture.get() {
            texture.priority.store(priority, Ordering::Relaxed);
            self.record_texture_call(|a| a.priorities = a.priorities.wrapping_add(1));
        }
        Ok(())
    }
    pub fn priority(&self) -> Result<u32, Error> {
        if self.version == Version::V7 && self.descriptor().role == Role::Offscreen {
            return Err(Error::InvalidObject);
        }
        Ok(self.priority_state()?.priority.get())
    }
    fn lod_state(&self) -> Result<&TextureManagement, Error> {
        if self.version != Version::V7 {
            return Err(Error::Unsupported);
        }
        self.inner
            .management
            .get()
            .map(Rc::as_ref)
            .filter(|m| m.caps.get() & super::descriptor::MANAGE != 0)
            .ok_or(Error::InvalidObject)
    }
    pub fn set_lod(&self, lod: u32) -> Result<(), Error> {
        let m = self.lod_state()?;
        m.lod.set(lod.min(m.levels - 1));
        self.record_texture_call(|a| a.lods = a.lods.wrapping_add(1));
        Ok(())
    }
    pub fn lod(&self) -> Result<u32, Error> {
        Ok(self.lod_state()?.lod.get())
    }
}
