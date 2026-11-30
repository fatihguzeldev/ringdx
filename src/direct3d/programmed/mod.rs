mod adapter;
mod backend;
mod color;
mod common;
mod d3d8;
mod d3d9;
mod d3d9ex;
mod device;
mod draw;
mod lighting;
mod patch;
mod process;
mod query;
mod render_state;
mod resources;
mod stages;
mod stateblock;

use serde::{Deserialize, Serialize};

use crate::direct3d::{Light, Material, Matrix};
use crate::graphics::{Arena, Graphics, PixelData, PixelFormat, Rect, Texture, TextureDesc};

pub use adapter::{AdapterIdentifier, AdapterRequest, CreationParameters};
pub use common::*;
pub use d3d8::{CopyRect, D3d8Request};
pub use d3d9::{
    D3d9Request, D3d9Response, STREAM_INDEXED_DATA, STREAM_INSTANCE_DATA, SurfacePoint,
};
pub use d3d9ex::{
    D3d9ExRequest, D3d9ExResponse, DisplayModeEx, DisplayModeFilter, ExImageFamily, Interface9,
    PRESENT_DO_NOT_WAIT, S_PRESENT_MODE_CHANGED, S_PRESENT_OCCLUDED, S_RESIDENT_IN_SHARED_MEMORY,
    ScanlineOrdering,
};
pub use device::{SamplerState, StreamSource};
pub use draw::{ConstantValues, IndexedDraw};
pub use patch::{RectPatchInfo, TriPatchInfo};
pub use query::{QueryData, QueryKind};
pub use resources::{
    Box3d, BoxLease, BufferLease, BufferType, CopyImage, ImageLease, ImageSpec, TextureRequest,
    VolumeDesc,
};

use device::{Device, Factory, PresentOptions};
use resources::{Resource, ResourceKind};

