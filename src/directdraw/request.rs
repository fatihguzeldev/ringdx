use super::*;
use crate::graphics::PixelData;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum DirectDrawRequest {
    CreateFactory {
        version: Version,
        #[serde(default = "initialized")]
        initialized: bool,
        #[serde(default)]
        aggregate: bool,
        adapter: Option<[u8; 16]>,
    },
    EnumerateAdapters {
        #[serde(default)]
        flags: u32,
    },
    ConfigureModes {
        modes: Vec<DisplayMode>,
        initial_mode: DisplayMode,
    },
    Retain {
        handle: Handle,
    },
    Release {
        handle: Handle,
    },
    QueryInterface {
        handle: Handle,
        interface: Interface,
    },
    Initialize {
        factory: Handle,
    },
    Identifier {
        factory: Handle,
        version: Version,
    },
    Capabilities {
        factory: Handle,
        version: Version,
    },
    FourCcCodes {
        factory: Handle,
    },
    Compact {
        factory: Handle,
    },
    SetCooperativeLevel {
        factory: Handle,
        window: Option<u64>,
        flags: u32,
    },
    SetActive {
        factory: Handle,
        active: bool,
    },
    TestCooperativeLevel {
        factory: Handle,
    },
    DisplayMode {
        factory: Handle,
    },
    DisplayModes {
        factory: Handle,
    },
    SetDisplayMode {
        factory: Handle,
        mode: DisplayMode,
        #[serde(default)]
        flags: u32,
        #[serde(default)]
        now_ns: u64,
    },
    RestoreDisplayMode {
        factory: Handle,
        #[serde(default)]
        now_ns: u64,
    },
    StartModeTest {
        factory: Handle,
        sizes: Vec<[u32; 2]>,
        #[serde(default)]
        now_ns: u64,
    },
    EvaluateMode {
        factory: Handle,
        verdict: ModeVerdict,
        #[serde(default)]
        now_ns: u64,
    },
    Scanline {
        factory: Handle,
        now_ns: u64,
    },
    VerticalBlankStatus {
        factory: Handle,
        now_ns: u64,
    },
    VerticalBlankDeadline {
        factory: Handle,
        now_ns: u64,
        event: BlankEvent,
    },
    MonitorFrequency {
        factory: Handle,
    },
    VideoMemory {
        factory: Handle,
        #[serde(default)]
        caps: u32,
    },
    CreateSurface {
        factory: Handle,
        desc: SurfaceDesc,
        #[serde(default)]
        version: Option<Version>,
    },
    DescribeSurface {
        surface: Handle,
    },
    SurfaceHandles {
        factory: Handle,
        #[serde(default)]
        caps: u32,
    },
    DuplicateSurface {
        factory: Handle,
        source: Handle,
    },
    GetDirectDrawInterface {
        surface: Handle,
        version: Version,
    },
    SetSurfaceDesc {
        surface: Handle,
        desc: SurfaceDesc,
        data: Option<PixelData>,
    },
    IsLost {
        surface: Handle,
    },
    Restore {
        surface: Handle,
    },
    RestoreAll {
        factory: Handle,
    },
    LoseVideoSurfaces {
        factory: Handle,
    },
    AttachSurface {
        parent: Handle,
        child: Handle,
    },
    DetachSurface {
        parent: Handle,
        child: Handle,
    },
    AttachedSurface {
        surface: Handle,
        version: Version,
        caps: u32,
    },
    AttachedSurfaces {
        surface: Handle,
    },
    SetColorKey {
        surface: Handle,
        kind: ColorKeyKind,
        key: Option<ColorKey>,
    },
    ColorKey {
        surface: Handle,
        kind: ColorKeyKind,
    },
    SetPrivateData {
        surface: Handle,
        key: [u8; 16],
        value: PrivateData,
        #[serde(default)]
        volatile: bool,
    },
    PrivateDataSize {
        surface: Handle,
        key: [u8; 16],
    },
    PrivateData {
        surface: Handle,
        key: [u8; 16],
        capacity: usize,
    },
    FreePrivateData {
        surface: Handle,
        key: [u8; 16],
    },
    Uniqueness {
        surface: Handle,
    },
    ChangeUniqueness {
        surface: Handle,
    },
    PageLock {
        surface: Handle,
        #[serde(default)]
        flags: u32,
    },
    PageUnlock {
        surface: Handle,
        #[serde(default)]
        flags: u32,
    },
    Lock {
        surface: Handle,
        version: Version,
        rect: Option<Rect>,
        #[serde(default)]
        flags: u32,
    },
    Unlock {
        surface: Handle,
        version: Version,
        selector: UnlockSelector,
        data: Option<PixelData>,
    },
    GetDc {
        surface: Handle,
        dc: u64,
    },
    ReleaseDc {
        surface: Handle,
        dc: u64,
        data: Option<PixelData>,
    },
    SurfaceFromDc {
        factory: Handle,
        dc: u64,
        version: Version,
    },
    CreatePalette {
        bits: u8,
        entries: Vec<PaletteEntry>,
        #[serde(default)]
        alpha: bool,
    },
    PaletteEntries {
        palette: Handle,
        start: usize,
        count: usize,
    },
    SetPaletteEntries {
        palette: Handle,
        start: usize,
        entries: Vec<PaletteEntry>,
    },
    PaletteCaps {
        palette: Handle,
    },
    SetPalette {
        surface: Handle,
        palette: Option<Handle>,
    },
    GetPalette {
        surface: Handle,
    },
    CreateClipper,
    SetClipper {
        surface: Handle,
        clipper: Option<Handle>,
    },
    GetClipper {
        surface: Handle,
    },
    SetClipWindow {
        clipper: Handle,
        window: Option<u64>,
    },
    ClipWindow {
        clipper: Handle,
    },
    SetClipList {
        clipper: Handle,
        rects: Option<Vec<Rect>>,
    },
    UpdateWindowClipList {
        clipper: Handle,
        window: u64,
        rects: Vec<Rect>,
    },
    ClipList {
        clipper: Handle,
        intersect: Option<Rect>,
    },
    IsClipListChanged {
        clipper: Handle,
    },
    Blit {
        target: Handle,
        target_rect: Option<Rect>,
        source: Option<Handle>,
        source_rect: Option<Rect>,
        #[serde(default)]
        effects: BlitEffects,
    },
    BlitFast {
        target: Handle,
        x: i32,
        y: i32,
        source: Handle,
        source_rect: Option<Rect>,
        #[serde(default)]
        flags: u32,
    },
    BlitStatus {
        surface: Handle,
        #[serde(default)]
        can_start: bool,
    },
    Present {
        surface: Handle,
    },
    Flip {
        surface: Handle,
        version: Version,
        target: Option<Handle>,
        #[serde(default)]
        flags: u32,
    },
    FlipStatus {
        surface: Handle,
        #[serde(default)]
        can_start: bool,
    },
    GetGdiSurface {
        factory: Handle,
        version: Version,
    },
    FlipToGdiSurface {
        factory: Handle,
        version: Version,
    },
    UpdateOverlay {
        source: Handle,
        target: Option<Handle>,
        source_rect: Option<Rect>,
        target_rect: Option<Rect>,
        source_key: Option<ColorKey>,
        target_key: Option<ColorKey>,
        visible: bool,
    },
    OverlayPosition {
        source: Handle,
    },
    SetOverlayPosition {
        source: Handle,
        x: i32,
        y: i32,
    },
    UpdateOverlayOrder {
        source: Handle,
        position: OverlayOrder,
    },
    OverlayHandles {
        target: Handle,
        #[serde(default)]
        front_to_back: bool,
    },
    Priority {
        surface: Handle,
    },
    SetPriority {
        surface: Handle,
        value: u32,
    },
    Lod {
        surface: Handle,
    },
    SetLod {
        surface: Handle,
        value: u32,
    },
    Gamma {
        surface: Handle,
    },
    SetGamma {
        surface: Handle,
        entries: Vec<[u16; 3]>,
    },
    ColorControls {
        surface: Handle,
    },
    SetColorControls {
        surface: Handle,
        controls: ColorControls,
    },
    BlitBatch,
    AddOverlayDirtyRect,
    UpdateOverlayDisplay,
}

