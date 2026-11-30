mod mode;
mod operations;
mod request;
mod types;

pub use crate::graphics::Rect;
pub use mode::{BlankEvent, ModeProgress, ModeVerdict, Scanline};
pub use request::{DirectDrawRequest, DirectDrawResponse};
pub use types::*;

use crate::graphics::{Arena, Graphics, GraphicsError, Palette, PixelFormat, Texture, TextureDesc};
use mode::{ModeTest, blank_deadline, default_modes, normalize_modes, scanline};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};

pub use operations::{LockData, OverlayOrder, UnlockSelector, WorkStatus};
pub use types::Handle as SurfaceHandle;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SurfaceDesc {
    pub width: u32,
    pub height: u32,
    pub format: PixelFormat,
    #[serde(default)]
    pub caps: u32,
    #[serde(default)]
    pub caps2: u32,
    #[serde(default)]
    pub pitch: Option<u32>,
    #[serde(default)]
    pub back_buffers: u32,
    #[serde(default = "one")]
    pub mip_levels: u32,
}

const fn one() -> u32 {
    1
}

impl SurfaceDesc {
    pub const fn simple(width: u32, height: u32, format: PixelFormat, caps: u32) -> Self {
        Self {
            width,
            height,
            format,
            caps,
            caps2: 0,
            pitch: None,
            back_buffers: 0,
            mip_levels: 1,
        }
    }

    fn texture(self) -> TextureDesc {
        TextureDesc {
            width: self.width,
            height: self.height,
            format: self.format,
        }
    }

    fn checked_pitch(self) -> Result<u32> {
        if self.format == PixelFormat::A1 || self.format.is_lockable_plane() {
            return Err(Error::InvalidParams);
        }
        let row = self
            .width
            .checked_mul(self.format.bytes_per_pixel())
            .ok_or(Error::InvalidParams)?;
        let padded = row.checked_add(3).ok_or(Error::InvalidParams)? & !3;
        let pitch = self.pitch.unwrap_or(padded);
        if pitch < row || pitch.checked_mul(self.height).is_none() {
            return Err(Error::InvalidParams);
        }
        Ok(pitch)
    }

    fn needs_video_memory(self) -> bool {
        self.caps & caps::SYSTEM_MEMORY == 0
    }
}

#[derive(Clone, Debug)]
pub struct SurfaceForDraw {
    pub texture: Texture,
    pub depth: Option<Texture>,
    pub palette: Option<Palette>,
    pub render_target_eligible: bool,
    pub texture_eligible: bool,
    pub owner: Handle,
}

#[derive(Debug)]
pub enum CallError {
    DirectDraw(Error),
    NeedsReadback(Texture),
}

impl From<Error> for CallError {
    fn from(error: Error) -> Self {
        Self::DirectDraw(error)
    }
}

impl From<GraphicsError> for Error {
    fn from(error: GraphicsError) -> Self {
        match error {
            GraphicsError::InvalidDescriptor
            | GraphicsError::InvalidPitch
            | GraphicsError::InvalidData => Self::InvalidParams,
            GraphicsError::InvalidRectangle => Self::InvalidRect,
            GraphicsError::ForeignTexture => Self::InvalidObject,
            GraphicsError::OutOfMemory => Self::OutOfVideoMemory,
        }
    }
}

const ADAPTER_GUID: [u8; 16] = [
    0x9a, 0x34, 0xa1, 0xba, 0x0e, 0x62, 0x41, 0x6d, 0x9c, 0x38, 0xd4, 0xa7, 0x00, 0x55, 0x8a, 0xbd,
];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceIdentifier {
    pub identifier: [u8; 16],
    pub driver: String,
    pub description: String,
    pub driver_version: u64,
    pub vendor_id: u32,
    pub device_id: u32,
    pub subsystem_id: u32,
    pub revision: u32,
    pub whql_level: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capabilities {
    pub surface_caps: u32,
    pub blit: bool,
    pub color_key: bool,
    pub overlay: bool,
    pub palette_8_bit: bool,
    pub window_local_gamma: bool,
    pub window_local_color: bool,
    pub texture_extent_limit: u32,
    pub extended_caps: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AvailableMemory {
    pub total: u32,
    pub free: u32,
}

struct Entry {
    references: u32,
    object: Object,
}

#[allow(
    clippy::large_enum_variant,
    reason = "surfaces are the common case and stay inline in the object arena"
)]
enum Object {
    Factory(Factory),
    Surface(Surface),
    Palette(PaletteObject),
    Clipper(Clipper),
}

struct Factory {
    initialized: bool,
    requested: Version,
    cooperative: u32,
    window: Option<u64>,
    focus_window: Option<u64>,
    active: bool,
    mode: DisplayMode,
    epoch_ns: u64,
    mode_test: Option<ModeTest>,
}

struct Surface {
    owner: Handle,
    desc: SurfaceDesc,
    texture: Option<Texture>,
    backing_key: u64,
    restore_texture: Option<Texture>,
    implicit: bool,
    palette: Option<Handle>,
    clipper: Option<Handle>,
    attachments: Vec<Handle>,
    chain_root: Option<Handle>,
    chain: Vec<Handle>,
    gdi_texture: Option<u64>,
    keys: HashMap<ColorKeyKind, ColorKey>,
    pins: u32,
    priority: u32,
    lod: u32,
    uniqueness: u32,
    uniqueness_revision: (u64, u64),
    private: HashMap<[u8; 16], PrivateEntry>,
}

impl Surface {
    fn new(owner: Handle, desc: SurfaceDesc, texture: Texture, implicit: bool) -> Self {
        let backing_key = texture.id();
        Self {
            owner,
            desc,
            texture: Some(texture),
            backing_key,
            restore_texture: None,
            implicit,
            palette: None,
            clipper: None,
            attachments: Vec::new(),
            chain_root: None,
            chain: Vec::new(),
            gdi_texture: None,
            keys: HashMap::new(),
            pins: 0,
            priority: 0,
            lod: 0,
            uniqueness: 1,
            uniqueness_revision: (backing_key, 0),
            private: HashMap::new(),
        }
    }

    fn live_texture(&self) -> Result<&Texture> {
        self.texture.as_ref().ok_or(Error::SurfaceLost)
    }

    fn changed(&mut self) {
        self.uniqueness = self.uniqueness.wrapping_add(1).max(1);
    }
}

struct PaletteObject {
    entries: Vec<PaletteEntry>,
    colors: Palette,
    alpha: bool,
}

