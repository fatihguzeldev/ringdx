mod depth;
mod mono;

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};

use serde::{Deserialize, Serialize};

use crate::graphics::{Arena, GammaRamp, Graphics, PixelData, PixelFormat, Rect, TextureDesc};

use super::device::PresentOptions;
use super::resources::{BufferResource, ImageResource, ResourceKind};
use super::{BufferType, TextureRequest};
use super::{
    Error, Handle, ImageSpec, Pool, Presentation, Response, Result, Session, SwapEffect, Usage,
    Version,
};

pub const PRESENT_DO_NOT_WAIT: u32 = 0x01;
const PRESENT_LINEAR_CONTENT: u32 = 0x02;
const PRESENT_DO_NOT_FLIP: u32 = 0x04;
const PRESENT_FLIP_RESTART: u32 = 0x08;
pub(super) const PRESENT_FORCE_IMMEDIATE: u32 = 0x100;
const PRESENT_FLAGS: u32 = 0x1ff;

pub const S_RESIDENT_IN_SHARED_MEMORY: u32 = 0x0876_0876;
pub const S_PRESENT_MODE_CHANGED: u32 = 0x0876_0877;
pub const S_PRESENT_OCCLUDED: u32 = 0x0876_0878;

const PRESENT_STATISTICS_DISJOINT: Error = Error::Hresult(0x8876_0884);
const REFRESH_HZ: u32 = 60;
const MODE_SIZE: u32 = 24;
const FILTER_SIZE: u32 = 12;
const DEFAULT_FRAME_LATENCY: usize = 3;