fn initialized() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum DirectDrawResponse {
    Ok,
    View(View),
    Handle(Handle),
    Handles(Vec<Handle>),
    U32(u32),
    U64(u64),
    OptionalU64(Option<u64>),
    Bool(bool),
    Identifier(DeviceIdentifier),
    Adapters(Vec<DeviceIdentifier>),
    Capabilities(Capabilities),
    DisplayMode(DisplayMode),
    DisplayModes(Vec<DisplayMode>),
    ModeProgress(ModeProgress),
    FourCcCodes(Vec<u32>),
    AvailableMemory(AvailableMemory),
    SurfaceDesc(SurfaceDesc),
    ColorKey(ColorKey),
    PrivateData(PrivateData),
    LockData(LockData),
    PaletteEntries(Vec<PaletteEntry>),
    PaletteCaps { bits: u32, alpha: bool },
    Rects(Vec<Rect>),
    Position([i32; 2]),
    Gamma(Vec<[u16; 3]>),
    ColorControls(ColorControls),
}

impl DirectDraw {
    pub fn call(
        &mut self,
        graphics: &mut Graphics,
        request: DirectDrawRequest,
    ) -> std::result::Result<DirectDrawResponse, CallError> {
        use DirectDrawRequest as Req;
        use DirectDrawResponse as Resp;
        macro_rules! done {
            ($call:expr) => {{
                $call?;
                Resp::Ok
            }};
        }
        let reply = match request {
            Req::CreateFactory {
                version,
                initialized,
                aggregate,
                adapter,
            } => Resp::View(self.create_factory_for_adapter(
                version,
                initialized,
                aggregate,
                adapter,
            )?),
            Req::EnumerateAdapters { flags } => Resp::Adapters(self.enumerate_adapters(flags)?),
            Req::ConfigureModes {
                modes,
                initial_mode,
            } => done!(self.configure_modes(modes, initial_mode)),
            Req::Retain { handle } => Resp::U32(self.retain(handle)?),
            Req::Release { handle } => Resp::U32(self.release(handle)?),
            Req::QueryInterface { handle, interface } => {
                Resp::View(self.query_interface(handle, interface)?)
            }
            Req::Initialize { factory } => done!(self.initialize(factory)),
            Req::Identifier { factory, version } => {
                Resp::Identifier(self.identifier(factory, version)?)
            }
            Req::Capabilities { factory, version } => {
                Resp::Capabilities(self.capabilities(factory, version)?)
            }
            Req::FourCcCodes { factory } => {
                self.ready_factory(factory)?;
                Resp::FourCcCodes(Vec::new())
            }
            Req::Compact { factory } => {
                self.ready_factory(factory)?;
                graphics.collect_garbage();
                Resp::Ok
            }
            Req::SetCooperativeLevel {
                factory,
                window,
                flags,
            } => done!(self.set_cooperative_level(factory, window, flags)),
            Req::SetActive { factory, active } => done!(self.set_active(factory, active)),
            Req::TestCooperativeLevel { factory } => done!(self.test_cooperative_level(factory)),
            Req::DisplayMode { factory } => Resp::DisplayMode(self.display_mode(factory)?),
            Req::DisplayModes { factory } => {
                Resp::DisplayModes(self.display_modes(factory)?.to_vec())
            }
            Req::SetDisplayMode {
                factory,
                mode,
                flags,
                now_ns,
            } => done!(self.set_display_mode(graphics, factory, mode, flags, now_ns)),
            Req::RestoreDisplayMode { factory, now_ns } => {
                done!(self.restore_display_mode(graphics, factory, now_ns))
            }
            Req::StartModeTest {
                factory,
                sizes,
                now_ns,
            } => Resp::DisplayMode(self.start_mode_test(factory, &sizes, now_ns)?),
            Req::EvaluateMode {
                factory,
                verdict,
                now_ns,
            } => Resp::ModeProgress(self.evaluate_mode(factory, verdict, now_ns)?),
            Req::Scanline { factory, now_ns } => Resp::U32(self.scanline(factory, now_ns)?),
            Req::VerticalBlankStatus { factory, now_ns } => {
                Resp::Bool(self.scanline_state(factory, now_ns)?.in_vertical_blank)
            }
            Req::VerticalBlankDeadline {
                factory,
                now_ns,
                event,
            } => Resp::U64(self.vertical_blank_deadline(factory, now_ns, event)?),
            Req::MonitorFrequency { factory } => Resp::U32(self.display_mode(factory)?.refresh_hz),
            Req::VideoMemory { factory, caps } => {
                Resp::AvailableMemory(self.video_memory(graphics, factory, caps)?)
            }
            Req::CreateSurface {
                factory,
                desc,
                version,
            } => {
                let version = version
                    .unwrap_or(self.ready_factory(factory)?.requested)
                    .factory_surface_version();
                Resp::View(surface_view(
                    self.create_surface(graphics, factory, desc)?,
                    version,
                ))
            }
            Req::DescribeSurface { surface } => Resp::SurfaceDesc(self.describe_surface(surface)?),
            Req::SurfaceHandles { factory, caps } => {
                Resp::Handles(self.surface_handles(factory, caps)?)
            }
            Req::DuplicateSurface { factory, source } => {
                Resp::Handle(self.duplicate_surface(factory, source)?)
            }
            Req::GetDirectDrawInterface { surface, version } => {
                Resp::View(self.factory_for_surface(surface, version)?)
            }
            Req::SetSurfaceDesc {
                surface,
                desc,
                data,
            } => done!(self.set_surface_desc(graphics, surface, desc, data)),
            Req::IsLost { surface } => Resp::Bool(self.is_lost(surface)?),
            Req::Restore { surface } => done!(self.restore(graphics, surface)),
            Req::RestoreAll { factory } => done!(self.restore_all(graphics, factory)),
            Req::LoseVideoSurfaces { factory } => done!(self.lose_video_surfaces(factory)),
            Req::AttachSurface { parent, child } => done!(self.attach_surface(parent, child)),
            Req::DetachSurface { parent, child } => done!(self.detach_surface(parent, child)),
            Req::AttachedSurface {
                surface,
                version,
                caps,
            } => Resp::View(self.attached_surface(surface, caps, version)?),
            Req::AttachedSurfaces { surface } => Resp::Handles(self.attached_snapshot(surface)?),
            Req::SetColorKey { surface, kind, key } => {
                done!(self.set_color_key(surface, kind, key))
            }
            Req::ColorKey { surface, kind } => Resp::ColorKey(self.color_key(surface, kind)?),
            Req::SetPrivateData {
                surface,
                key,
                value,
                volatile,
            } => done!(self.set_private_data(graphics, surface, key, value, volatile)),
            Req::PrivateDataSize { surface, key } => Resp::U32(
                u32::try_from(self.private_data_size(graphics, surface, key)?)
                    .map_err(|_| Error::InvalidParams)?,
            ),
            Req::PrivateData {
                surface,
                key,
                capacity,
            } => Resp::PrivateData(self.get_private_data(graphics, surface, key, capacity)?),
            Req::FreePrivateData { surface, key } => done!(self.free_private_data(surface, key)),
            Req::Uniqueness { surface } => Resp::U32(self.uniqueness(graphics, surface)?),
            Req::ChangeUniqueness { surface } => done!(self.change_uniqueness(surface)),
            Req::PageLock { surface, flags } => done!(self.page_lock(surface, flags)),
            Req::PageUnlock { surface, flags } => done!(self.page_unlock(surface, flags)),
            Req::Lock {
                surface,
                version,
                rect,
                flags,
            } => {
                Resp::LockData(self.lock(graphics, surface_view(surface, version), rect, flags)?)
            }
            Req::Unlock {
                surface,
                version,
                selector,
                data,
            } => done!(self.unlock(graphics, surface_view(surface, version), selector, data)),
            Req::GetDc { surface, dc } => Resp::LockData(self.get_dc(graphics, surface, dc)?),
            Req::ReleaseDc { surface, dc, data } => {
                done!(self.release_dc(graphics, surface, dc, data))
            }
            Req::SurfaceFromDc {
                factory,
                dc,
                version,
            } => Resp::View(self.surface_from_dc(factory, dc, version)?),
            Req::CreatePalette {
                bits,
                entries,
                alpha,
            } => Resp::Handle(self.create_palette(bits, entries, alpha)?),
            Req::PaletteEntries {
                palette,
                start,
                count,
            } => Resp::PaletteEntries(self.palette_entries(palette, start, count)?.to_vec()),
            Req::SetPaletteEntries {
                palette,
                start,
                entries,
            } => done!(self.set_palette_entries(palette, start, &entries)),
            Req::PaletteCaps { palette } => {
                let (bits, alpha) = self.palette_caps(palette)?;
                Resp::PaletteCaps { bits, alpha }
            }
            Req::SetPalette { surface, palette } => done!(self.set_palette(surface, palette)),
            Req::GetPalette { surface } => Resp::Handle(self.get_palette(surface)?),
            Req::CreateClipper => Resp::Handle(self.create_clipper()),
            Req::SetClipper { surface, clipper } => done!(self.set_clipper(surface, clipper)),
            Req::GetClipper { surface } => Resp::Handle(self.get_clipper(surface)?),
            Req::SetClipWindow { clipper, window } => done!(self.set_clip_window(clipper, window)),
            Req::ClipWindow { clipper } => Resp::OptionalU64(self.clip_window(clipper)?),
            Req::SetClipList { clipper, rects } => done!(self.set_clip_list(clipper, rects)),
            Req::UpdateWindowClipList {
                clipper,
                window,
                rects,
            } => done!(self.update_window_clip_list(clipper, window, rects)),
            Req::ClipList { clipper, intersect } => {
                Resp::Rects(self.clip_list(clipper, intersect)?)
            }
            Req::IsClipListChanged { clipper } => Resp::Bool(self.is_clip_list_changed(clipper)?),
            Req::Blit {
                target,
                target_rect,
                source,
                source_rect,
                effects,
            } => done!(self.blit(graphics, target, target_rect, source, source_rect, effects)),
            Req::BlitFast {
                target,
                x,
                y,
                source,
                source_rect,
                flags,
            } => done!(self.blit_fast(graphics, target, x, y, source, source_rect, flags)),
            Req::BlitStatus { surface, can_start } => {
                done!(self.blit_status(graphics, surface, status(can_start)))
            }
            Req::Present { surface } => done!(self.present(graphics, surface)),
            Req::Flip {
                surface,
                version,
                target,
                flags,
            } => done!(self.flip(graphics, surface_view(surface, version), target, flags)),
            Req::FlipStatus { surface, can_start } => {
                done!(self.flip_status(graphics, surface, status(can_start)))
            }
            Req::GetGdiSurface { factory, version } => {
                Resp::View(self.get_gdi_surface(factory, version)?)
            }
            Req::FlipToGdiSurface { factory, version } => {
                done!(self.flip_to_gdi_surface(graphics, factory, version))
            }
            Req::UpdateOverlay {
                source,
                target,
                source_rect,
                target_rect,
                source_key,
                target_key,
                visible,
            } => done!(self.update_overlay(
                source,
                target,
                source_rect,
                target_rect,
                source_key,
                target_key,
                visible
            )),
            Req::OverlayPosition { source } => Resp::Position(self.overlay_position(source)?),
            Req::SetOverlayPosition { source, x, y } => {
                done!(self.set_overlay_position(source, x, y))
            }
            Req::UpdateOverlayOrder { source, position } => {
                done!(self.update_overlay_order(source, position))
            }
            Req::OverlayHandles {
                target,
                front_to_back,
            } => Resp::Handles(self.overlay_handles(target, front_to_back)?),
            Req::Priority { surface } => Resp::U32(self.priority(surface)?),
            Req::SetPriority { surface, value } => done!(self.set_priority(surface, value)),
            Req::Lod { surface } => Resp::U32(self.lod(surface)?),
            Req::SetLod { surface, value } => done!(self.set_lod(surface, value)),
            Req::Gamma { surface } => Resp::Gamma(self.view_gamma(surface)?),
            Req::SetGamma { surface, entries } => done!(self.set_gamma(surface, entries)),
            Req::ColorControls { surface } => Resp::ColorControls(self.color_controls(surface)?),
            Req::SetColorControls { surface, controls } => {
                done!(self.set_color_controls(surface, controls))
            }
            Req::BlitBatch | Req::AddOverlayDirtyRect | Req::UpdateOverlayDisplay => {
                return Err(Error::Unsupported.into());
            }
        };
        Ok(reply)
    }
}

fn surface_view(handle: Handle, version: Version) -> View {
    View {
        handle,
        interface: Interface::Surface(version),
    }
}

fn status(can_start: bool) -> WorkStatus {
    if can_start {
        WorkStatus::CanStart
    } else {
        WorkStatus::Done
    }
}