#[derive(Default)]
pub struct Session {
    fullscreen: Option<Handle>,
    domain: Option<u64>,
    occlusion_color_targets: Option<u32>,
    factories: Arena<Factory>,
    devices: Arena<Device>,
    resources: Arena<Resource>,
    lease_serial: u64,
    ex: d3d9ex::ExtensionState,
    queries: query::QueryStore,
    recordings: std::collections::HashMap<Handle, stateblock::StateBlock>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    Direct3dCreate9 {
        sdk_version: u32,
    },
    Direct3dCreate9Ex {
        sdk_version: u32,
    },
    Direct3dCreate8 {
        sdk_version: u32,
    },
    CreateFactory {
        version: Version,
    },
    AddRef {
        handle: Handle,
    },
    Release {
        handle: Handle,
    },
    AdapterCount {
        factory: Handle,
    },
    AdapterMode {
        factory: Handle,
        adapter: u32,
    },
    Caps {
        factory: Handle,
        adapter: u32,
    },
    /// A render-target usage check requires draw support. Packed 16-bit surfaces can be cleared and presented.
    CheckDeviceMultisampleType {
        factory: Handle,
        #[serde(default)]
        adapter: u32,
        format: PixelFormat,
        windowed: bool,
        sample_type: u32,
    },
    CheckFormat {
        factory: Handle,
        adapter: u32,
        format: PixelFormat,
        usage: Usage,
        pool: Pool,
    },
    Adapter {
        factory: Handle,
        #[serde(default)]
        adapter: u32,
        request: AdapterRequest,
    },
    GetCreationParameters {
        device: Handle,
    },
    GetSoftwareVertexProcessing {
        device: Handle,
    },
    SetSoftwareVertexProcessing {
        device: Handle,
        enabled: bool,
    },
    CreateDevice {
        factory: Handle,
        #[serde(flatten)]
        creation: CreationParameters,
        presentation: Presentation,
    },
    SetPaletteEntries {
        device: Handle,
        index: u32,
        entries: Vec<[u8; 4]>,
    },
    GetPaletteEntries {
        device: Handle,
        index: u32,
    },
    SetCurrentTexturePalette {
        device: Handle,
        index: u32,
    },
    GetCurrentTexturePalette {
        device: Handle,
    },
    SetGammaRamp {
        device: Handle,
        #[serde(default)]
        chain: Option<Handle>,
        #[serde(default)]
        flags: u32,
        entries: Vec<[u16; 3]>,
    },
    GetGammaRamp {
        device: Handle,
        #[serde(default)]
        chain: Option<Handle>,
    },
    DeviceStatus {
        device: Handle,
    },
    SetDeviceStatus {
        device: Handle,
        status: DeviceStatus,
    },
    Texture {
        device: Handle,
        request: TextureRequest,
    },
    CreateImage {
        device: Handle,
        spec: ImageSpec,
    },
    SurfaceLevel {
        device: Handle,
        texture: Handle,
        level: u32,
    },
    DescribeImage {
        device: Handle,
        image: Handle,
        #[serde(default)]
        level: u32,
    },
    CreateBuffer {
        device: Handle,
        size: u32,
        buffer_type: BufferType,
        pool: Pool,
        #[serde(default)]
        usage: Usage,
    },
    LockBuffer {
        device: Handle,
        buffer: Handle,
        #[serde(default)]
        offset: u32,
        #[serde(default)]
        size: u32,
        #[serde(default)]
        flags: LockFlags,
    },
    UnlockBuffer {
        device: Handle,
        buffer: Handle,
        token: u64,
        #[serde(with = "serde_bytes")]
        bytes: Vec<u8>,
    },
    LockImage {
        device: Handle,
        image: Handle,
        #[serde(default)]
        level: u32,
        rect: Option<Rect>,
        #[serde(default)]
        flags: LockFlags,
    },
    UnlockImage {
        device: Handle,
        image: Handle,
        #[serde(default)]
        level: u32,
        token: u64,
        pixels: Option<PixelData>,
    },
    CopyImage {
        device: Handle,
        #[serde(flatten)]
        copy: CopyImage,
    },
    UpdateTexture {
        device: Handle,
        source: Handle,
        target: Handle,
    },
    AvailableTextureMemory {
        device: Handle,
    },
    EvictManaged {
        device: Handle,
    },
    BeginScene {
        device: Handle,
    },
    EndScene {
        device: Handle,
    },
    Clear {
        device: Handle,
        #[serde(default)]
        rects: Vec<Rect>,
        color: Option<u32>,
        depth: Option<f32>,
        stencil: Option<u32>,
    },
    Draw {
        device: Handle,
        primitive: Primitive,
        #[serde(default)]
        start_vertex: u32,
        primitive_count: u32,
    },
    DrawIndexed {
        device: Handle,
        #[serde(flatten)]
        draw: IndexedDraw,
    },
    DrawRectPatch {
        device: Handle,
        handle: u32,
        segments: Option<[f32; 4]>,
        info: Option<RectPatchInfo>,
    },
    DrawTriPatch {
        device: Handle,
        handle: u32,
        segments: Option<[f32; 3]>,
        info: Option<TriPatchInfo>,
    },
    DeletePatch {
        device: Handle,
        handle: u32,
    },
    DrawUp {
        device: Handle,
        primitive: Primitive,
        primitive_count: u32,
        stride: u32,
        #[serde(with = "serde_bytes")]
        bytes: Vec<u8>,
    },
    DrawIndexedUp {
        device: Handle,
        primitive: Primitive,
        primitive_count: u32,
        stride: u32,
        #[serde(with = "serde_bytes")]
        vertices: Vec<u8>,
        #[serde(with = "serde_bytes")]
        indices: Vec<u8>,
        index_type: IndexType,
        min_vertex: u32,
        vertex_count: u32,
    },
    SetStreamSource {
        device: Handle,
        slot: u32,
        source: Option<StreamSource>,
    },
    GetStreamSource {
        device: Handle,
        slot: u32,
    },
    SetIndices {
        device: Handle,
        buffer: Option<Handle>,
        #[serde(default)]
        base_vertex: i32,
    },
    GetIndices {
        device: Handle,
    },
    SetTexture {
        device: Handle,
        slot: u32,
        texture: Option<Handle>,
    },
    GetTexture {
        device: Handle,
        slot: u32,
    },
    SetTextureStageState {
        device: Handle,
        stage: u32,
        state: u32,
        value: u32,
    },
    GetTextureStageState {
        device: Handle,
        stage: u32,
        state: u32,
    },
    SetSamplerState {
        device: Handle,
        slot: u32,
        sampler: SamplerState,
    },
    GetSamplerState {
        device: Handle,
        slot: u32,
    },
    SetRenderTarget {
        device: Handle,
        #[serde(default)]
        slot: u32,
        target: Option<Handle>,
    },
    GetRenderTarget {
        device: Handle,
        #[serde(default)]
        slot: u32,
    },
    SetDepthStencil {
        device: Handle,
        surface: Option<Handle>,
    },
    GetDepthStencil {
        device: Handle,
    },
    SetViewport {
        device: Handle,
        viewport: DeviceViewport,
    },
    GetViewport {
        device: Handle,
    },
    SetClipPlane {
        device: Handle,
        index: u32,
        equation: [f32; 4],
    },
    ValidateDevice {
        device: Handle,
    },
    GetClipPlane {
        device: Handle,
        index: u32,
    },
    SetMaterial {
        device: Handle,
        material: Material,
    },
    GetMaterial {
        device: Handle,
    },
    SetLight {
        device: Handle,
        index: u32,
        light: Light,
    },
    GetLight {
        device: Handle,
        index: u32,
    },
    LightEnable {
        device: Handle,
        index: u32,
        enable: bool,
    },
    GetLightEnable {
        device: Handle,
        index: u32,
    },
    SetTransform {
        device: Handle,
        state: u32,
        matrix: Matrix,
    },
    GetTransform {
        device: Handle,
        state: u32,
    },
    MultiplyTransform {
        device: Handle,
        state: u32,
        matrix: Matrix,
    },
    SetScissor {
        device: Handle,
        rect: Option<Rect>,
    },
    GetScissor {
        device: Handle,
    },
    SetRenderState {
        device: Handle,
        state: u32,
        value: u32,
    },
    GetRenderState {
        device: Handle,
        state: u32,
    },
    CreateDeclaration {
        device: Handle,
        #[serde(with = "serde_bytes")]
        bytes: Vec<u8>,
    },
    SetDeclaration {
        device: Handle,
        declaration: Handle,
    },
    GetDeclaration {
        device: Handle,
    },
    SetFvf {
        device: Handle,
        fvf: u32,
    },
    GetFvf {
        device: Handle,
    },
    CreateShader {
        device: Handle,
        #[serde(with = "serde_bytes")]
        bytes: Vec<u8>,
    },
    SetShader {
        device: Handle,
        #[serde(flatten)]
        stage: ShaderBinding,
    },
    GetShader {
        device: Handle,
        vertex: bool,
    },
    GetShaderBytes {
        device: Handle,
        shader: Handle,
    },
    GetDeclarationBytes {
        device: Handle,
        declaration: Handle,
    },
    SetConstants {
        device: Handle,
        vertex: bool,
        start: u32,
        values: ConstantValues,
    },
    GetConstants {
        device: Handle,
        vertex: bool,
        start: u32,
        count: u32,
        #[serde(default)]
        bank: ConstantKind,
    },
    BeginStateBlock {
        device: Handle,
    },
    EndStateBlock {
        device: Handle,
    },
    CreateStateBlock {
        device: Handle,
        scope: crate::direct3d::StateBlockKind,
    },
    RecaptureState {
        device: Handle,
        block: Handle,
    },
    CaptureState {
        device: Handle,
    },
    ApplyState {
        device: Handle,
        block: Handle,
    },
    BackBuffer {
        device: Handle,
        #[serde(default)]
        chain: Option<Handle>,
        #[serde(default)]
        index: u32,
    },
    CreateAdditionalSwapChain {
        device: Handle,
        presentation: Presentation,
    },
    Present {
        device: Handle,
        #[serde(default)]
        chain: Option<Handle>,
        source: Option<Rect>,
        destination: Option<Rect>,
        #[serde(default)]
        nonblocking: bool,
    },
    PresentCount {
        device: Handle,
    },
    Reset {
        device: Handle,
        presentation: Presentation,
    },
    RasterStatus {
        device: Handle,
        now_ns: u64,
    },
    D3d8 {
        request: D3d8Request,
    },
    D3d9 {
        request: D3d9Request,
    },
    D3d9Ex {
        request: D3d9ExRequest,
    },
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct ShaderBinding {
    pub vertex: bool,
    pub shader: Option<Handle>,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConstantKind {
    #[default]
    Float,
    Integer,
    Boolean,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct Caps {
    pub max_extent: u32,
    pub max_streams: u32,
    pub max_render_targets: u32,
    pub max_occlusion_render_targets: u32,
    pub post_blend_srgb_convert: bool,
    pub alpha_palette: bool,
    pub max_user_clip_planes: u32,
    pub max_point_size: f32,
    pub max_vertex_constants: u32,
    pub vertex_shader_version: u32,
    pub pixel_shader_version: u32,
    pub event_queries: bool,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct AdapterMode {
    pub width: u32,
    pub height: u32,
    pub refresh_hz: u32,
    pub format: PixelFormat,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct RasterStatus {
    pub in_vblank: bool,
    pub scanline: u32,
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum Response {
    Unit,
    DeviceInfo {
        hresult: u32,
        #[serde(with = "serde_bytes")]
        bytes: Vec<u8>,
    },
    Handle(Handle),
    OptionalHandle(Option<Handle>),
    Number(u32),
    Counter(u64),
    Bool(bool),
    Caps(Caps),
    Mode(AdapterMode),
    AdapterIdentifier(AdapterIdentifier),
    CreationParameters(CreationParameters),
    Status(DeviceStatus),
    Image(TextureDesc),
    BufferLease(BufferLease),
    ImageLease(ImageLease),
    BoxLease(BoxLease),
    Volume(VolumeDesc),
    Viewport(DeviceViewport),
    Transform(Matrix),
    Plane([f32; 4]),
    Light(Light),
    Material(Material),
    Scissor(Option<Rect>),
    Sampler(SamplerState),
    Stream(Option<StreamSource>),
    Palette(Vec<[u8; 4]>),
    GammaRamp(Vec<[u16; 3]>),
    Bytes(#[serde(with = "serde_bytes")] Vec<u8>),
    Constants(ConstantValues),
    Raster(RasterStatus),
    D3d9(D3d9Response),
    D3d9Ex(D3d9ExResponse),
}

impl Request {
    pub fn can_suspend(&self) -> bool {
        match self {
            Self::Texture {
                request: TextureRequest::LockBox { .. },
                ..
            }
            | Self::LockImage { .. }
            | Self::CopyImage { .. }
            | Self::Present { .. } => true,
            Self::D3d8 { request } => request.can_suspend(),
            Self::D3d9 { request } => request.can_suspend(),
            Self::D3d9Ex { request } => {
                request.is_present() || matches!(request, D3d9ExRequest::ComposeRects { .. })
            }
            _ => false,
        }
    }

    pub fn forces_immediate_present(&self) -> bool {
        matches!(self, Self::D3d9Ex { request: D3d9ExRequest::PresentEx { flags, .. } } if flags & d3d9ex::PRESENT_FORCE_IMMEDIATE != 0)
    }

    pub fn is_present(&self) -> bool {
        match self {
            Self::Present { .. } => true,
            Self::D3d9Ex { request } => request.is_present(),
            _ => false,
        }
    }
}

impl Session {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn queued_presents(&self, completed: u64) -> u64 {
        self.devices
            .iter()
            .map(|(_, device)| {
                device
                    .present_serials
                    .iter()
                    .filter(|serial| **serial > completed)
                    .count() as u64
            })
            .sum()
    }

    pub fn surface_texture(&self, owner: Handle, surface: Handle, level: u32) -> Result<Texture> {
        self.image(surface, owner)?.texture(level)
    }

    fn backend_lost(&mut self) {
        let devices: Vec<_> = self.devices.iter().map(|(id, _)| id).collect();
        for id in devices {
            if let Some(device) = self.devices.get_mut(id) {
                device.state = if device.version.is_ex() {
                    DeviceStatus::Removed
                } else {
                    DeviceStatus::Lost
                };
                device.scene = false;
            }
        }
    }

    pub fn call(&mut self, graphics: &mut Graphics, request: Request) -> Result<Response> {
        self.call_on_thread(graphics, 0, request)
    }

    pub fn call_on_thread(
        &mut self,
        graphics: &mut Graphics,
        caller_thread: u32,
        request: Request,
    ) -> Result<Response> {
        let domain = graphics.domain();
        if self.domain.is_some_and(|owner| owner != domain) {
            return Err(Error::INVALID_CALL);
        }
        use Request as Q;
        use Response as A;
        match &request {
            Q::Reset { device, .. }
            | Q::D3d9 {
                request: D3d9Request::TestCooperativeLevel { device },
            }
            | Q::D3d9Ex {
                request: D3d9ExRequest::ResetEx { device, .. },
            } if self.device(*device)?.creation_thread != caller_thread => {
                return Err(Error::INVALID_CALL);
            }
            _ => {}
        }
        macro_rules! done {
            ($call:expr) => {{
                $call?;
                A::Unit
            }};
        }
        if !self.recordings.is_empty()
            && let Some((owner, members)) = stateblock::members_written(&request)
            && self.recordings.contains_key(&owner)
        {
            return self.record_state(graphics, owner, members, request);
        }
        let response = match request {
            Q::GetPaletteEntries { device, index } => A::Palette(
                self.device(device)?
                    .palettes
                    .get(color::palette_index(index)?)
                    .to_vec(),
            ),
            Q::SetPaletteEntries {
                device,
                index,
                entries,
            } => done!(
                self.device_mut(device)?
                    .palettes
                    .set(color::palette_index(index)?, entries)
            ),
            Q::GetCurrentTexturePalette { device } => {
                A::Number(self.device(device)?.bindings.current_palette.into())
            }
            Q::SetCurrentTexturePalette { device, index } => {
                self.device_mut(device)?.bindings.current_palette = color::palette_index(index)?;
                A::Unit
            }
            Q::SetGammaRamp {
                device,
                chain,
                flags,
                entries,
            } => done!(self.set_gamma(device, chain, flags, entries)),
            Q::GetGammaRamp { device, chain } => {
                A::GammaRamp(self.swap_chain(device, chain)?.gamma.entries())
            }
            Q::CreateFactory { version } => A::Handle(self.create_factory(version, 4)),
            Q::Direct3dCreate9 { sdk_version } => A::OptionalHandle(
                (sdk_version == 32).then(|| self.create_factory(Version::D3d9, 4)),
            ),
            Q::Direct3dCreate9Ex { sdk_version } => {
                if sdk_version != 32 {
                    return Err(Error::NOT_AVAILABLE);
                }
                A::Handle(self.create_factory(Version::D3d9Ex, 4))
            }
            Q::Direct3dCreate8 { sdk_version } => {
                let minor = match sdk_version {
                    120 => 1,
                    220 => 4,
                    _ => return Err(Error::INVALID_CALL),
                };
                A::Handle(self.create_factory(Version::D3d8, minor))
            }
            Q::AddRef { handle } => A::Number(self.add_ref(handle)?),
            Q::Release { handle } => A::Number(self.release(handle)?),
            Q::AdapterCount { factory } => {
                self.factory_version(factory)?;
                A::Number(1)
            }
            Q::AdapterMode { factory, adapter } => {
                self.factory_version(factory)?;
                valid_adapter(adapter)?;
                A::Mode(self.display_mode(graphics))
            }
            Q::Caps { factory, adapter } => {
                let version = self.factory_version(factory)?;
                valid_adapter(adapter)?;
                A::Caps(Caps {
                    max_extent: graphics.max_extent(),
                    max_streams: device::STREAMS as u32,
                    max_render_targets: if version == Version::D3d8 {
                        1
                    } else {
                        device::TARGETS as u32
                    },
                    max_occlusion_render_targets: if version == Version::D3d8 {
                        0
                    } else {
                        self.occlusion_color_targets()
                    },
                    alpha_palette: true,
                    post_blend_srgb_convert: version != Version::D3d8,
                    max_user_clip_planes: 6,
                    max_point_size: crate::graphics::PointParameters::MAX_SIZE,
                    max_vertex_constants: if version == Version::D3d8 { 96 } else { 256 },
                    vertex_shader_version: 0xfffe_0101,
                    pixel_shader_version: 0xffff_0100
                        | u32::from(
                            self.factories
                                .get(factory.0)
                                .ok_or(Error::INVALID_CALL)?
                                .legacy_pixel_minor,
                        ),
                    event_queries: version != Version::D3d8,
                })
            }
            Q::CheckDeviceMultisampleType {
                factory,
                adapter,
                format,
                windowed: _,
                sample_type,
            } => {
                self.factory_version(factory)?;
                valid_adapter(adapter)?;
                let count = match sample_type {
                    0 => 1,
                    4 => 4,
                    _ => return Err(Error::NOT_AVAILABLE),
                };
                if !supports_samples(format, count) {
                    return Err(Error::NOT_AVAILABLE);
                }
                A::Number(1)
            }
            Q::CheckFormat {
                factory,
                adapter,
                format,
                usage,
                pool,
            } => {
                let version = self.factory_version(factory)?;
                valid_adapter(adapter)?;
                let srgb_query = Usage::QUERY_SRGB_READ | Usage::QUERY_SRGB_WRITE;
                let srgb_supported = !usage.has(srgb_query)
                    || version != Version::D3d8 && draw::program_color(format);
                let usage = Usage(usage.0 & !srgb_query);
                let available = srgb_supported
                    && (!format.is_lockable_plane() || version.is_ex())
                    && (format != PixelFormat::A1 || d3d9ex::supports_a1(graphics, version))
                    && usage.validate_image(pool, format).is_ok()
                    && !(version.is_ex() && pool == Pool::Managed)
                    && (!usage.has(Usage::RENDER_TARGET) || draw::program_color(format));
                A::Bool(available)
            }
            Q::Adapter {
                factory,
                adapter,
                request,
            } => self.adapter_request(graphics, factory, adapter, request)?,
            Q::GetCreationParameters { device } => {
                A::CreationParameters(self.device(device)?.creation)
            }
            Q::GetSoftwareVertexProcessing { device } => {
                A::Bool(self.device(device)?.software_processing)
            }
            Q::SetSoftwareVertexProcessing { device, enabled } => {
                done!(self.set_software_processing(device, enabled))
            }
            Q::CreateDevice {
                factory,
                creation,
                presentation,
            } => A::Handle(self.create_device(
                graphics,
                factory,
                presentation,
                creation,
                caller_thread,
            )?),
            Q::DeviceStatus { device } => A::Status(self.device(device)?.state),
            Q::SetDeviceStatus { device, status } => {
                let target = self.device_mut(device)?;
                if target.state == DeviceStatus::Removed
                    || status == DeviceStatus::Operational
                        && target.state != DeviceStatus::Operational
                    || matches!(status, DeviceStatus::Hung | DeviceStatus::Removed)
                        && !target.version.is_ex()
                {
                    return Err(Error::INVALID_CALL);
                }
                target.state = status;
                A::Unit
            }
            Q::Texture { device, request } => self.texture_request(graphics, device, request)?,
            Q::CreateImage { device, spec } => {
                A::Handle(self.create_image(graphics, device, spec)?)
            }
            Q::SurfaceLevel {
                device,
                texture,
                level,
            } => A::Handle(self.surface_level(device, texture, level)?),
            Q::DescribeImage {
                device,
                image,
                level,
            } => A::Image(self.image(image, device)?.level(level)?.borrow().desc),
            Q::CreateBuffer {
                device,
                size,
                buffer_type,
                pool,
                usage,
            } => A::Handle(self.create_buffer(graphics, device, size, buffer_type, pool, usage)?),
            Q::LockBuffer {
                device,
                buffer,
                offset,
                size,
                flags,
            } => A::BufferLease(self.lock_buffer(graphics, device, buffer, offset, size, flags)?),
            Q::UnlockBuffer {
                device,
                buffer,
                token,
                bytes,
            } => done!(self.unlock_buffer(graphics, device, buffer, token, bytes)),
            Q::LockImage {
                device,
                image,
                level,
                rect,
                flags,
            } => A::ImageLease(self.lock_image(graphics, device, image, level, rect, flags)?),
            Q::UnlockImage {
                device,
                image,
                level,
                token,
                pixels,
            } => done!(self.unlock_image(graphics, device, image, level, token, pixels)),
            Q::CopyImage { device, copy } => done!(self.copy_image(graphics, device, copy)),
            Q::UpdateTexture {
                device,
                source,
                target,
            } => done!(self.update_texture(graphics, device, source, target)),
            Q::AvailableTextureMemory { device } => {
                self.device(device)?;
                A::Number(
                    graphics
                        .budget_bytes()
                        .saturating_sub(graphics.allocated_bytes())
                        .min(u64::from(u32::MAX)) as u32,
                )
            }
            Q::EvictManaged { device } => done!(self.evict_managed(graphics, device)),
            Q::BeginScene { device } => {
                let device = self.device_mut(device)?;
                if device.scene {
                    return Err(Error::INVALID_CALL);
                }
                if device.version.is_ex() {
                    device.state.check()?;
                }
                device.scene = true;
                A::Unit
            }
            Q::EndScene { device } => {
                let device = self.device_mut(device)?;
                if !device.scene {
                    return Err(Error::INVALID_CALL);
                }
                device.scene = false;
                A::Unit
            }
            Q::Clear {
                device,
                rects,
                color,
                depth,
                stencil,
            } => done!(self.clear_device(graphics, device, rects, color, depth, stencil)),
            Q::Draw {
                device,
                primitive,
                start_vertex,
                primitive_count,
            } => done!(self.draw(
                graphics,
                device,
                primitive,
                start_vertex,
                primitive_count,
                None
            )),
            Q::DrawIndexed { device, draw } => done!(self.draw(
                graphics,
                device,
                draw.primitive,
                draw.start_index,
                draw.primitive_count,
                Some(draw)
            )),
            Q::DrawRectPatch {
                device,
                handle,
                segments,
                info,
            } => done!(self.draw_patch(
                graphics,
                device,
                handle,
                false,
                segments,
                info.map(patch::PatchInfo::Rect)
            )),
            Q::DrawTriPatch {
                device,
                handle,
                segments,
                info,
            } => done!(self.draw_patch(
                graphics,
                device,
                handle,
                true,
                segments.map(|[a, b, c]| [a, b, c, 1.]),
                info.map(patch::PatchInfo::Tri)
            )),
            Q::DeletePatch { device, handle } => {
                self.device_mut(device)?
                    .patches
                    .remove(&handle)
                    .ok_or(Error::INVALID_CALL)?;
                A::Unit
            }
            Q::DrawUp {
                device,
                primitive,
                primitive_count,
                stride,
                bytes,
            } => {
                done!(self.draw_up(
                    graphics,
                    device,
                    draw::UpDraw {
                        primitive,
                        primitive_count,
                        stride,
                        vertices: bytes,
                        indices: None
                    },
                ))
            }
            Q::DrawIndexedUp {
                device,
                primitive,
                primitive_count,
                stride,
                vertices,
                indices,
                index_type,
                min_vertex,
                vertex_count,
            } => {
                done!(self.draw_up(
                    graphics,
                    device,
                    draw::UpDraw {
                        primitive,
                        primitive_count,
                        stride,
                        vertices,
                        indices: Some(draw::UpIndices {
                            bytes: indices,
                            index_type,
                            min_vertex,
                            vertex_count
                        }),
                    },
                ))
            }
            Q::SetStreamSource {
                device,
                slot,
                source,
            } => done!(self.set_stream(device, slot, source)),
            Q::GetStreamSource { device, slot } => {
                let value = *self
                    .device(device)?
                    .bindings
                    .streams
                    .get(slot as usize)
                    .ok_or(Error::INVALID_CALL)?;
                if let Some(value) = value {
                    self.add_ref(value.buffer)?;
                }
                A::Stream(value)
            }
            Q::SetIndices {
                device,
                buffer,
                base_vertex,
            } => done!(self.set_indices(device, buffer, base_vertex)),
            Q::GetIndices { device } => {
                self.return_handle(self.device(device)?.bindings.indices)?
            }
            Q::SetTexture {
                device,
                slot,
                texture,
            } => done!(self.set_texture(device, slot, texture)),
            Q::GetTexture { device, slot } => {
                let slot = self.texture_slot(device, slot)?;
                self.return_handle(self.device(device)?.bindings.textures[slot])?
            }
            Q::SetTextureStageState {
                device,
                stage,
                state,
                value,
            } => {
                let dev = self.device_mut(device)?;
                done!(dev.bindings.set_stage(stage, state, value, dev.version))
            }
            Q::GetTextureStageState {
                device,
                stage,
                state,
            } => {
                let dev = self.device(device)?;
                A::Number(dev.bindings.stage_state(stage, state, dev.version)?)
            }
            Q::SetSamplerState {
                device,
                slot,
                sampler,
            } => {
                let slot = self.texture_slot(device, slot)?;
                if sampler.srgb_texture && self.device(device)?.version == Version::D3d8 {
                    return Err(Error::INVALID_CALL);
                }
                if sampler.convolution() && (!self.device(device)?.version.is_ex() || slot >= 16) {
                    return Err(Error::INVALID_CALL);
                }
                self.device_mut(device)?.bindings.samplers[slot] = sampler.validate()?;
                A::Unit
            }
            Q::GetSamplerState { device, slot } => {
                A::Sampler(self.device(device)?.bindings.samplers[self.texture_slot(device, slot)?])
            }
            Q::SetRenderTarget {
                device,
                slot,
                target,
            } => done!(self.set_target(device, slot, target)),
            Q::GetRenderTarget { device, slot } => {
                let target = *self
                    .device(device)?
                    .bindings
                    .targets
                    .get(slot as usize)
                    .ok_or(Error::INVALID_CALL)?;
                self.return_handle(target)?
            }
            Q::SetDepthStencil { device, surface } => done!(self.set_depth(device, surface)),
            Q::GetDepthStencil { device } => {
                self.return_handle(self.device(device)?.bindings.depth)?
            }
            Q::SetViewport { device, viewport } => {
                let size = self.target_extent(device)?;
                self.device_mut(device)?.bindings.viewport =
                    viewport.validate(size.width, size.height)?;
                A::Unit
            }
            Q::GetViewport { device } => A::Viewport(self.device(device)?.bindings.viewport),
            Q::SetClipPlane {
                device,
                index,
                equation,
            } => {
                if !equation.into_iter().all(f32::is_finite) {
                    return Err(Error::INVALID_CALL);
                }
                *self
                    .device_mut(device)?
                    .bindings
                    .clip_planes
                    .get_mut(index as usize)
                    .ok_or(Error::INVALID_CALL)? = equation;
                A::Unit
            }
            Q::ValidateDevice { device } => A::Number(self.validate_device(device)?),
            Q::GetClipPlane { device, index } => A::Plane(
                *self
                    .device(device)?
                    .bindings
                    .clip_planes
                    .get(index as usize)
                    .ok_or(Error::INVALID_CALL)?,
            ),
            Q::SetMaterial { device, material } => done!(
                self.device_mut(device)?
                    .bindings
                    .lighting
                    .set_material(material)
            ),
            Q::GetMaterial { device } => {
                A::Material(self.device(device)?.bindings.lighting.material)
            }
            Q::SetLight {
                device,
                index,
                light,
            } => done!(
                self.device_mut(device)?
                    .bindings
                    .lighting
                    .set_light(index, light)
            ),
            Q::GetLight { device, index } => {
                A::Light(self.device(device)?.bindings.lighting.light(index)?.0)
            }
            Q::LightEnable {
                device,
                index,
                enable,
            } => done!(
                self.device_mut(device)?
                    .bindings
                    .lighting
                    .enable(index, enable)
            ),
            Q::GetLightEnable { device, index } => {
                A::Bool(self.device(device)?.bindings.lighting.light(index)?.1)
            }
            Q::SetTransform {
                device,
                state,
                matrix,
            } => {
                let bindings = &mut self.device_mut(device)?.bindings;
                if (16..=23).contains(&state) {
                    return bindings
                        .stages
                        .set_matrix(state, matrix, false)
                        .map(|_| A::Unit);
                }
                bindings.transforms.set(state, matrix, false)?;
                bindings.lighting.transform(state, matrix);
                A::Unit
            }
            Q::GetTransform { device, state } => {
                let bindings = &self.device(device)?.bindings;
                A::Transform(if (16..=23).contains(&state) {
                    bindings.stages.get_matrix(state)
                } else {
                    bindings.transforms.get(state)?
                })
            }
            Q::MultiplyTransform {
                device,
                state,
                matrix,
            } => {
                let bindings = &mut self.device_mut(device)?.bindings;
                if (16..=23).contains(&state) {
                    return bindings
                        .stages
                        .set_matrix(state, matrix, true)
                        .map(|_| A::Unit);
                }
                bindings.transforms.set(state, matrix, true)?;
                bindings
                    .lighting
                    .transform(state, bindings.transforms.get(state)?);
                A::Unit
            }
            Q::SetScissor { device, rect } => {
                let descriptor = self.target_extent(device)?;
                if self.device(device)?.version == Version::D3d8
                    || rect.is_some_and(|rect| !descriptor.rect().contains(rect))
                {
                    return Err(Error::INVALID_CALL);
                }
                self.device_mut(device)?.bindings.scissor = rect;
                A::Unit
            }
            Q::GetScissor { device } => A::Scissor(self.device(device)?.bindings.scissor),
            Q::SetRenderState {
                device,
                state,
                value,
            } => {
                if state == 153 && self.device(device)?.version == Version::D3d8 {
                    done!(self.set_software_processing(device, value != 0))
                } else {
                    let d = self.device_mut(device)?;
                    done!(d.bindings.set_render_state(d.version, state, value))
                }
            }
            Q::GetRenderState { device, state } => {
                let d = self.device(device)?;
                if d.version == Version::D3d8 && matches!(state, 174 | 190..=194 | 206..=209)
                    || d.version != Version::D3d8 && state == 164
                {
                    return Err(Error::NOT_AVAILABLE);
                }
                A::Number(if state == 153 && d.version == Version::D3d8 {
                    u32::from(d.software_processing)
                } else {
                    d.bindings.render_state(state)?
                })
            }
            Q::CreateDeclaration { device, bytes } => {
                A::Handle(self.create_declaration(device, bytes)?)
            }
            Q::SetDeclaration {
                device,
                declaration,
            } => done!(self.set_declaration(device, declaration)),
            Q::GetDeclaration { device } => {
                self.return_handle(self.device(device)?.bindings.declaration)?
            }
            Q::SetFvf { device, fvf } => done!(self.set_fvf(device, fvf)),
            Q::GetFvf { device } => {
                A::Number(self.device(device)?.bindings.fvf.unwrap_or_default())
            }
            Q::CreateShader { device, bytes } => A::Handle(self.create_shader(device, bytes)?),
            Q::SetShader { device, stage } => {
                if self.device(device)?.version == Version::D3d8 {
                    return Err(Error::INVALID_CALL);
                }
                done!(self.set_shader(device, stage.vertex, stage.shader))
            }
            Q::GetShader { device, vertex } => {
                let bindings = &self.device(device)?.bindings;
                let handle = if vertex {
                    bindings.vertex_shader
                } else {
                    bindings.pixel_shader
                };
                self.return_handle(handle)?
            }
            Q::GetShaderBytes { device, shader } => {
                A::Bytes(self.shader(device, shader)?.bytes().to_vec())
            }
            Q::GetDeclarationBytes {
                device,
                declaration,
            } => A::Bytes(self.declaration(device, declaration)?.bytes().to_vec()),
            Q::SetConstants {
                device,
                vertex,
                start,
                values,
            } => done!(self.set_constants(device, vertex, start, values)),
            Q::GetConstants {
                device,
                vertex,
                start,
                count,
                bank,
            } => A::Constants(self.constants(device, vertex, start, count, bank)?),
            Q::BeginStateBlock { device } => done!(self.begin_state_block(device)),
            Q::EndStateBlock { device } => A::Handle(self.end_state_block(device)?),
            Q::CreateStateBlock { device, scope } => {
                A::Handle(self.create_state_block(device, scope)?)
            }
            Q::RecaptureState { device, block } => done!(self.recapture_state(device, block)),
            Q::CaptureState { device } => {
                A::Handle(self.create_state_block(device, crate::direct3d::StateBlockKind::All)?)
            }
            Q::ApplyState { device, block } => done!(self.apply_state(device, block)),
            Q::BackBuffer {
                device,
                chain,
                index,
            } => A::Handle(self.back_buffer(device, chain, index)?),
            Q::CreateAdditionalSwapChain {
                device,
                presentation,
            } => A::Handle(self.create_swap_chain(graphics, device, presentation)?),
            Q::Present {
                device,
                chain,
                source,
                destination,
                nonblocking,
            } => A::Counter(self.present_chain(
                graphics,
                device,
                chain,
                PresentOptions {
                    source,
                    destination,
                    nonblocking,
                    rotate: true,
                    immediate: false,
                    linear_content: false,
                },
            )?),
            Q::PresentCount { device } => A::Counter(self.device(device)?.present_count),
            Q::Reset {
                device,
                presentation,
            } => done!(self.reset(graphics, device, presentation, false)),
            Q::RasterStatus { device, now_ns } => A::Raster(raster_status(
                self.device(device)?.presentation.height,
                now_ns,
            )),
            Q::D3d8 { request } => self.call_d3d8(graphics, request)?,
            Q::D3d9 { request } => self.call_d3d9(graphics, request)?,
            Q::D3d9Ex { request } => self.call_d3d9ex(graphics, request, caller_thread)?,
        };
        self.domain = Some(domain);
        Ok(response)
    }

    fn return_handle(&mut self, handle: Option<Handle>) -> Result<Response> {
        if let Some(handle) = handle {
            self.add_ref(handle)?;
        }
        Ok(Response::OptionalHandle(handle))
    }

    fn next_lease(&mut self) -> Result<u64> {
        self.lease_serial = self
            .lease_serial
            .checked_add(1)
            .ok_or(Error::OUT_OF_VIDEO_MEMORY)?;
        Ok(self.lease_serial)
    }
}

fn valid_adapter(adapter: u32) -> Result<()> {
    if adapter == 0 {
        Ok(())
    } else {
        Err(Error::INVALID_CALL)
    }
}

fn adapter_mode(graphics: &Graphics) -> AdapterMode {
    AdapterMode {
        width: 640.min(graphics.max_extent()),
        height: 480.min(graphics.max_extent()),
        refresh_hz: 60,
        format: PixelFormat::Xrgb8888,
    }
}

const FRAME_NS: u64 = 1_000_000_000 / 60;
const VISIBLE_NS: u64 = FRAME_NS * 95 / 100;

pub(super) fn vblank_deadline(now_ns: u64) -> u64 {
    let phase = now_ns % FRAME_NS;
    let wait = if phase < VISIBLE_NS {
        VISIBLE_NS - phase
    } else {
        FRAME_NS - phase + VISIBLE_NS
    };
    now_ns.saturating_add(wait)
}

fn raster_status(height: u32, now_ns: u64) -> RasterStatus {
    let phase = now_ns % FRAME_NS;
    RasterStatus {
        in_vblank: phase >= VISIBLE_NS,
        scanline: if phase >= VISIBLE_NS {
            0
        } else {
            (phase * u64::from(height) / VISIBLE_NS) as u32
        },
    }
}