pub(super) fn supports_a1(graphics: &Graphics, version: Version) -> bool {
    version.is_ex() && graphics.max_extent() >= 8192 && graphics.budget_bytes() >= 2048 * 8192 * 4
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ScanlineOrdering {
    #[default]
    Unknown,
    Progressive,
    Interlaced,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
pub struct DisplayModeEx {
    pub size: u32,
    pub width: u32,
    pub height: u32,
    pub refresh_hz: u32,
    pub format: PixelFormat,
    pub scanline_ordering: ScanlineOrdering,
}

impl DisplayModeEx {
    fn new(width: u32, height: u32, format: PixelFormat) -> Self {
        Self {
            size: MODE_SIZE,
            width,
            height,
            refresh_hz: REFRESH_HZ,
            format,
            scanline_ordering: ScanlineOrdering::Progressive,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
pub struct DisplayModeFilter {
    pub size: u32,
    pub format: PixelFormat,
    pub scanline_ordering: ScanlineOrdering,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ExImageFamily {
    Texture,
    CubeTexture,
    VolumeTexture { depth: u32 },
    RenderTarget,
    RenderTargetEx,
    DepthStencil,
    DepthStencilEx,
    OffscreenPlain,
    OffscreenPlainEx,
}

impl ExImageFamily {
    fn normalize(self, mut spec: ImageSpec) -> Result<ImageSpec> {
        match self {
            Self::Texture | Self::CubeTexture | Self::VolumeTexture { .. } => spec.surface = false,
            Self::RenderTarget | Self::RenderTargetEx => {
                spec.surface = true;
                spec.usage.0 |= Usage::RENDER_TARGET;
                if spec.pool != Pool::Default {
                    return Err(Error::INVALID_CALL);
                }
            }
            Self::DepthStencil | Self::DepthStencilEx => {
                spec.surface = true;
                spec.usage.0 |= Usage::DEPTH_STENCIL;
                if spec.pool != Pool::Default {
                    return Err(Error::INVALID_CALL);
                }
            }
            Self::OffscreenPlain | Self::OffscreenPlainEx => {
                spec.surface = true;
                spec.lockable = true;
                if spec
                    .usage
                    .has(Usage::RENDER_TARGET | Usage::DEPTH_STENCIL | Usage::DYNAMIC)
                {
                    return Err(Error::INVALID_CALL);
                }
            }
        }
        if spec.pool == Pool::Managed || spec.surface && spec.levels != 1 {
            return Err(Error::INVALID_CALL);
        }
        spec.usage.validate_image(spec.pool, spec.desc.format)?;
        Ok(spec)
    }
}

struct SharedImage {
    creator: Handle,
    family: ExImageFamily,
    spec: ImageSpec,
    image: ImageResource,
}

pub(super) struct SharedBuffer {
    pub(super) data: BufferResource,
    pub(super) creator: Handle,
    usage: Usage,
    views: u32,
    open: bool,
}

#[derive(Default)]
struct DeviceExtension {
    priority: i32,
    occluded: bool,
    mode_changed: bool,
}

#[derive(Default)]
pub(super) struct ExtensionState {
    devices: HashMap<Handle, DeviceExtension>,
    shares: Arena<SharedImage>,
    pub(super) buffers: Arena<SharedBuffer>,
    system_memory: Arena<ImageResource>,
}

impl ExtensionState {
    pub(super) fn release_buffer_view(&mut self, token: Handle) {
        if let Some(buffer) = self.buffers.get_mut(token.0) {
            buffer.views -= 1;
            if !buffer.open && buffer.views == 0 {
                self.buffers.remove(token.0);
            }
        }
    }

    pub(super) fn remove_device(&mut self, owner: Handle) {
        self.devices.remove(&owner);
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Interface9 {
    Unknown,
    Factory,
    FactoryEx,
    Device,
    DeviceEx,
    SwapChain,
    SwapChainEx,
    Other,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum D3d9ExRequest {
    QueryInterface {
        object: Handle,
        interface: Interface9,
    },
    GetSwapChain {
        device: Handle,
        index: u32,
    },
    CreateDeviceEx {
        factory: Handle,
        #[serde(flatten)]
        creation: super::CreationParameters,
        presentation: Presentation,
        #[serde(default)]
        fullscreen_mode: Option<DisplayModeEx>,
    },
    ResetEx {
        device: Handle,
        presentation: Presentation,
        #[serde(default)]
        fullscreen_mode: Option<DisplayModeEx>,
    },
    GetAdapterModeCountEx {
        factory: Handle,
        adapter: u32,
        filter: DisplayModeFilter,
    },
    EnumAdapterModesEx {
        factory: Handle,
        adapter: u32,
        filter: DisplayModeFilter,
        index: u32,
        size: u32,
    },
    GetAdapterDisplayModeEx {
        factory: Handle,
        adapter: u32,
        size: u32,
    },
    GetAdapterLuid {
        factory: Handle,
        adapter: u32,
    },
    GetDisplayModeEx {
        device: Handle,
        #[serde(default)]
        swap_chain: Option<Handle>,
        size: u32,
    },
    PresentEx {
        device: Handle,
        #[serde(default)]
        source: Option<Rect>,
        #[serde(default)]
        destination: Option<Rect>,
        #[serde(default)]
        dirty_rects: Option<Vec<Rect>>,
        #[serde(default)]
        window_override: Option<Handle>,
        #[serde(default)]
        flags: u32,
    },
    GetLastPresentCount {
        device: Handle,
        #[serde(default)]
        swap_chain: Option<Handle>,
    },
    GetPresentStats {
        device: Handle,
        #[serde(default)]
        swap_chain: Option<Handle>,
    },
    CheckDeviceState {
        device: Handle,
    },
    SetWindowState {
        device: Handle,
        occluded: bool,
        mode_changed: bool,
    },
    SetMaximumFrameLatency {
        device: Handle,
        frames: u32,
    },
    GetMaximumFrameLatency {
        device: Handle,
    },
    WaitForVBlank {
        device: Handle,
        #[serde(default)]
        swap_chain: Option<Handle>,
        now_ns: u64,
    },
    SetGpuThreadPriority {
        device: Handle,
        priority: i32,
    },
    GetGpuThreadPriority {
        device: Handle,
    },
    CreateImageEx {
        device: Handle,
        family: ExImageFamily,
        image: ImageSpec,
        #[serde(default)]
        shared: Option<Handle>,
    },
    CreateBufferEx {
        device: Handle,
        size: u32,
        buffer_type: BufferType,
        pool: Pool,
        #[serde(default)]
        usage: Usage,
        #[serde(default)]
        shared: Option<Handle>,
    },
    CloseSharedHandle {
        shared: Handle,
    },
    CreateSystemMemoryLease {
        device: Handle,
        desc: TextureDesc,
        pixels: PixelData,
    },
    ReadSystemMemoryLease {
        lease: Handle,
    },
    WriteSystemMemoryLease {
        lease: Handle,
        pixels: PixelData,
    },
    CloseSystemMemoryLease {
        lease: Handle,
    },
    CheckResourceResidency {
        device: Handle,
        resources: Vec<Handle>,
    },
    SetConvolutionMonoKernel {
        device: Handle,
        width: u32,
        height: u32,
        #[serde(default, deserialize_with = "null_weights")]
        rows: Vec<f32>,
        #[serde(default, deserialize_with = "null_weights")]
        columns: Vec<f32>,
    },
    ComposeRects {
        device: Handle,
        source: Handle,
        target: Handle,
        source_rects: Handle,
        destination_rects: Handle,
        count: u32,
        operation: u32,
        x_offset: i32,
        y_offset: i32,
    },
}

fn null_weights<'de, D: serde::Deserializer<'de>>(
    input: D,
) -> std::result::Result<Vec<f32>, D::Error> {
    Ok(Option::<Vec<f32>>::deserialize(input)?.unwrap_or_default())
}

impl D3d9ExRequest {
    pub(super) fn is_present(&self) -> bool {
        matches!(self, Self::PresentEx { .. })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum D3d9ExResponse {
    Hresult(u32),
    Count(u64),
    Priority(i32),
    Luid(u64),
    MemoryLease(Handle),
    Pixels(PixelData),
    Mode {
        mode: DisplayModeEx,
        rotation: u32,
    },
    Present {
        hresult: u32,
        count: u64,
    },
    Image {
        resource: Handle,
        shared: Option<Handle>,
    },
    Buffer {
        resource: Handle,
        shared: Option<Handle>,
    },
    Statistics {
        present_count: u32,
        present_refresh_count: u32,
        sync_refresh_count: u32,
        sync_qpc_time: u64,
        sync_gpu_time: u64,
    },
    WaitDeadlineNs(u64),
}

impl Session {
    pub(super) fn call_d3d9ex(
        &mut self,
        graphics: &mut Graphics,
        request: D3d9ExRequest,
        caller_thread: u32,
    ) -> Result<Response> {
        use D3d9ExRequest::*;
        let result = match request {
            QueryInterface { object, interface } => {
                if interface != Interface9::Unknown {
                    let (base, extended, version) =
                        if let Some(factory) = self.factories.get(object.0) {
                            (Interface9::Factory, Interface9::FactoryEx, factory.version)
                        } else if let Some(device) = self.devices.get(object.0) {
                            (Interface9::Device, Interface9::DeviceEx, device.version)
                        } else if let Some(resource) = self.resources.get(object.0) {
                            if !matches!(
                                resource.kind,
                                ResourceKind::SwapChain(_) | ResourceKind::ImplicitSwapChain
                            ) {
                                return Err(Error::NO_INTERFACE);
                            }
                            self.resource(object, resource.owner)?;
                            (
                                Interface9::SwapChain,
                                Interface9::SwapChainEx,
                                self.device(resource.owner)?.version,
                            )
                        } else {
                            return Err(if self.queries.query(object).is_ok() {
                                Error::NO_INTERFACE
                            } else {
                                Error::INVALID_CALL
                            });
                        };
                    if version == Version::D3d8
                        || (interface != base && !(interface == extended && version.is_ex()))
                    {
                        return Err(Error::NO_INTERFACE);
                    }
                }
                self.add_ref(object)?;
                return Ok(Response::Handle(object));
            }
            GetSwapChain { device, index } => {
                if index != 0 || self.device(device)?.version == Version::D3d8 {
                    return Err(Error::INVALID_CALL);
                }
                return Ok(Response::Handle(self.implicit_chain_handle(device)?));
            }
            CreateDeviceEx {
                factory,
                creation,
                presentation,
                fullscreen_mode,
            } => {
                self.ex_factory(factory, 0)?;
                validate_fullscreen(presentation, fullscreen_mode)?;
                return self
                    .create_device(graphics, factory, presentation, creation, caller_thread)
                    .map(Response::Handle);
            }
            ResetEx {
                device,
                presentation,
                fullscreen_mode,
            } => {
                self.require_ex(device)?;
                validate_fullscreen(presentation, fullscreen_mode)?;
                self.reset(graphics, device, presentation, true)?;
                if let Some(state) = self.ex.devices.get_mut(&device) {
                    state.mode_changed = false;
                }
                D3d9ExResponse::Hresult(0)
            }
            GetAdapterModeCountEx {
                factory,
                adapter,
                filter,
            } => {
                self.ex_factory(factory, adapter)?;
                D3d9ExResponse::Count(u64::from(adapter_filter(filter)?))
            }
            EnumAdapterModesEx {
                factory,
                adapter,
                filter,
                index,
                size,
            } => {
                self.ex_factory(factory, adapter)?;
                if size != MODE_SIZE || index != 0 || !adapter_filter(filter)? {
                    return Err(Error::INVALID_CALL);
                }
                mode_response(super::adapter_mode(graphics))
            }
            GetAdapterDisplayModeEx {
                factory,
                adapter,
                size,
            } => {
                self.ex_factory(factory, adapter)?;
                if size != MODE_SIZE {
                    return Err(Error::INVALID_CALL);
                }
                mode_response(self.display_mode(graphics))
            }
            GetAdapterLuid { factory, adapter } => {
                self.ex_factory(factory, adapter)?;
                D3d9ExResponse::Luid(crate::graphics::ADAPTER_LUID)
            }
            GetDisplayModeEx {
                device,
                swap_chain,
                size,
            } => {
                if size != MODE_SIZE {
                    return Err(Error::INVALID_CALL);
                }
                let presentation = self.ex_chain(device, swap_chain)?.presentation;
                if presentation.windowed {
                    mode_response(self.display_mode(graphics))
                } else {
                    D3d9ExResponse::Mode {
                        mode: DisplayModeEx::new(
                            presentation.width,
                            presentation.height,
                            presentation.format,
                        ),
                        rotation: 1,
                    }
                }
            }
            PresentEx {
                device,
                source,
                destination,
                dirty_rects,
                window_override,
                flags,
            } => {
                let current = self.require_ex(device)?;
                current.state.check()?;
                if current.scene {
                    return Err(Error::INVALID_CALL);
                }
                let presentation = current.presentation;
                let rotate = validate_present(
                    presentation,
                    source,
                    destination,
                    dirty_rects.as_deref(),
                    window_override,
                    flags,
                )?;
                let hresult = self.ex_status(device);
                let count = if hresult == 0 {
                    let linear_content = presentation.windowed
                        && presentation.format == PixelFormat::Xrgb8888
                        && flags & PRESENT_LINEAR_CONTENT != 0;
                    self.present_chain(
                        graphics,
                        device,
                        None,
                        PresentOptions {
                            source,
                            destination,
                            nonblocking: flags & PRESENT_DO_NOT_WAIT != 0,
                            rotate,
                            immediate: flags & PRESENT_FORCE_IMMEDIATE != 0,
                            linear_content,
                        },
                    )?
                } else {
                    current.chain.present_count
                };
                D3d9ExResponse::Present { hresult, count }
            }
            GetLastPresentCount { device, swap_chain } => {
                let chain = self.ex_chain(device, swap_chain)?;
                D3d9ExResponse::Count(chain.present_count)
            }
            GetPresentStats { device, swap_chain } => {
                let dev = self.require_ex(device)?;
                dev.state.check()?;
                let chain = self.ex_chain(device, swap_chain)?;
                if dev.creation.behavior_flags & super::adapter::ENABLE_PRESENT_STATS == 0
                    || !chain.presentation.windowed
                    || chain.presentation.swap_effect == SwapEffect::FlipEx
                {
                    return Err(PRESENT_STATISTICS_DISJOINT);
                }
                // The D3D9Ex windowed blit model defines a zeroed statistics structure.
                D3d9ExResponse::Statistics {
                    present_count: 0,
                    present_refresh_count: 0,
                    sync_refresh_count: 0,
                    sync_qpc_time: 0,
                    sync_gpu_time: 0,
                }
            }
            CheckDeviceState { device } => {
                self.require_ex(device)?.state.check()?;
                D3d9ExResponse::Hresult(self.ex_status(device))
            }
            SetWindowState {
                device,
                occluded,
                mode_changed,
            } => {
                self.require_ex(device)?;
                let state = self.ex.devices.entry(device).or_default();
                state.occluded = occluded;
                state.mode_changed = mode_changed;
                D3d9ExResponse::Hresult(0)
            }
            SetMaximumFrameLatency { device, frames } => {
                self.require_ex(device)?.state.check()?;
                let latency = match frames {
                    0 => DEFAULT_FRAME_LATENCY,
                    1..=20 => frames as usize,
                    _ => return Err(Error::INVALID_CALL),
                };
                self.device_mut(device)?.maximum_frame_latency = latency;
                D3d9ExResponse::Hresult(0)
            }
            GetMaximumFrameLatency { device } => {
                let current = self.require_ex(device)?;
                current.state.check()?;
                D3d9ExResponse::Count(current.maximum_frame_latency as u64)
            }
            WaitForVBlank {
                device,
                swap_chain,
                now_ns,
            } => {
                self.ex_chain(device, swap_chain)?;
                self.require_ex(device)?.state.check()?;
                D3d9ExResponse::WaitDeadlineNs(super::vblank_deadline(now_ns))
            }
            SetGpuThreadPriority { device, priority } => {
                self.require_ex(device)?.state.check()?;
                if !(-7..=7).contains(&priority) {
                    return Err(Error::INVALID_CALL);
                }
                self.ex.devices.entry(device).or_default().priority = priority;
                D3d9ExResponse::Hresult(0)
            }
            GetGpuThreadPriority { device } => {
                self.require_ex(device)?.state.check()?;
                D3d9ExResponse::Priority(
                    self.ex
                        .devices
                        .get(&device)
                        .map_or(0, |state| state.priority),
                )
            }
            CreateImageEx {
                device,
                family,
                image,
                shared,
            } => {
                self.require_ex(device)?.state.check()?;
                self.create_image_ex(graphics, device, family, image, shared)?
            }
            CreateBufferEx {
                device,
                size,
                buffer_type,
                pool,
                usage,
                shared,
            } => {
                self.require_ex(device)?.state.check()?;
                self.create_buffer_ex(graphics, device, size, buffer_type, pool, usage, shared)?
            }
            CloseSharedHandle { shared } => {
                if let Some(buffer) = self.ex.buffers.get_mut(shared.0) {
                    if !buffer.open {
                        return Err(Error::INVALID_CALL);
                    }
                    buffer.open = false;
                    if buffer.views == 0 {
                        self.ex.buffers.remove(shared.0);
                    }
                } else {
                    self.ex.shares.remove(shared.0).ok_or(Error::INVALID_CALL)?;
                }
                D3d9ExResponse::Hresult(0)
            }
            CreateSystemMemoryLease {
                device,
                desc,
                pixels,
            } => {
                self.require_ex(device)?.state.check()?;
                if desc.format == PixelFormat::A1 && !supports_a1(graphics, Version::D3d9Ex) {
                    return Err(Error::NOT_AVAILABLE);
                }
                if desc.width == 0
                    || desc.height == 0
                    || desc.width > graphics.max_extent()
                    || desc.height > graphics.max_extent()
                    || desc.format.is_depth()
                {
                    return Err(Error::INVALID_CALL);
                }
                let memory = ImageResource::caller_memory(desc, pixels)?;
                D3d9ExResponse::MemoryLease(Handle(self.ex.system_memory.insert(memory)))
            }
            ReadSystemMemoryLease { lease } => {
                let span = self
                    .ex
                    .system_memory
                    .get(lease.0)
                    .ok_or(Error::INVALID_CALL)?;
                D3d9ExResponse::Pixels(span.level(0)?.borrow().read_caller_pixels()?)
            }
            WriteSystemMemoryLease { lease, pixels } => {
                let span = self
                    .ex
                    .system_memory
                    .get(lease.0)
                    .ok_or(Error::INVALID_CALL)?;
                span.level(0)?.borrow_mut().write_caller_pixels(pixels)?;
                D3d9ExResponse::Hresult(0)
            }
            CloseSystemMemoryLease { lease } => {
                self.ex
                    .system_memory
                    .remove(lease.0)
                    .ok_or(Error::INVALID_CALL)?;
                D3d9ExResponse::Hresult(0)
            }
            CheckResourceResidency { device, resources } => {
                self.require_ex(device)?.state.check()?;
                if resources.len() > u16::MAX as usize {
                    return Err(Error::INVALID_CALL);
                }
                let mut status = 0;
                for handle in resources {
                    let resource = self.resource(handle, device)?;
                    let resident = match &resource.kind {
                        ResourceKind::Image(image) => image
                            .levels
                            .iter()
                            .all(|level| level.borrow().gpu.is_some()),
                        ResourceKind::Buffer(buffer) => buffer.gpu.is_some(),
                        ResourceKind::SharedBuffer(_) => self.buffer(handle, device)?.gpu.is_some(),
                        _ => return Err(Error::INVALID_CALL),
                    };
                    if !resident {
                        status = S_RESIDENT_IN_SHARED_MEMORY;
                    }
                }
                D3d9ExResponse::Hresult(status)
            }
            SetConvolutionMonoKernel {
                device,
                width,
                height,
                rows,
                columns,
            } => {
                self.require_ex(device)?.state.check()?;
                if !(1..=7).contains(&width)
                    || !(1..=7).contains(&height)
                    || !rows.is_empty()
                    || !columns.is_empty()
                {
                    return Err(Error::INVALID_CALL);
                }
                self.device_mut(device)?.bindings.mono_kernel = [width as u8, height as u8];
                D3d9ExResponse::Hresult(0)
            }
            ComposeRects {
                device,
                source,
                target,
                source_rects,
                destination_rects,
                count,
                operation,
                x_offset,
                y_offset,
            } => {
                self.require_ex(device)?.state.check()?;
                self.compose_rects(
                    graphics,
                    device,
                    source,
                    target,
                    source_rects,
                    destination_rects,
                    count,
                    operation,
                    (x_offset, y_offset),
                )?;
                D3d9ExResponse::Hresult(0)
            }
        };
        Ok(Response::D3d9Ex(result))
    }

    pub(super) fn discard_hung_device_storage(&mut self, graphics: &mut Graphics, owner: Handle) {
        let mut cleared = HashSet::new();
        let mut discard_image = |image: &ImageResource| {
            for level in &image.levels {
                if let Some(texture) = &level.borrow().gpu
                    && cleared.insert(texture.id())
                {
                    graphics.discard_texture_contents(texture);
                }
            }
        };
        let objects: Vec<_> = self
            .resources
            .iter()
            .filter(|(_, r)| r.owner == owner && r.pool == Pool::Default)
            .map(|(id, _)| id)
            .collect();
        let mut shared = HashSet::new();
        for id in objects {
            match &mut self.resources.get_mut(id).expect("device resource").kind {
                ResourceKind::Image(image) => discard_image(image),
                ResourceKind::Buffer(buffer) => buffer.discard_contents(),
                ResourceKind::SharedBuffer(token) => {
                    shared.insert(*token);
                }
                _ => {}
            }
        }
        for (_, entry) in self.ex.shares.iter().filter(|(_, e)| e.creator == owner) {
            discard_image(&entry.image);
        }
        shared.extend(
            self.ex
                .buffers
                .iter()
                .filter(|(_, e)| e.creator == owner)
                .map(|(id, _)| Handle(id)),
        );
        for handle in shared {
            self.ex
                .buffers
                .get_mut(handle.0)
                .expect("shared buffer")
                .data
                .discard_contents();
        }
    }

    fn require_ex(&self, owner: Handle) -> Result<&super::device::Device> {
        let device = self.device(owner)?;
        if device.version != Version::D3d9Ex {
            return Err(Error::INVALID_CALL);
        }
        Ok(device)
    }

    fn ex_factory(&self, factory: Handle, adapter: u32) -> Result<()> {
        if adapter != 0 || self.factory_version(factory)? != Version::D3d9Ex {
            return Err(Error::INVALID_CALL);
        }
        Ok(())
    }

    fn ex_chain(&self, owner: Handle, chain: Option<Handle>) -> Result<&super::device::SwapChain> {
        self.require_ex(owner)?;
        self.swap_chain(owner, chain)
    }

    fn ex_status(&self, device: Handle) -> u32 {
        match self.ex.devices.get(&device) {
            Some(state) if state.mode_changed => S_PRESENT_MODE_CHANGED,
            Some(state) if state.occluded => S_PRESENT_OCCLUDED,
            _ => 0,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn create_buffer_ex(
        &mut self,
        graphics: &mut Graphics,
        owner: Handle,
        size: u32,
        kind: BufferType,
        pool: Pool,
        usage: Usage,
        shared: Option<Handle>,
    ) -> Result<D3d9ExResponse> {
        let Some(token) = shared else {
            let resource = self.create_buffer(graphics, owner, size, kind, pool, usage)?;
            return Ok(D3d9ExResponse::Buffer {
                resource,
                shared: None,
            });
        };
        if pool != Pool::Default {
            return Err(Error::INVALID_CALL);
        }
        let shared = if token == Handle(0) {
            let data = self.allocate_buffer(graphics, owner, size, kind, pool, usage)?;
            Handle(self.ex.buffers.insert(SharedBuffer {
                data,
                creator: owner,
                usage,
                views: 1,
                open: true,
            }))
        } else {
            let entry = self
                .ex
                .buffers
                .get_mut(token.0)
                .ok_or(Error::INVALID_CALL)?;
            if !entry.open
                || entry.data.size != size
                || entry.data.buffer_type != kind
                || entry.usage != usage
            {
                return Err(Error::INVALID_CALL);
            }
            entry.views = entry
                .views
                .checked_add(1)
                .ok_or(Error::OUT_OF_VIDEO_MEMORY)?;
            token
        };
        let resource = self.add_resource(
            owner,
            pool,
            usage,
            ResourceKind::SharedBuffer(shared),
            false,
        )?;
        Ok(D3d9ExResponse::Buffer {
            resource,
            shared: Some(shared),
        })
    }

    fn create_image_ex(
        &mut self,
        graphics: &mut Graphics,
        owner: Handle,
        family: ExImageFamily,
        image: ImageSpec,
        shared: Option<Handle>,
    ) -> Result<D3d9ExResponse> {
        let mut spec = family.normalize(image)?;
        if spec.desc.format == PixelFormat::A1 && !supports_a1(graphics, Version::D3d9Ex) {
            return Err(Error::NOT_AVAILABLE);
        }
        if spec.sample_count == 0 {
            spec.sample_count = 1;
        }
        if let Some(lease) = shared.filter(|_| spec.pool == Pool::SystemMem) {
            if family != ExImageFamily::Texture
                || spec.levels != 1
                || spec.usage != Usage::default()
            {
                return Err(Error::INVALID_CALL);
            }
            let stored = self
                .ex
                .system_memory
                .get(lease.0)
                .ok_or(Error::INVALID_CALL)?;
            if stored.level(0)?.borrow().desc != spec.desc {
                return Err(Error::INVALID_CALL);
            }
            let resource = self.share_image(owner, stored.clone(), spec.pool, spec.usage)?;
            return Ok(D3d9ExResponse::Image { resource, shared });
        }
        if shared.is_some()
            && (spec.pool != Pool::Default
                || spec.sample_count > 1
                || spec.sample_quality != 0
                || spec.desc.format.is_lockable_plane())
        {
            return Err(Error::INVALID_CALL);
        }
        if spec.levels == 0 {
            let depth = match family {
                ExImageFamily::VolumeTexture { depth } => depth,
                _ => 1,
            };
            spec.levels = u32::BITS
                - spec
                    .desc
                    .width
                    .max(spec.desc.height)
                    .max(depth)
                    .leading_zeros();
        }
        let resource = match shared {
            None | Some(Handle(0)) => {
                let shaped = match family {
                    ExImageFamily::CubeTexture => Some(TextureRequest::CreateCube { spec }),
                    ExImageFamily::VolumeTexture { depth } => {
                        Some(TextureRequest::CreateVolume { spec, depth })
                    }
                    _ => None,
                };
                if let Some(request) = shaped {
                    let Response::Handle(handle) =
                        self.texture_request(graphics, owner, request)?
                    else {
                        unreachable!()
                    };
                    handle
                } else {
                    self.create_image(graphics, owner, spec)?
                }
            }
            Some(token) => {
                let stored = self.ex.shares.get(token.0).ok_or(Error::INVALID_CALL)?;
                if stored.family != family
                    || stored.spec.desc != spec.desc
                    || stored.spec.levels != spec.levels
                    || stored.spec.usage != spec.usage
                    || stored.spec.lockable != spec.lockable
                {
                    return Err(Error::INVALID_CALL);
                }
                let mut view = stored.image.clone();
                view.lockable &= owner == stored.creator;
                self.share_image(owner, view, spec.pool, spec.usage)?
            }
        };
        let shared = if shared == Some(Handle(0)) {
            let image = self.image(resource, owner)?.clone();
            Some(Handle(self.ex.shares.insert(SharedImage {
                creator: owner,
                family,
                spec,
                image,
            })))
        } else {
            shared
        };
        Ok(D3d9ExResponse::Image { resource, shared })
    }
}

fn validate_fullscreen(presentation: Presentation, mode: Option<DisplayModeEx>) -> Result<()> {
    match (presentation.windowed, mode) {
        (true, None) => Ok(()),
        (false, Some(mode)) => {
            if mode.size != MODE_SIZE
                || (mode.width, mode.height, mode.format)
                    != (presentation.width, presentation.height, presentation.format)
            {
                return Err(Error::INVALID_CALL);
            }
            if mode.refresh_hz != 0
                && presentation.refresh_hz != 0
                && mode.refresh_hz != presentation.refresh_hz
            {
                return Err(Error::INVALID_CALL);
            }
            if !matches!(mode.refresh_hz, 0 | REFRESH_HZ)
                || mode.scanline_ordering == ScanlineOrdering::Interlaced
            {
                return Err(Error::NOT_AVAILABLE);
            }
            Ok(())
        }
        _ => Err(Error::INVALID_CALL),
    }
}

fn adapter_filter(filter: DisplayModeFilter) -> Result<bool> {
    if filter.size != FILTER_SIZE {
        return Err(Error::INVALID_CALL);
    }
    Ok(filter.format == PixelFormat::Xrgb8888
        && filter.scanline_ordering != ScanlineOrdering::Interlaced)
}

fn mode_response(mode: super::AdapterMode) -> D3d9ExResponse {
    D3d9ExResponse::Mode {
        mode: DisplayModeEx::new(mode.width, mode.height, mode.format),
        rotation: 1,
    }
}

fn validate_present(
    presentation: Presentation,
    source: Option<Rect>,
    destination: Option<Rect>,
    dirty_rects: Option<&[Rect]>,
    window_override: Option<Handle>,
    flags: u32,
) -> Result<bool> {
    let flip = presentation.swap_effect == SwapEffect::FlipEx;
    if flags & !PRESENT_FLAGS != 0
        || !presentation.swap_effect.copies()
            && (source.is_some() || destination.is_some() || dirty_rects.is_some())
        || flip && window_override.is_some()
        || !flip && flags & PRESENT_FORCE_IMMEDIATE != 0
        || flags & PRESENT_FLIP_RESTART != 0
        || presentation.windowed && !flip && flags & PRESENT_DO_NOT_FLIP != 0
    {
        return Err(Error::INVALID_CALL);
    }
    let viewport = Rect::new(0, 0, presentation.width as i32, presentation.height as i32);
    if source.is_some_and(|rect| !viewport.contains(rect))
        || destination.is_some_and(|rect| !viewport.contains(rect))
        || dirty_rects.is_some_and(|rects| rects.iter().any(|&rect| !viewport.contains(rect)))
    {
        return Err(Error::INVALID_CALL);
    }
    if window_override.is_some() && window_override != presentation.device_window
        || flags
            & !(PRESENT_DO_NOT_FLIP
                | PRESENT_DO_NOT_WAIT
                | PRESENT_LINEAR_CONTENT
                | PRESENT_FORCE_IMMEDIATE)
            != 0
    {
        return Err(Error::NOT_AVAILABLE);
    }
    Ok(flags & PRESENT_DO_NOT_FLIP == 0)
}

pub(super) fn linear_content_ramp() -> GammaRamp {
    static RAMP: OnceLock<GammaRamp> = OnceLock::new();
    Arc::clone(RAMP.get_or_init(|| {
        Arc::new(std::array::from_fn(|index| {
            let linear = index as f64 / 255.0;
            let value = if linear <= 0.0031308 {
                12.92 * linear
            } else {
                1.055 * linear.powf(1.0 / 2.4) - 0.055
            };
            [(value * f64::from(u16::MAX)).round() as u16; 3]
        }))
    }))
}