struct Clipper {
    window: Option<u64>,
    rects: Option<Vec<Rect>>,
    changed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum PrivateData {
    Bytes(Vec<u8>),
    GuestInterface(Handle),
}

struct PrivateEntry {
    value: PrivateData,
    volatile: bool,
    revision: (u64, u64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LeaseKind {
    Lock,
    Dc(u64),
}

struct Lease {
    token: u64,
    surface: Handle,
    rect: Rect,
    whole: bool,
    layout: u32,
    read_only: bool,
    kind: LeaseKind,
}

#[derive(Clone)]
struct Overlay {
    source: Handle,
    target: Handle,
    source_rect: Rect,
    target_rect: Rect,
    source_key: Option<ColorKey>,
    target_key: Option<ColorKey>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColorControls {
    pub brightness: i32,
    pub contrast: i32,
    pub hue: i32,
    pub saturation: i32,
    pub sharpness: i32,
    pub gamma: i32,
    pub color_enable: bool,
}

impl Default for ColorControls {
    fn default() -> Self {
        Self {
            brightness: 750,
            contrast: 10_000,
            hue: 0,
            saturation: 10_000,
            sharpness: 5,
            gamma: 1,
            color_enable: true,
        }
    }
}

pub struct DirectDraw {
    objects: Arena<Entry>,
    modes: Vec<DisplayMode>,
    initial_mode: DisplayMode,
    max_extent: u32,
    exclusive: Option<Handle>,
    leases: HashMap<u64, Lease>,
    next_lease: u64,
    overlays: Vec<Overlay>,
    primaries: Vec<Handle>,
    pending_presentations: BTreeSet<Handle>,
    gamma: HashMap<Handle, crate::graphics::GammaRamp>,
    controls: HashMap<Handle, ColorControls>,
}

impl Default for DirectDraw {
    fn default() -> Self {
        Self::new(8192)
    }
}

impl DirectDraw {
    pub fn new(max_extent: u32) -> Self {
        let max_extent = max_extent.clamp(1, i32::MAX as u32);
        let mut modes = default_modes(max_extent);
        if modes.is_empty() {
            modes.push(DisplayMode {
                width: max_extent,
                height: max_extent,
                depth: 32,
                refresh_hz: 60,
            });
        }
        let initial_mode = modes
            .iter()
            .copied()
            .find(|mode| mode.width == 640 && mode.height == 480 && mode.depth == 32)
            .unwrap_or(modes[0]);
        Self {
            objects: Arena::default(),
            modes,
            initial_mode,
            max_extent,
            exclusive: None,
            leases: HashMap::new(),
            next_lease: 1,
            overlays: Vec::new(),
            primaries: Vec::new(),
            pending_presentations: BTreeSet::new(),
            gamma: HashMap::new(),
            controls: HashMap::new(),
        }
    }

    pub fn configure_modes(
        &mut self,
        mut modes: Vec<DisplayMode>,
        initial_mode: DisplayMode,
    ) -> Result<()> {
        normalize_modes(&mut modes)?;
        if !modes.contains(&initial_mode)
            || self.objects.iter().next().is_some()
            || modes
                .iter()
                .any(|m| m.width > self.max_extent || m.height > self.max_extent)
        {
            return Err(Error::InvalidMode);
        }
        self.initial_mode = initial_mode;
        self.modes = modes;
        Ok(())
    }

    pub fn create_factory(&mut self, version: Version) -> Result<View> {
        self.create_factory_object(version, true, false)
    }

    pub fn create_factory_object(
        &mut self,
        version: Version,
        initialized: bool,
        aggregate: bool,
    ) -> Result<View> {
        if aggregate {
            return Err(Error::NoAggregation);
        }
        let object = Factory {
            initialized,
            requested: version,
            cooperative: 0,
            window: None,
            focus_window: None,
            active: true,
            mode: self.initial_mode,
            epoch_ns: 0,
            mode_test: None,
        };
        let handle = self.insert(Object::Factory(object));
        Ok(View {
            handle,
            interface: Interface::DirectDraw(version),
        })
    }

    pub fn initialize(&mut self, handle: Handle) -> Result<()> {
        let factory = self.factory_mut(handle)?;
        if factory.initialized {
            return Err(Error::AlreadyInitialized);
        }
        factory.initialized = true;
        Ok(())
    }

    fn insert(&mut self, object: Object) -> Handle {
        Handle(self.objects.insert(Entry {
            references: 1,
            object,
        }))
    }

    fn get(&self, handle: Handle) -> Result<&Object> {
        self.objects
            .get(handle.0)
            .map(|entry| &entry.object)
            .ok_or(Error::InvalidObject)
    }

    fn get_mut(&mut self, handle: Handle) -> Result<&mut Object> {
        self.objects
            .get_mut(handle.0)
            .map(|entry| &mut entry.object)
            .ok_or(Error::InvalidObject)
    }

    fn factory(&self, handle: Handle) -> Result<&Factory> {
        match self.get(handle)? {
            Object::Factory(factory) => Ok(factory),
            _ => Err(Error::InvalidObject),
        }
    }

    fn factory_mut(&mut self, handle: Handle) -> Result<&mut Factory> {
        match self.get_mut(handle)? {
            Object::Factory(factory) => Ok(factory),
            _ => Err(Error::InvalidObject),
        }
    }

    fn surface(&self, handle: Handle) -> Result<&Surface> {
        match self.get(handle)? {
            Object::Surface(surface) => Ok(surface),
            _ => Err(Error::InvalidObject),
        }
    }

    fn surface_mut(&mut self, handle: Handle) -> Result<&mut Surface> {
        match self.get_mut(handle)? {
            Object::Surface(surface) => Ok(surface),
            _ => Err(Error::InvalidObject),
        }
    }

    fn ready_factory(&self, handle: Handle) -> Result<&Factory> {
        let factory = self.factory(handle)?;
        if !factory.initialized {
            return Err(Error::NotInitialized);
        }
        Ok(factory)
    }

    pub fn retain(&mut self, handle: Handle) -> Result<u32> {
        let entry = self.objects.get_mut(handle.0).ok_or(Error::InvalidObject)?;
        entry.references = entry.references.checked_add(1).ok_or(Error::OutOfMemory)?;
        Ok(entry.references)
    }

    pub fn release(&mut self, handle: Handle) -> Result<u32> {
        let entry = self.objects.get_mut(handle.0).ok_or(Error::InvalidObject)?;
        entry.references -= 1;
        if entry.references != 0 {
            return Ok(entry.references);
        }

        let mut pending = vec![handle];
        while let Some(dead) = pending.pop() {
            let Some(entry) = self.objects.remove(dead.0) else {
                continue;
            };
            let mut references = Vec::new();
            match entry.object {
                Object::Factory(_) => {
                    if self.exclusive == Some(dead) {
                        self.exclusive = None;
                    }
                }
                Object::Surface(surface) => {
                    self.pending_presentations.extend(
                        self.overlays
                            .iter()
                            .filter(|o| o.source == dead)
                            .map(|o| o.target),
                    );
                    self.overlays
                        .retain(|o| o.source != dead && o.target != dead);
                    self.primaries.retain(|&handle| handle != dead);
                    self.pending_presentations.remove(&dead);
                    self.gamma.remove(&dead);
                    self.controls.remove(&dead);
                    let leased = surface.texture.as_ref().filter(|texture| {
                        self.leases
                            .get(&texture.id())
                            .is_some_and(|lease| lease.surface == dead)
                    });
                    if let Some(texture) = leased {
                        self.leases.remove(&texture.id());
                    }
                    references.push(surface.owner);
                    references.extend(surface.palette);
                    references.extend(surface.clipper);
                    references.extend(surface.attachments);
                    for private in surface.private.into_values() {
                        if let PrivateData::GuestInterface(value) = private.value {
                            references.push(value);
                        }
                    }
                }
                Object::Palette(_) | Object::Clipper(_) => {}
            }
            for reference in references {
                if let Some(entry) = self.objects.get_mut(reference.0) {
                    entry.references -= 1;
                    if entry.references == 0 {
                        pending.push(reference);
                    }
                }
            }
        }
        Ok(0)
    }

    pub fn query_interface(&mut self, handle: Handle, interface: Interface) -> Result<View> {
        let eligible = match (self.get(handle)?, interface) {
            (_, Interface::Unknown) => true,
            (Object::Factory(_), Interface::DirectDraw(_)) => true,
            (Object::Factory(factory), Interface::Direct3D(Version::V7)) => {
                factory.requested == Version::V7
            }
            (Object::Factory(_), Interface::Direct3D(Version::V1 | Version::V2 | Version::V3)) => {
                true
            }
            (Object::Surface(_), Interface::Surface(_)) => true,
            (Object::Surface(surface), Interface::GammaControl | Interface::ColorControl) => {
                surface.desc.caps & caps::PRIMARY != 0
            }
            (Object::Palette(_), Interface::Palette) | (Object::Clipper(_), Interface::Clipper) => {
                true
            }
            _ => false,
        };
        if !eligible {
            return Err(Error::NoInterface);
        }
        self.retain(handle)?;
        Ok(View { handle, interface })
    }

    pub fn factory_for_surface(&mut self, surface: Handle, version: Version) -> Result<View> {
        let owner = self.surface(surface)?.owner;
        self.query_interface(owner, Interface::DirectDraw(version))
    }

    pub fn enumerate_adapters(&self, flags: u32) -> Result<Vec<DeviceIdentifier>> {
        // The normalized browser session owns one attached logical adapter.
        if flags & !0x7 != 0 {
            return Err(Error::InvalidParams);
        }
        Ok(vec![Self::adapter_identifier(Version::V7)])
    }

    pub fn create_factory_for_adapter(
        &mut self,
        version: Version,
        initialized: bool,
        aggregate: bool,
        adapter: Option<[u8; 16]>,
    ) -> Result<View> {
        if adapter.is_some_and(|guid| guid != ADAPTER_GUID) {
            return Err(Error::InvalidDirectDrawGuid);
        }
        self.create_factory_object(version, initialized, aggregate)
    }

    pub fn identifier(&self, factory: Handle, version: Version) -> Result<DeviceIdentifier> {
        self.ready_factory(factory)?;
        Ok(Self::adapter_identifier(version))
    }

    fn adapter_identifier(version: Version) -> DeviceIdentifier {
        DeviceIdentifier {
            identifier: ADAPTER_GUID,
            driver: "ringdx-webgpu".into(),
            description: "ringdx WebGPU logical adapter".into(),
            driver_version: 0,
            vendor_id: 0,
            device_id: 0,
            subsystem_id: 0,
            revision: 0,
            whql_level: (version == Version::V7).then_some(0),
        }
    }

    pub fn capabilities(&self, factory: Handle, version: Version) -> Result<Capabilities> {
        self.ready_factory(factory)?;
        Ok(Capabilities {
            surface_caps: caps::KNOWN_CREATE,
            blit: true,
            color_key: true,
            overlay: true,
            palette_8_bit: true,
            window_local_gamma: true,
            window_local_color: true,
            texture_extent_limit: self.max_extent,
            extended_caps: version.uses_extended_desc(),
        })
    }

    pub fn set_cooperative_level(
        &mut self,
        owner: Handle,
        window: Option<u64>,
        flags: u32,
    ) -> Result<()> {
        use cooperative as c;
        self.ready_factory(owner)?;
        let normal = flags & c::NORMAL != 0;
        let exclusive = flags & c::EXCLUSIVE != 0;
        let fullscreen = flags & c::FULLSCREEN != 0;
        let mode_flags = flags & (c::NORMAL | c::EXCLUSIVE | c::FULLSCREEN);
        let setup_flags = flags & (c::SET_FOCUS_WINDOW | c::SET_DEVICE_WINDOW);
        if flags == 0
            || flags & !c::ALL != 0
            || (normal && (exclusive || fullscreen))
            || exclusive != fullscreen
            || (mode_flags == 0 && setup_flags == 0)
            || (flags & c::FPU_SETUP != 0 && flags & c::FPU_PRESERVE != 0)
            || (flags & c::ALLOW_MODE_X != 0 && !exclusive)
            || (flags & c::ALLOW_REBOOT != 0 && !exclusive)
            || (flags & c::CREATE_DEVICE_WINDOW != 0 && !exclusive)
        {
            return Err(Error::InvalidParams);
        }
        if self.exclusive.is_some_and(|h| h != owner) && exclusive {
            return Err(Error::NoExclusiveMode);
        }
        if (exclusive || setup_flags != 0) && window.is_none() {
            return Err(Error::NoWindow);
        }
        if exclusive {
            self.exclusive = Some(owner);
        } else if normal && self.exclusive == Some(owner) {
            self.exclusive = None;
        }
        let factory = self.factory_mut(owner)?;
        if flags & c::SET_FOCUS_WINDOW != 0 {
            factory.focus_window = window;
        }
        if mode_flags != 0 || flags & c::SET_DEVICE_WINDOW != 0 {
            factory.window = window;
        }
        if mode_flags != 0 {
            factory.cooperative = flags;
        }
        Ok(())
    }

    pub fn set_active(&mut self, owner: Handle, active: bool) -> Result<()> {
        let factory = self.factory_mut(owner)?;
        if active != factory.active {
            factory.mode_test = None;
        }
        factory.active = active;
        Ok(())
    }

    pub fn test_cooperative_level(&self, owner: Handle) -> Result<()> {
        let factory = self.ready_factory(owner)?;
        if factory.cooperative == 0 {
            return Err(Error::NoCooperativeLevel);
        }
        if factory.cooperative & cooperative::EXCLUSIVE != 0 {
            if self.exclusive != Some(owner) {
                return Err(Error::NoExclusiveMode);
            }
            if !factory.active {
                return Err(Error::WrongMode);
            }
        }
        Ok(())
    }

    pub fn display_mode(&self, owner: Handle) -> Result<DisplayMode> {
        Ok(self.ready_factory(owner)?.mode)
    }

    pub fn display_modes(&self, owner: Handle) -> Result<&[DisplayMode]> {
        self.ready_factory(owner)?;
        Ok(&self.modes)
    }

    pub fn enum_display_modes(
        &self,
        owner: Handle,
        mut visit: impl FnMut(DisplayMode) -> bool,
    ) -> Result<()> {
        for mode in self.display_modes(owner)?.iter().copied() {
            if !visit(mode) {
                break;
            }
        }
        Ok(())
    }

    pub fn set_display_mode(
        &mut self,
        graphics: &mut Graphics,
        owner: Handle,
        mut mode: DisplayMode,
        flags: u32,
        now_ns: u64,
    ) -> Result<()> {
        self.test_cooperative_level(owner)?;
        if self.exclusive != Some(owner) {
            return Err(Error::NoExclusiveMode);
        }
        if flags & !1 != 0 {
            return Err(Error::InvalidParams);
        }
        if mode.refresh_hz == 0 {
            let default = self
                .modes
                .iter()
                .find(|m| {
                    m.width == mode.width
                        && m.height == mode.height
                        && m.depth == mode.depth
                        && m.refresh_hz == 60
                })
                .or_else(|| {
                    self.modes.iter().find(|m| {
                        m.width == mode.width && m.height == mode.height && m.depth == mode.depth
                    })
                })
                .ok_or(Error::InvalidMode)?;
            mode.refresh_hz = default.refresh_hz;
        }
        if !self.modes.contains(&mode)
            || flags == 1 && (mode.width, mode.height, mode.depth) != (640, 480, 8)
        {
            return Err(Error::InvalidMode);
        }
        self.commit_mode(graphics, owner, mode, now_ns)
    }

    pub fn restore_display_mode(
        &mut self,
        graphics: &mut Graphics,
        owner: Handle,
        now_ns: u64,
    ) -> Result<()> {
        self.test_cooperative_level(owner)?;
        self.commit_mode(graphics, owner, self.initial_mode, now_ns)
    }

    fn commit_mode(
        &mut self,
        graphics: &mut Graphics,
        owner: Handle,
        mode: DisplayMode,
        now_ns: u64,
    ) -> Result<()> {
        if self.ready_factory(owner)?.mode == mode {
            return Ok(());
        }
        let affected: Vec<_> = self
            .objects
            .iter()
            .filter_map(|(id, entry)| match &entry.object {
                Object::Surface(surface)
                    if surface.owner == owner && surface.desc.needs_video_memory() =>
                {
                    Some(Handle(id))
                }
                _ => None,
            })
            .collect();
        let mut replacements = Vec::new();
        for &handle in &affected {
            let surface = self.surface(handle)?;
            if surface
                .texture
                .as_ref()
                .is_some_and(|t| self.leases.contains_key(&t.id()))
                || surface.pins != 0
            {
                return Err(Error::LockedSurfaces);
            }
            if surface.desc.caps & (caps::PRIMARY | caps::BACK_BUFFER) != 0
                && surface.restore_texture.is_none()
            {
                replacements.push((handle, graphics.create_texture(surface.desc.texture())?));
            }
        }
        for handle in affected {
            let surface = self.surface_mut(handle)?;
            surface.texture = None;
            surface.changed();
        }
        for (handle, texture) in replacements {
            self.surface_mut(handle)?.restore_texture = Some(texture);
        }
        let factory = self.factory_mut(owner)?;
        factory.mode = mode;
        factory.epoch_ns = now_ns;
        Ok(())
    }

    pub fn scanline_state(&self, owner: Handle, now_ns: u64) -> Result<Scanline> {
        let factory = self.ready_factory(owner)?;
        Ok(scanline(factory.mode, factory.epoch_ns, now_ns))
    }

    pub fn scanline(&self, owner: Handle, now_ns: u64) -> Result<u32> {
        let state = self.scanline_state(owner, now_ns)?;
        if state.in_vertical_blank {
            Err(Error::VerticalBlankInProgress)
        } else {
            Ok(state.line)
        }
    }

    pub fn vertical_blank_deadline(
        &self,
        owner: Handle,
        now_ns: u64,
        event: BlankEvent,
    ) -> Result<u64> {
        let factory = self.ready_factory(owner)?;
        Ok(blank_deadline(
            factory.mode,
            factory.epoch_ns,
            now_ns,
            event,
        ))
    }

    pub fn start_mode_test(
        &mut self,
        owner: Handle,
        sizes: &[[u32; 2]],
        now_ns: u64,
    ) -> Result<DisplayMode> {
        let factory = self.ready_factory(owner)?;
        if !factory.active {
            return Err(Error::WrongMode);
        }
        let test = ModeTest::new(&self.modes, sizes, factory.mode.depth, now_ns)?;
        let first = test.candidates[0];
        self.factory_mut(owner)?.mode_test = Some(test);
        Ok(first)
    }

    pub fn evaluate_mode(
        &mut self,
        owner: Handle,
        verdict: ModeVerdict,
        now_ns: u64,
    ) -> Result<ModeProgress> {
        let factory = self.factory_mut(owner)?;
        let test = factory.mode_test.as_mut().ok_or(Error::NotFound)?;
        let progress = test.advance(verdict, now_ns);
        if progress == ModeProgress::Finished {
            factory.mode_test = None;
        }
        Ok(progress)
    }

    pub fn video_memory(
        &self,
        graphics: &Graphics,
        owner: Handle,
        requested_caps: u32,
    ) -> Result<AvailableMemory> {
        self.ready_factory(owner)?;
        if requested_caps & !(caps::KNOWN_CREATE | caps::NONLOCAL_VIDEO_MEMORY) != 0
            || requested_caps & (caps::SYSTEM_MEMORY | caps::NONLOCAL_VIDEO_MEMORY) != 0
        {
            return Err(Error::InvalidCaps);
        }
        let total = graphics.budget_bytes();
        let available = total.saturating_sub(graphics.allocated_bytes());
        Ok(AvailableMemory {
            total: u32::try_from(total).unwrap_or(u32::MAX),
            free: u32::try_from(available).unwrap_or(u32::MAX),
        })
    }

    pub fn create_surface(
        &mut self,
        graphics: &mut Graphics,
        owner: Handle,
        mut desc: SurfaceDesc,
    ) -> Result<Handle> {
        let factory = self.ready_factory(owner)?;
        if factory.cooperative == 0 {
            return Err(Error::NoCooperativeLevel);
        }
        if desc.caps & !caps::KNOWN_CREATE != 0
            || desc.caps2 & !caps2::KNOWN_CREATE != 0
            || desc.caps & (caps::SYSTEM_MEMORY | caps::VIDEO_MEMORY)
                == (caps::SYSTEM_MEMORY | caps::VIDEO_MEMORY)
            || (desc.caps & caps::FLIP != 0 && desc.caps & caps::COMPLEX == 0)
            || (desc.caps2 & (caps2::TEXTURE_MANAGE | caps2::D3D_TEXTURE_MANAGE) != 0
                && desc.caps & caps::TEXTURE == 0)
            || (desc.caps & caps::DEPTH != 0) != desc.format.is_depth()
            || desc.back_buffers > 16
        {
            return Err(Error::InvalidCaps);
        }
        if desc.caps & caps::PRIMARY != 0 {
            if self.objects.iter().any(|(_, entry)| {
                matches!(&entry.object, Object::Surface(s)
                if s.owner == owner && s.desc.caps & caps::PRIMARY != 0)
            }) {
                return Err(Error::PrimaryExists);
            }
            desc.width = factory.mode.width;
            desc.height = factory.mode.height;
            desc.format = match factory.mode.depth {
                8 => PixelFormat::Indexed8,
                16 => PixelFormat::Rgb565,
                _ => PixelFormat::Xrgb8888,
            };
            if desc.caps & caps::FLIP != 0 && self.exclusive != Some(owner) {
                return Err(Error::NoExclusiveMode);
            }
        }
        let maximum_mips = u32::BITS - desc.width.max(desc.height).leading_zeros();
        if desc.width == 0
            || desc.height == 0
            || desc.width > self.max_extent
            || desc.height > self.max_extent
            || desc.mip_levels == 0
            || desc.mip_levels > maximum_mips
        {
            return Err(Error::InvalidParams);
        }
        if desc.back_buffers != 0
            && desc.caps & (caps::PRIMARY | caps::FLIP) != (caps::PRIMARY | caps::FLIP)
            || desc.caps & caps::FLIP != 0 && desc.back_buffers == 0
            || desc.mip_levels > 1
                && desc.caps & (caps::TEXTURE | caps::MIPMAP | caps::COMPLEX)
                    != (caps::TEXTURE | caps::MIPMAP | caps::COMPLEX)
            || desc.mip_levels > 1 && desc.back_buffers != 0
        {
            return Err(Error::InvalidCaps);
        }
        desc.checked_pitch()?;
        if desc.caps & (caps::SYSTEM_MEMORY | caps::VIDEO_MEMORY) == 0 {
            desc.caps |= caps::VIDEO_MEMORY;
        }
        let texture = graphics.create_texture(desc.texture())?;
        let mut children = Vec::new();
        for _ in 0..desc.back_buffers {
            let mut back_desc = desc;
            back_desc.caps = (back_desc.caps
                & !(caps::PRIMARY | caps::FRONT_BUFFER | caps::VISIBLE))
                | caps::BACK_BUFFER;
            back_desc.back_buffers = 0;
            children.push((back_desc, graphics.create_texture(back_desc.texture())?));
        }
        for level in 1..desc.mip_levels {
            let mut mip_desc = desc;
            mip_desc.width = (desc.width >> level).max(1);
            mip_desc.height = (desc.height >> level).max(1);
            mip_desc.pitch = None;
            mip_desc.mip_levels = desc.mip_levels - level;
            mip_desc.caps2 |= caps2::MIP_SUBLEVEL;
            children.push((mip_desc, graphics.create_texture(mip_desc.texture())?));
        }
        let reference_count = u32::try_from(children.len()).map_err(|_| Error::OutOfMemory)? + 1;
        let factory_entry = self.objects.get_mut(owner.0).ok_or(Error::InvalidObject)?;
        factory_entry.references = factory_entry
            .references
            .checked_add(reference_count)
            .ok_or(Error::OutOfMemory)?;
        let gdi_texture = texture.id();
        let handle = self.insert(Object::Surface(Surface::new(owner, desc, texture, false)));
        let mut chain = Vec::new();
        let mut predecessor = handle;
        for (child_desc, texture) in children {
            let mut child = Surface::new(owner, child_desc, texture, true);
            if desc.back_buffers != 0 {
                child.chain_root = Some(handle);
            }
            let child_handle = self.insert(Object::Surface(child));
            self.surface_mut(predecessor)?
                .attachments
                .push(child_handle);
            predecessor = child_handle;
            chain.push(child_handle);
        }
        let root = self.surface_mut(handle)?;
        if desc.caps & caps::PRIMARY != 0 {
            root.gdi_texture = Some(gdi_texture);
        }
        if desc.back_buffers != 0 {
            root.chain = chain;
            root.chain_root = Some(handle);
        }
        if desc.caps & caps::PRIMARY != 0 {
            self.primaries.push(handle);
        }
        Ok(handle)
    }

    pub fn describe_surface(&self, handle: Handle) -> Result<SurfaceDesc> {
        let mut desc = self.surface(handle)?.desc;
        desc.pitch = Some(desc.checked_pitch()?);
        Ok(desc)
    }

    pub fn surface_handles(&self, owner: Handle, required_caps: u32) -> Result<Vec<Handle>> {
        self.ready_factory(owner)?;
        let mut surfaces: Vec<_> = self
            .objects
            .iter()
            .filter_map(|(id, entry)| {
                let Object::Surface(surface) = &entry.object else {
                    return None;
                };
                (surface.owner == owner && surface.desc.caps & required_caps == required_caps)
                    .then_some(Handle(id))
            })
            .collect();
        surfaces.sort_unstable();
        Ok(surfaces)
    }

    pub fn enum_surfaces(
        &mut self,
        owner: Handle,
        version: Version,
        required_caps: u32,
        mut visit: impl FnMut(&mut Self, View, SurfaceDesc) -> bool,
    ) -> Result<()> {
        let surface_ids = self.surface_handles(owner, required_caps)?;
        self.enum_surface_snapshot(surface_ids, version.factory_surface_version(), &mut visit)
    }

    fn enum_surface_snapshot(
        &mut self,
        snapshot: Vec<Handle>,
        version: Version,
        mut visit: impl FnMut(&mut Self, View, SurfaceDesc) -> bool,
    ) -> Result<()> {
        let mut retained = Vec::with_capacity(snapshot.len());
        for handle in snapshot {
            if let Err(error) = self.retain(handle) {
                for held in retained {
                    let _ = self.release(held);
                }
                return Err(error);
            }
            retained.push(handle);
        }
        for &handle in &retained {
            let desc = self.describe_surface(handle)?;
            let view = self.query_interface(handle, Interface::Surface(version))?;
            if !visit(self, view, desc) {
                break;
            }
        }
        for handle in retained {
            let _ = self.release(handle);
        }
        Ok(())
    }

    pub fn duplicate_surface(&mut self, owner: Handle, source: Handle) -> Result<Handle> {
        self.ready_factory(owner)?;
        let original = self.surface(source)?;
        if original.owner != owner {
            return Err(Error::DeviceDoesNotOwnSurface);
        }
        if original.implicit || original.desc.caps & (caps::PRIMARY | caps::DEVICE_3D) != 0 {
            return Err(Error::CantDuplicate);
        }
        let mut clone = Surface::new(
            owner,
            original.desc,
            original.live_texture()?.clone(),
            false,
        );
        clone.backing_key = original.backing_key;
        clone.palette = original.palette;
        clone.clipper = original.clipper;
        clone.keys = original.keys.clone();
        clone.priority = original.priority;
        clone.lod = original.lod;
        clone.attachments = original.attachments.clone();
        self.retain(owner)?;
        let mut cloned_refs = Vec::new();
        for dep in clone
            .palette
            .into_iter()
            .chain(clone.clipper)
            .chain(clone.attachments.iter().copied())
        {
            if let Err(error) = self.retain(dep) {
                for retained in cloned_refs {
                    let _ = self.release(retained);
                }
                let _ = self.release(owner);
                return Err(error);
            }
            cloned_refs.push(dep);
        }
        Ok(self.insert(Object::Surface(clone)))
    }

    fn attached_snapshot(&self, handle: Handle) -> Result<Vec<Handle>> {
        Ok(self.surface(handle)?.attachments.clone())
    }

    pub fn enum_attached_surfaces(
        &mut self,
        handle: Handle,
        version: Version,
        visit: impl FnMut(&mut Self, View, SurfaceDesc) -> bool,
    ) -> Result<()> {
        self.enum_surface_snapshot(self.attached_snapshot(handle)?, version, visit)
    }

    pub fn attached_surface(
        &mut self,
        handle: Handle,
        required_caps: u32,
        version: Version,
    ) -> Result<View> {
        let mut matches = self.attached_snapshot(handle)?.into_iter().filter(|child| {
            self.surface(*child)
                .is_ok_and(|surface| surface.desc.caps & required_caps == required_caps)
        });
        let child = matches.next().ok_or(Error::NotAttached)?;
        if matches.next().is_some() {
            return Err(Error::InvalidParams);
        }
        self.query_interface(child, Interface::Surface(version))
    }

    fn reaches(&self, from: Handle, which: Handle) -> bool {
        let mut pending = vec![from];
        let mut visited = HashSet::new();
        while let Some(handle) = pending.pop() {
            if handle == which {
                return true;
            }
            if !visited.insert(handle) {
                continue;
            }
            if let Ok(surface) = self.surface(handle) {
                pending.extend_from_slice(&surface.attachments);
            }
        }
        false
    }

    pub fn attach_surface(&mut self, parent: Handle, child: Handle) -> Result<()> {
        let target = self.surface(parent)?;
        let attached = self.surface(child)?;
        if target.attachments.contains(&child) {
            return Err(Error::SurfaceAlreadyAttached);
        }
        let same_owner = target.owner == attached.owner;
        let depth = attached.desc.caps & caps::DEPTH != 0
            && target.desc.caps & caps::DEVICE_3D != 0
            && (target.desc.width, target.desc.height)
                == (attached.desc.width, attached.desc.height)
            && !target.attachments.iter().any(|id| {
                self.surface(*id)
                    .is_ok_and(|s| s.desc.caps & caps::DEPTH != 0)
            });
        let mip = target.desc.caps & caps::MIPMAP != 0
            && attached.desc.caps & caps::TEXTURE != 0
            && attached.desc.width == (target.desc.width >> 1).max(1)
            && attached.desc.height == (target.desc.height >> 1).max(1)
            && attached.desc.format == target.desc.format;
        if !same_owner || !(depth || mip) || self.reaches(child, parent) {
            return Err(Error::CannotAttachSurface);
        }
        self.retain(child)?;
        self.surface_mut(parent)?.attachments.push(child);
        Ok(())
    }

    pub fn detach_surface(&mut self, parent: Handle, child: Handle) -> Result<()> {
        if self.surface(child)?.implicit {
            return Err(Error::CannotDetachSurface);
        }
        let attachments = &mut self.surface_mut(parent)?.attachments;
        let index = attachments
            .iter()
            .position(|id| *id == child)
            .ok_or(Error::NotAttached)?;
        attachments.remove(index);
        self.release(child)?;
        Ok(())
    }

    pub fn is_lost(&self, handle: Handle) -> Result<bool> {
        Ok(self.surface(handle)?.texture.is_none())
    }

    pub fn lose_video_surfaces(&mut self, owner: Handle) -> Result<()> {
        self.ready_factory(owner)?;
        let surfaces = self.surface_handles(owner, 0)?;
        for handle in surfaces {
            let surface = self.surface_mut(handle)?;
            if surface.desc.needs_video_memory() {
                surface.restore_texture = None;
                if let Some(texture) = surface.texture.take() {
                    surface.changed();
                    self.leases.remove(&texture.id());
                }
            }
        }
        Ok(())
    }

    pub fn restore(&mut self, graphics: &mut Graphics, handle: Handle) -> Result<()> {
        let surface = self.surface(handle)?;
        if surface.texture.is_some() {
            return Ok(());
        }
        let owner = surface.owner;
        self.test_cooperative_level(owner)?;
        let restore_texture = surface.restore_texture.clone().or_else(|| {
            let backing_key = surface.backing_key;
            self.objects
                .iter()
                .find_map(|(_, entry)| match &entry.object {
                    Object::Surface(alias) if alias.backing_key == backing_key => {
                        alias.texture.clone()
                    }
                    _ => None,
                })
        });
        let descriptor = surface.desc;
        let texture = match restore_texture {
            Some(texture) => texture,
            None => graphics.create_texture(descriptor.texture())?,
        };
        let surface = self.surface_mut(handle)?;
        surface.texture = Some(texture.clone());
        surface.restore_texture = None;
        if surface.desc.caps & caps::PRIMARY != 0 {
            surface.gdi_texture = Some(texture.id());
        }
        surface.changed();
        self.mark_surface_write(handle);
        Ok(())
    }

    pub fn restore_all(&mut self, graphics: &mut Graphics, owner: Handle) -> Result<()> {
        for handle in self.surface_handles(owner, 0)? {
            self.restore(graphics, handle)?;
        }
        Ok(())
    }

    pub fn set_surface_desc(
        &mut self,
        graphics: &mut Graphics,
        handle: Handle,
        desc: SurfaceDesc,
        data: Option<crate::graphics::PixelData>,
    ) -> Result<()> {
        let surface = self.surface(handle)?;
        let texture = surface.live_texture()?;
        if self.leases.contains_key(&texture.id()) || surface.pins != 0 {
            return Err(Error::SurfaceBusy);
        }
        if surface.implicit
            || surface.desc.caps & caps::SYSTEM_MEMORY == 0
            || surface.desc.caps & (caps::PRIMARY | caps::FLIP | caps::COMPLEX) != 0
            || surface.desc.caps != desc.caps
            || surface.desc.caps2 != desc.caps2
            || desc.back_buffers != 0
            || desc.mip_levels != 1
        {
            return Err(Error::InvalidSurfaceType);
        }
        desc.checked_pitch()?;
        let replacement = graphics.create_texture(desc.texture())?;
        if let Some(data) = data {
            graphics.upload(
                &replacement,
                Rect::new(0, 0, desc.width as i32, desc.height as i32),
                data,
            )?;
        }
        let surface = self.surface_mut(handle)?;
        surface.desc = desc;
        surface.backing_key = replacement.id();
        surface.texture = Some(replacement);
        surface.changed();
        self.mark_surface_write(handle);
        Ok(())
    }

    pub fn page_lock(&mut self, handle: Handle, flags: u32) -> Result<()> {
        if flags != 0 {
            return Err(Error::InvalidParams);
        }
        let surface = self.surface_mut(handle)?;
        surface.live_texture()?;
        if !surface.desc.needs_video_memory() {
            surface.pins = surface.pins.checked_add(1).ok_or(Error::OutOfMemory)?;
        }
        Ok(())
    }

    pub fn page_unlock(&mut self, handle: Handle, flags: u32) -> Result<()> {
        if flags != 0 {
            return Err(Error::InvalidParams);
        }
        let surface = self.surface_mut(handle)?;
        surface.live_texture()?;
        if !surface.desc.needs_video_memory() {
            surface.pins = surface.pins.checked_sub(1).ok_or(Error::NotPageLocked)?;
        }
        Ok(())
    }

    fn unlocked_texture(&self, handle: Handle) -> Result<&Texture> {
        let texture = self.surface(handle)?.live_texture()?;
        if self.leases.contains_key(&texture.id()) {
            return Err(Error::SurfaceBusy);
        }
        Ok(texture)
    }

    pub fn surface_for_draw(&self, handle: Handle) -> Result<SurfaceForDraw> {
        let surface = self.surface(handle)?;
        let texture = self.unlocked_texture(handle)?.clone();
        let depth = surface
            .attachments
            .iter()
            .find(|id| self.surface(**id).is_ok_and(|s| s.desc.format.is_depth()))
            .map(|id| self.unlocked_texture(*id).cloned())
            .transpose()?;
        Ok(SurfaceForDraw {
            texture,
            depth,
            palette: self.surface_palette(handle)?,
            render_target_eligible: surface.desc.caps & caps::DEVICE_3D != 0
                && !surface.desc.format.is_depth(),
            texture_eligible: surface.desc.caps & caps::TEXTURE != 0
                && !surface.desc.format.is_depth(),
            owner: surface.owner,
        })
    }

    pub fn texture_mip_chain(&self, handle: Handle) -> Result<(u32, Vec<Texture>)> {
        let base = self.surface(handle)?;
        if base.desc.caps & caps::TEXTURE == 0 {
            return Err(Error::InvalidSurfaceType);
        }
        let first = self.unlocked_texture(handle)?;
        let mut current = base;
        let mut levels = Vec::new();
        while let Some(&child) = current.attachments.iter().find(|&&attachment| {
            self.surface(attachment).is_ok_and(|mip| {
                mip.desc.caps & caps::TEXTURE != 0
                    && mip.desc.width == (current.desc.width >> 1).max(1)
                    && mip.desc.height == (current.desc.height >> 1).max(1)
                    && mip.desc.format == current.desc.format
            })
        }) {
            if levels.is_empty() {
                levels.push(first.clone());
            }
            levels.push(self.unlocked_texture(child)?.clone());
            current = self.surface(child)?;
        }
        let valid_lod = base.lod.min(levels.len().saturating_sub(1) as u32);
        Ok((valid_lod, levels))
    }

    pub fn surface_palette(&self, handle: Handle) -> Result<Option<Palette>> {
        let surface = self.surface(handle)?;
        let direct_palette = surface.palette;
        let palette = direct_palette.or_else(|| {
            if surface.desc.format != PixelFormat::Indexed8 {
                return None;
            }
            self.objects
                .iter()
                .find_map(|(_, entry)| match &entry.object {
                    Object::Surface(primary)
                        if primary.owner == surface.owner
                            && primary.desc.caps & caps::PRIMARY != 0 =>
                    {
                        primary.palette
                    }
                    _ => None,
                })
        });
        palette
            .map(|id| self.palette(id).map(|p| p.colors.clone()))
            .transpose()
    }

    fn palette(&self, handle: Handle) -> Result<&PaletteObject> {
        match self.get(handle)? {
            Object::Palette(palette) => Ok(palette),
            _ => Err(Error::InvalidObject),
        }
    }

    fn palette_mut(&mut self, handle: Handle) -> Result<&mut PaletteObject> {
        match self.get_mut(handle)? {
            Object::Palette(palette) => Ok(palette),
            _ => Err(Error::InvalidObject),
        }
    }

    pub fn create_palette(
        &mut self,
        bits: u8,
        entries: Vec<PaletteEntry>,
        alpha: bool,
    ) -> Result<Handle> {
        if !matches!(bits, 1 | 2 | 4 | 8) || entries.len() != 1usize << bits {
            return Err(Error::InvalidParams);
        }
        let colors = Self::palette_colors(&entries, alpha);
        Ok(self.insert(Object::Palette(PaletteObject {
            entries,
            colors,
            alpha,
        })))
    }

    fn palette_colors(entries: &[PaletteEntry], alpha: bool) -> Palette {
        let mut colors = [[0, 0, 0, 255]; 256];
        for (output, entry) in colors.iter_mut().zip(entries) {
            *output = [
                entry.red,
                entry.green,
                entry.blue,
                if alpha { entry.flags } else { 255 },
            ];
        }
        std::sync::Arc::new(colors)
    }

    pub fn palette_entries(
        &self,
        handle: Handle,
        start: usize,
        count: usize,
    ) -> Result<&[PaletteEntry]> {
        self.palette(handle)?
            .entries
            .get(start..start.checked_add(count).ok_or(Error::InvalidParams)?)
            .ok_or(Error::InvalidParams)
    }

    pub fn set_palette_entries(
        &mut self,
        handle: Handle,
        start: usize,
        entries: &[PaletteEntry],
    ) -> Result<()> {
        let palette = self.palette_mut(handle)?;
        let end = start
            .checked_add(entries.len())
            .ok_or(Error::InvalidParams)?;
        let range = palette
            .entries
            .get_mut(start..end)
            .ok_or(Error::InvalidParams)?;
        if range != entries {
            range.copy_from_slice(entries);
            palette.colors = Self::palette_colors(&palette.entries, palette.alpha);
            self.mark_palette_change(handle);
        }
        Ok(())
    }

    pub fn palette_caps(&self, handle: Handle) -> Result<(u32, bool)> {
        let palette = self.palette(handle)?;
        Ok((palette.entries.len().ilog2(), palette.alpha))
    }

    pub fn set_palette(&mut self, handle: Handle, palette: Option<Handle>) -> Result<()> {
        let surface = self.surface(handle)?;
        if surface.desc.format != PixelFormat::Indexed8 {
            return Err(Error::NotPalettized);
        }
        if let Some(new) = palette {
            if self.palette(new)?.entries.len() != 256 {
                return Err(Error::InvalidParams);
            }
            self.retain(new)?;
        }
        let old = std::mem::replace(&mut self.surface_mut(handle)?.palette, palette);
        if let Some(old) = old {
            self.release(old)?;
        }
        if old != palette {
            self.mark_surface_write(handle);
        }
        Ok(())
    }

    pub fn get_palette(&mut self, handle: Handle) -> Result<Handle> {
        let palette = self.surface(handle)?.palette.ok_or(Error::NoPalette)?;
        self.retain(palette)?;
        Ok(palette)
    }

    pub fn create_clipper(&mut self) -> Handle {
        self.insert(Object::Clipper(Clipper {
            window: None,
            rects: None,
            changed: false,
        }))
    }

    fn clipper(&self, handle: Handle) -> Result<&Clipper> {
        match self.get(handle)? {
            Object::Clipper(clipper) => Ok(clipper),
            _ => Err(Error::InvalidObject),
        }
    }

    fn clipper_mut(&mut self, handle: Handle) -> Result<&mut Clipper> {
        match self.get_mut(handle)? {
            Object::Clipper(clipper) => Ok(clipper),
            _ => Err(Error::InvalidObject),
        }
    }

    pub fn set_clipper(&mut self, handle: Handle, clipper: Option<Handle>) -> Result<()> {
        self.surface(handle)?;
        if let Some(new) = clipper {
            self.clipper(new)?;
            self.retain(new)?;
        }
        let old = std::mem::replace(&mut self.surface_mut(handle)?.clipper, clipper);
        if let Some(old) = old {
            self.release(old)?;
        }
        Ok(())
    }

    pub fn get_clipper(&mut self, handle: Handle) -> Result<Handle> {
        let clipper = self.surface(handle)?.clipper.ok_or(Error::NotFound)?;
        self.retain(clipper)?;
        Ok(clipper)
    }

    pub fn set_clip_window(&mut self, clipper: Handle, window: Option<u64>) -> Result<()> {
        let clipper = self.clipper_mut(clipper)?;
        if clipper.window != window {
            clipper.window = window;
            clipper.rects = None;
            clipper.changed = true;
        }
        Ok(())
    }

    pub fn clip_window(&self, clipper: Handle) -> Result<Option<u64>> {
        Ok(self.clipper(clipper)?.window)
    }

    pub fn set_clip_list(&mut self, clipper: Handle, rects: Option<Vec<Rect>>) -> Result<()> {
        if self.clipper(clipper)?.window.is_some() {
            return Err(Error::ClipListUsesWindow);
        }
        self.replace_clip_list(clipper, rects)
    }

    pub fn update_window_clip_list(
        &mut self,
        clipper: Handle,
        window: u64,
        rects: Vec<Rect>,
    ) -> Result<()> {
        if self.clipper(clipper)?.window != Some(window) {
            return Err(Error::NoWindow);
        }
        self.replace_clip_list(clipper, Some(rects))
    }

    fn replace_clip_list(&mut self, clipper: Handle, rects: Option<Vec<Rect>>) -> Result<()> {
        if rects.as_ref().is_some_and(|list| {
            list.iter()
                .any(|rect| rect.width() == 0 || rect.height() == 0)
        }) {
            return Err(Error::InvalidClipList);
        }
        let rects = rects.map(clip_region);
        let clipper = self.clipper_mut(clipper)?;
        if clipper.rects != rects {
            clipper.changed = true;
            clipper.rects = rects;
        }
        Ok(())
    }

    pub fn clip_list(&self, clipper: Handle, intersect: Option<Rect>) -> Result<Vec<Rect>> {
        let region = self
            .clipper(clipper)?
            .rects
            .as_ref()
            .ok_or(Error::NoClipList)?;
        match intersect {
            Some(rect) => Ok(region
                .iter()
                .filter_map(|piece| piece.intersect(rect))
                .collect()),
            None => Ok(region.clone()),
        }
    }

    pub fn is_clip_list_changed(&mut self, clipper: Handle) -> Result<bool> {
        Ok(std::mem::take(&mut self.clipper_mut(clipper)?.changed))
    }

    pub fn set_color_key(
        &mut self,
        surface: Handle,
        kind: ColorKeyKind,
        key: Option<ColorKey>,
    ) -> Result<()> {
        let surface = self.surface_mut(surface)?;
        match key {
            Some(key) => {
                surface.keys.insert(kind, key.check()?);
            }
            None => {
                surface.keys.remove(&kind);
            }
        }
        Ok(())
    }

    pub fn color_key(&self, surface: Handle, kind: ColorKeyKind) -> Result<ColorKey> {
        self.surface(surface)?
            .keys
            .get(&kind)
            .copied()
            .ok_or(Error::ColorKeyNotSet)
    }

    pub fn priority(&self, handle: Handle) -> Result<u32> {
        Ok(self.managed_surface(handle)?.priority)
    }

    pub fn set_priority(&mut self, handle: Handle, value: u32) -> Result<()> {
        self.managed_surface(handle)?;
        self.surface_mut(handle)?.priority = value;
        Ok(())
    }

    pub fn lod(&self, handle: Handle) -> Result<u32> {
        Ok(self.managed_surface(handle)?.lod)
    }

    pub fn set_lod(&mut self, handle: Handle, value: u32) -> Result<()> {
        let max = self
            .managed_surface(handle)?
            .desc
            .mip_levels
            .saturating_sub(1);
        self.surface_mut(handle)?.lod = value.min(max);
        Ok(())
    }

    fn managed_surface(&self, handle: Handle) -> Result<&Surface> {
        let surface = self.surface(handle)?;
        if surface.desc.caps2 & (caps2::TEXTURE_MANAGE | caps2::D3D_TEXTURE_MANAGE) == 0
            || surface.desc.caps2 & caps2::MIP_SUBLEVEL != 0
        {
            return Err(Error::InvalidObject);
        }
        Ok(surface)
    }

    fn current_revision(&self, graphics: &Graphics, handle: Handle) -> Result<(u64, u64)> {
        let texture = self.surface(handle)?.live_texture()?;
        Ok((texture.id(), graphics.texture_revision(texture)))
    }

    pub fn set_private_data(
        &mut self,
        graphics: &Graphics,
        surface: Handle,
        key: [u8; 16],
        value: PrivateData,
        volatile: bool,
    ) -> Result<()> {
        let revision = self.current_revision(graphics, surface)?;
        if let PrivateData::GuestInterface(reference) = &value {
            if *reference == surface || self.reaches(*reference, surface) {
                return Err(Error::InvalidParams);
            }
            self.retain(*reference)?;
        }
        let old = self.surface_mut(surface)?.private.insert(
            key,
            PrivateEntry {
                value,
                volatile,
                revision,
            },
        );
        self.release_private(old)
    }

    pub fn get_private_data(
        &mut self,
        graphics: &Graphics,
        surface: Handle,
        key: [u8; 16],
        capacity: usize,
    ) -> Result<PrivateData> {
        let required = self.private_data_size(graphics, surface, key)?;
        if capacity < required {
            return Err(Error::MoreData);
        }
        let value = self
            .surface(surface)?
            .private
            .get(&key)
            .ok_or(Error::NotFound)?
            .value
            .clone();
        if let PrivateData::GuestInterface(handle) = value {
            self.retain(handle)?;
        }
        Ok(value)
    }

    pub fn private_data_size(
        &self,
        graphics: &Graphics,
        surface: Handle,
        key: [u8; 16],
    ) -> Result<usize> {
        let revision = self.current_revision(graphics, surface)?;
        let entry = self
            .surface(surface)?
            .private
            .get(&key)
            .ok_or(Error::NotFound)?;
        if entry.volatile && entry.revision != revision {
            return Err(Error::Expired);
        }
        Ok(match &entry.value {
            PrivateData::GuestInterface(_) => 8,
            PrivateData::Bytes(bytes) => bytes.len(),
        })
    }

    pub fn free_private_data(&mut self, surface: Handle, key: [u8; 16]) -> Result<()> {
        let entry = self
            .surface_mut(surface)?
            .private
            .remove(&key)
            .ok_or(Error::NotFound)?;
        self.release_private(Some(entry))
    }

    fn release_private(&mut self, entry: Option<PrivateEntry>) -> Result<()> {
        if let Some(PrivateEntry {
            value: PrivateData::GuestInterface(handle),
            ..
        }) = entry
        {
            self.release(handle)?;
        }
        Ok(())
    }

    pub fn uniqueness(&mut self, graphics: &Graphics, handle: Handle) -> Result<u32> {
        let revision = self.current_revision(graphics, handle)?;
        let surface = self.surface_mut(handle)?;
        if revision != surface.uniqueness_revision {
            surface.uniqueness_revision = revision;
            surface.changed();
        }
        Ok(surface.uniqueness)
    }

    pub fn change_uniqueness(&mut self, handle: Handle) -> Result<()> {
        self.surface_mut(handle)?.changed();
        Ok(())
    }
}

fn clip_region(rects: Vec<Rect>) -> Vec<Rect> {
    let mut region = Vec::new();
    for rect in rects {
        let mut uncovered = vec![rect];
        for occupied in &region {
            uncovered = uncovered
                .into_iter()
                .flat_map(|piece| subtract_rect(piece, *occupied))
                .flatten()
                .collect();
            if uncovered.is_empty() {
                break;
            }
        }
        region.extend(uncovered);
    }
    region.sort_unstable_by_key(|r| (r.top, r.left, r.bottom, r.right));
    region
}

fn subtract_rect(rect: Rect, occupied: Rect) -> [Option<Rect>; 4] {
    let Some(shared) = rect.intersect(occupied) else {
        return [Some(rect), None, None, None];
    };
    [
        Rect::new(rect.left, rect.top, rect.right, shared.top),
        Rect::new(rect.left, shared.bottom, rect.right, rect.bottom),
        Rect::new(rect.left, shared.top, shared.left, shared.bottom),
        Rect::new(shared.right, shared.top, rect.right, shared.bottom),
    ]
    .map(|r| (!r.is_empty()).then_some(r))
}
