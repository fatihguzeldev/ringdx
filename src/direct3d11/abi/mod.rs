use super::{
    Buffer, ClassInstance, ClassLinkage, CommandList, DeferredContext, Device, Error,
    ImmediateContext, Result, SharedTextures, Texture2D, TextureStorage, WeakNative, weak_native,
};
use crate::{
    dxgi,
    graphics::{PointerWidth, Renderer},
};
use std::{cell::RefCell, collections::HashMap, rc::Rc};

#[cfg(test)]
use super::creation::CreatedSwapChain;

mod adapter;
mod bindings;
mod canvas;
mod class_linkage;
mod core_adapter;
mod creation;
mod d3d10;
mod d3d12;
mod d3d9on12;
mod root_serialization;
pub use d3d9on12::D3d9Host;
mod dxgi_12_present;
mod dxgi_13;
mod dxgi_13_decode;
mod dxgi_capture;
mod dxgi_device2;
mod dxgi_resource12;
mod frame;
mod fullscreen;
mod interfaces;
mod invoke;
mod keyed;
mod mapped_transfer;
mod mapping;
mod memory;
mod monitor;
mod on12;
mod output_merger;
mod private_data;
mod queries;
mod revision1;
mod revision2;
mod revision2_tiles;
mod revision3;
mod revision4;
mod shaders;
mod sharing;
mod signatures;
mod states;
mod surface;
mod swap_chain;
mod textures;
mod tile_layout;
mod transfers;
mod uav;
mod video;

pub use frame::{
    Completion, DesktopAcquireFrame, DesktopAcquireReply, DeviceCallWait,
    DeviceCallWait as D3d10CallWait, DeviceReadyCall, DeviceReadyCall as D3d10ReadyCall, Export,
    FenceWaitFrame, Frame, KeyedAcquireFrame, ReturnValue,
};
pub use interfaces::{ContextMethod, DeviceMethod, Interface, SwapChainMethod};

const POINTER: Error = Error(0x8000_4003);
const NO_INTERFACE: Error = Error(0x8000_4002);
const NOT_IMPLEMENTED: Error = Error(0x8000_4001);

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct InterfaceRef {
    id: u64,
    interface: Interface,
}

impl InterfaceRef {
    pub fn interface(self) -> Interface {
        self.interface
    }
}

pub enum Value<'a> {
    Interface(Option<InterfaceRef>),
    Bytes(&'a [u8]),
}

pub struct Write<'a> {
    pub address: u64,
    pub value: Value<'a>,
}

/// A live guest DC. The host retires it when the lease is dropped.
pub trait DxgiDc {
    fn handle(&self) -> u64;

    /// Copy the final pixels into the pitched surface. Return `None` if damage is unknown.
    fn close(self: Box<Self>, pixels: &mut [u8]) -> Result<Option<crate::graphics::Rect>>;
}

/// The lease keeps this process address valid until its last retained map is dropped.
pub struct BufferMapping12 {
    pub address: u64,
    pub lease: Rc<dyn crate::direct3d::d3d12::BufferLease>,
}

/// A contiguous UTF-16 run within one locale from the host analysis source.
pub struct TextSpan {
    pub text: Vec<u16>,
    pub locale: String,
}

/// Attributes constant over the span supplied by the analysis source.
/// The host retains the optional substitution object through the sink call.
#[derive(Clone, Copy, Default)]
pub struct AnalysisAttributes {
    pub right_to_left: bool,
    pub stacked: bool,
    pub bidi_level: Option<u8>,
    pub substitution: Option<InterfaceRef>,
}

/// Values for one synchronous IDWriteTextAnalysisSink callback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextAnalysis<'a> {
    Script {
        script: u16,
        no_visual: bool,
    },
    Bidi {
        explicit: u8,
        resolved: u8,
    },
    NumberSubstitution(Option<InterfaceRef>),
    LineBreakpoints(&'a [u8]),
    Orientation {
        angle: u32,
        adjusted_level: u8,
        sideways: bool,
        right_to_left: bool,
    },
}

/// A retained application object. The host releases the reference on Drop.
pub trait DwriteObject {
    /// The optional download listener on a retained callback or context.
    fn download_completed(&self, _queue: InterfaceRef, _context: u64, _result: u32) {}

    /// The width, height and baseline from IDWriteInlineObject::GetMetrics.
    fn inline_metrics(&self) -> Result<[f32; 3]> {
        Err(NO_INTERFACE)
    }
    fn draw_inline(
        &self,
        _target: &mut crate::direct2d::RenderTarget,
        _origin: crate::direct2d::Point,
        _brush: &crate::direct2d::Brush,
        _effect: Option<u64>,
    ) -> crate::direct2d::Result<()> {
        Err(crate::direct2d::Error::UNSUPPORTED)
    }
}

pub use crate::directwrite::FontEvent as DwriteEvent;

/// The host resolves guest IStream pointers for the duration of one call.
/// Reads start at the current position and fail if more than `limit` bytes
/// remain. Writes must consume the whole slice or report the stream error.
pub trait D2dSvgStreams {
    fn read_svg(&mut self, stream: u64, limit: usize) -> Result<Vec<u8>>;
    fn write_svg(&mut self, stream: u64, xml: &[u8]) -> Result<()>;
}

/// The host owns the fixed-page document and resolves an optional guest
/// ticket stream only for the duration of AddPage.
pub trait D2dPrintTarget {
    fn add_page(
        &mut self,
        commands: &crate::direct2d::CommandList,
        size: [f32; 2],
        ticket: u64,
        tags: &mut [u64; 2],
    ) -> Result<()>;
    fn close(&mut self) -> Result<()>;
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct D2dPrintProperties {
    pub font_subset: u32,
    pub raster_dpi: f32,
    pub color_space: u32,
}

pub use d3d12::{ShaderCache, ShaderCacheRecord};

pub trait Host {
    /// Optional origin storage. The runtime never opens guest files or native
    /// driver cache sessions to implement these transactions.
    fn d3d12_shader_cache(&self) -> Option<&dyn ShaderCache> {
        None
    }

    /// Resolve an explicit URL under the host's origin and header policy.
    /// Return the same source for aliases authorized to share cached data.
    fn dwrite_remote_font(
        &mut self,
        _base: Option<&str>,
        _url: &str,
        _referrer: Option<&str>,
        _headers: Option<&str>,
    ) -> Result<Rc<crate::directwrite::RemoteFont>> {
        Err(crate::directwrite::Error::FILE_NOT_FOUND.into())
    }
    fn dwrite_download_event(&mut self) -> Result<Rc<dyn DwriteEvent>> {
        Err(NOT_IMPLEMENTED)
    }

    /// Open a local font through the virtual filesystem. The host owns path
    /// canonicalization, access and optional FILETIME validation.
    fn dwrite_local_file(
        &mut self,
        _path: &str,
        _time: Option<u64>,
    ) -> Result<crate::directwrite::FontFile> {
        Err(crate::directwrite::Error::FILE_NOT_FOUND.into())
    }
    /// Return the same retained object for every alias of a registered loader.
    fn dwrite_file_loader(
        &mut self,
        _address: u64,
    ) -> Result<Rc<dyn crate::directwrite::FileLoader>> {
        Err(POINTER)
    }
    fn dwrite_collection_loader(
        &mut self,
        _address: u64,
    ) -> Result<Rc<dyn crate::directwrite::CollectionLoader>> {
        Err(POINTER)
    }
    /// Publish one reference to the original application loader.
    fn dwrite_publish_file_loader(
        &mut self,
        _loader: &Rc<dyn crate::directwrite::FileLoader>,
        _output: u64,
    ) -> Result<()> {
        Err(NOT_IMPLEMENTED)
    }

    /// Validate and retain a foreign drawing effect or inline object.
    fn dwrite_retain_object(&mut self, _address: u64) -> Result<Rc<dyn DwriteObject>> {
        Err(POINTER)
    }
    /// Publish a new reference to a retained foreign object and the optional
    /// companion output atomically. A failed publication transfers no references.
    fn dwrite_publish_object(
        &mut self,
        _address: u64,
        _output: u64,
        _companion: Option<Write<'_>>,
    ) -> Result<()> {
        Err(NOT_IMPLEMENTED)
    }

    /// Resolve the selected virtual culture and its optional user overrides.
    fn dwrite_digit_preferences(
        &self,
        _locale: &str,
        _ignore_user_override: bool,
    ) -> Result<Option<crate::directwrite::NumberSubstitution>> {
        Ok(None)
    }
    fn dwrite_analysis_attributes(
        &mut self,
        _source: u64,
        _positions: std::ops::Range<u32>,
    ) -> Result<AnalysisAttributes> {
        Ok(Default::default())
    }
    fn dwrite_analysis_sink(
        &mut self,
        _sink: u64,
        _positions: std::ops::Range<u32>,
        _value: TextAnalysis<'_>,
    ) -> Result<()> {
        Err(NOT_IMPLEMENTED)
    }

    fn dwrite_text_span(
        &mut self,
        _source: u64,
        _positions: std::ops::Range<u32>,
    ) -> Result<TextSpan> {
        Err(NOT_IMPLEMENTED)
    }

    /// Validate and retain a guest IDWriteGeometrySink for this synchronous call.
    /// Use winding fill and closed, filled figures. Leave Close to the caller.
    fn dwrite_glyph_outline(
        &mut self,
        _sink: u64,
        _outline: &[crate::directwrite::OutlineSegment],
    ) -> Result<()> {
        Err(NOT_IMPLEMENTED)
    }
    /// Retain the callback for the dynamic extent of one TextLayout::Draw call.
    fn dwrite_renderer(
        &mut self,
        _context: u64,
        _renderer: u64,
    ) -> Result<Box<dyn crate::directwrite::TextRenderer + '_>> {
        Err(NOT_IMPLEMENTED)
    }
    /// The host resolves virtual monitor handles, never physical displays.
    fn dwrite_rendering_params(
        &self,
        monitor: Option<u64>,
    ) -> Result<crate::directwrite::RenderingParams> {
        if monitor.is_some() {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(Default::default())
    }
    fn dwrite_eudc_fonts(&mut self, _refresh: bool) -> Result<crate::directwrite::FontCollection> {
        Ok(Default::default())
    }
    /// A rendering-only host has no fixed-page printer target.
    fn d2d_print_target(
        &mut self,
        _wic: u64,
        _document: u64,
        _options: Option<D2dPrintProperties>,
    ) -> Result<Box<dyn D2dPrintTarget>> {
        Err(NOT_IMPLEMENTED)
    }

    /// Opt in to the Direct2D Factory5, Device4 and DeviceContext4 views.
    /// These require WIC source retention and publication, bounded GDI
    /// metafile parsing and both record and command sink callbacks.
    /// The factory captures this capability once for all its descendants.
    fn d2d_image_services(&self) -> bool {
        false
    }

    /// Together with image services, providing guest XML streams enables
    /// Factory6, Device5 and DeviceContext5 for newly created factories.
    /// A null input stream creates an empty SVG without calling the reader.
    fn d2d_svg_streams(&mut self) -> Option<&mut dyn D2dSvgStreams> {
        None
    }

    /// Validate and retain an application IWICBitmapSource. The host owns
    /// the COM reference, pixel format mapping and bounded CopyPixels calls.
    fn d2d_wic_source(&mut self, _address: u64) -> Result<Rc<dyn crate::direct2d::WicSource>> {
        Err(NOT_IMPLEMENTED)
    }

    /// Publish a new reference to the original IWICBitmapSource. A failed
    /// publication transfers no reference to the application.
    fn d2d_publish_wic_source(
        &mut self,
        _source: &Rc<dyn crate::direct2d::WicSource>,
        _output: u64,
    ) -> Result<()> {
        Err(NOT_IMPLEMENTED)
    }

    /// Read a bounded IStream through the host's GDI/GDI+ parser. The returned
    /// object retains any data needed for future playback and streaming.
    fn d2d_gdi_metafile(
        &mut self,
        _stream: u64,
    ) -> Result<Rc<dyn crate::direct2d::metafile::Source>> {
        Err(NOT_IMPLEMENTED)
    }

    /// Resolve the guest sink for one synchronous stream, including flags
    /// when the guest implements ID2D1GdiMetafileSink1.
    fn d2d_metafile_sink(
        &mut self,
        _sink: u64,
    ) -> Result<Box<dyn crate::direct2d::metafile::Sink + '_>> {
        Err(NOT_IMPLEMENTED)
    }

    /// Retain the guest sink only for this synchronous CommandList::Stream call.
    fn d2d_command_sink(
        &mut self,
        _sink: u64,
    ) -> Result<Box<dyn crate::direct2d::CommandSink + '_>> {
        Err(NOT_IMPLEMENTED)
    }

    fn d2d_desktop_dpi(&self) -> Result<[f32; 2]> {
        Ok([96.; 2])
    }

    /// Optional virtual GDI service. Font metadata queries do not require it.
    fn dwrite_gdi(&mut self) -> Option<&mut dyn crate::directwrite::GdiHost> {
        None
    }

    /// Supply a new immutable snapshot only when the host font collection changed.
    fn dwrite_system_fonts(
        &mut self,
        _check_for_updates: bool,
    ) -> Result<Option<crate::directwrite::FontCollection>> {
        Ok(None)
    }

    /// Application metadata resolved by the guest loader. No selection uses
    /// the bundled retail runtime. Explicit paths must be resolved by the host.
    fn d3d12_sdk_version(&self) -> Option<u32> {
        None
    }

    fn d3d12_resolve_sdk(&mut self, _version: u32, _guest_path: u64) -> Result<()> {
        Err(Error::UNSUPPORTED)
    }

    fn d3d12_buffer_mapping(&mut self, _size: u32, _writable: bool) -> Result<BufferMapping12> {
        Err(Error::UNSUPPORTED)
    }

    fn pointer_width(&self) -> PointerWidth;
    fn guest_thread_id(&self) -> u64 {
        0
    }
    /// Validate and retain a guest callback and its context in the host dispatcher.
    /// Dropping the token cancels queued invocations and drains active callbacks,
    /// deferring disposal until return for a self-unregistering callback.
    fn dxcore_notification(
        &mut self,
        _object: InterfaceRef,
        _notification: u32,
        _callback: u64,
        _context: u64,
    ) -> Result<Rc<dyn Fn()>> {
        Err(NOT_IMPLEMENTED)
    }
    fn d3d11_annotations_enabled(&self, _context: InterfaceRef) -> bool {
        false
    }
    fn validate_read(&self, address: u64, len: usize) -> Result<()>;
    fn validate_write(&self, address: u64, len: usize) -> Result<()>;
    /// Identify the allocation backing a parked output, independent of worker and memory growth.
    /// Hosts that can recycle an address while its caller waits must change this value on reuse.
    fn output_generation(&self, _address: u64, _len: usize) -> u64 {
        0
    }
    fn read(&self, address: u64, bytes: &mut [u8]) -> Result<()>;
    fn interface(&self, address: u64) -> Result<InterfaceRef>;

    /// Validate all destinations and materialize interface pointers before writing any bytes.
    fn publish(&mut self, writes: &[Write<'_>]) -> Result<()>;

    fn allocate_mapping(&mut self, _bytes: &[u8], _writable: bool) -> Result<u64> {
        Err(NOT_IMPLEMENTED)
    }

    fn release_mapping(&mut self, _address: u64) {}

    /// Export this auto-reset event through the process's handle table.
    fn dxgi_frame_latency_handle(&mut self, _event: &dxgi::FrameLatencyEvent) -> Result<u64> {
        Err(dxgi::Error::NOT_CURRENTLY_AVAILABLE.into())
    }

    fn dxgi_debug_available(&self) -> bool {
        false
    }

    fn dxgi_attach_factory_debug_stream(&mut self, _factory: &dxgi::Factory) {}

    /// Publish a host-owned debugging interface and its guest reference together.
    fn dxgi_publish_debug_interface(&mut self, _iid: [u8; 16], _output: u64) -> Result<()> {
        Err(NO_INTERFACE)
    }

    fn dxgi_composition_surface(&mut self, _handle: u64) -> Result<Box<dyn dxgi::CoreWindowLease>> {
        Err(Error(0x8007_0006))
    }

    fn dxgi_decoded_buffers(&mut self, _address: u64) -> Result<dxgi::DecodeBuffers> {
        Err(Error(0x8007_0006))
    }

    fn dxgi_presentation_qpc(&self, clock_ns: u64) -> i64 {
        clock_ns.min(i64::MAX as u64) as i64
    }

    fn dxgi_gdi_available(&self) -> bool {
        false
    }

    fn open_dxgi_dc(
        &mut self,
        _pixels: &[u8],
        _extent: [u32; 2],
        _pitch: u32,
        _format: crate::graphics::PixelFormat,
        _discard: bool,
    ) -> Result<Box<dyn DxgiDc>> {
        Err(dxgi::Error::UNSUPPORTED.into())
    }

    fn window_extent(&self, _handle: u64) -> Result<[u32; 2]> {
        Err(Error::INVALID_CALL)
    }

    fn resize_window(&mut self, _handle: u64, _extent: [u32; 2]) -> Result<[u32; 2]> {
        Err(dxgi::Error::NOT_CURRENTLY_AVAILABLE.into())
    }

    fn monitor_dxgi_window(
        &mut self,
        _previous: Option<u64>,
        _next: Option<(u64, u32)>,
    ) -> Result<()> {
        Err(dxgi::Error::NOT_CURRENTLY_AVAILABLE.into())
    }

    fn dxgi_monitor(&self, target: dxgi::MonitorTarget) -> Result<dxgi::MonitorDesc> {
        Err(match target {
            dxgi::MonitorTarget::Window(_) => dxgi::Error::UNSUPPORTED,
            _ => dxgi::Error::NOT_FOUND,
        }
        .into())
    }

    fn dxgi_capture_source(
        &self,
        _target: dxgi::MonitorTarget,
    ) -> Result<Box<dyn dxgi::CaptureSource>> {
        Err(dxgi::Error::UNSUPPORTED.into())
    }

    fn dxgi_retain_core_window(
        &mut self,
        _interface: u64,
    ) -> Result<Box<dyn dxgi::CoreWindowLease>> {
        Err(Error::INVALID_CALL)
    }

    fn dxgi_publish_core_window(
        &mut self,
        _window: u64,
        _iid: [u8; 16],
        _output: u64,
    ) -> Result<()> {
        Err(NO_INTERFACE)
    }

    fn dxgi_register_notification(
        &mut self,
        target: dxgi::NotificationTarget,
        stereo: bool,
    ) -> Result<Box<dyn std::any::Any>> {
        if !stereo {
            return Err(dxgi::Error::UNSUPPORTED.into());
        }
        match target {
            dxgi::NotificationTarget::Window { .. } => Ok(Box::new(())),
            dxgi::NotificationTarget::Event(handle) => {
                Ok(Box::new(self.dxgi_retain_queue_event(handle)?))
            }
        }
    }

    fn dxgi_display_modes(
        &self,
        _target: dxgi::MonitorTarget,
    ) -> Result<Option<Vec<dxgi::DisplayMode>>> {
        Ok(None)
    }

    fn dxgi_stereo_display_modes(
        &self,
        _target: dxgi::MonitorTarget,
        _include_disabled: bool,
    ) -> Result<Vec<dxgi::DisplayMode>> {
        Ok(Vec::new())
    }

    fn dxgi_wait_for_vblank(
        &self,
        _target: dxgi::MonitorTarget,
    ) -> Result<crate::graphics::BlitCompletion> {
        Err(dxgi::Error::NOT_CURRENTLY_AVAILABLE.into())
    }

    fn dxgi_output_frame_statistics(
        &self,
        _target: dxgi::MonitorTarget,
    ) -> Result<dxgi::FrameStatistics> {
        Err(dxgi::Error::FRAME_STATISTICS_DISJOINT.into())
    }

    fn dxgi_timeout(
        &self,
        _timeout_ms: u32,
    ) -> Result<impl std::future::Future<Output = ()> + 'static> {
        Err::<std::future::Ready<()>, _>(dxgi::Error::NOT_CURRENTLY_AVAILABLE.into())
    }

    /// Returns the same callback identity for each retain of a live event generation.
    /// The callback targets the retained event even after its numeric handle is reused.
    fn dxgi_retain_queue_event(
        &self,
        _handle: u64,
    ) -> Result<std::sync::Arc<dyn Fn() + Send + Sync>> {
        Err(Error::INVALID_ARGUMENT)
    }

    fn dxgi_offered_memory_pressure(&self, _adapter_luid: u64) -> u64 {
        0
    }

    fn acquire_dxgi_fullscreen(
        &mut self,
        _window: u64,
        _target: &dxgi::MonitorDesc,
    ) -> Result<dxgi::ModeChange<Box<dyn dxgi::FullscreenLease>>> {
        Err(dxgi::Error::NOT_CURRENTLY_AVAILABLE.into())
    }

    fn acquire_dxgi_fullscreen_with_mode_switch(
        &mut self,
        window: u64,
        target: &dxgi::MonitorDesc,
        _allow_mode_switch: bool,
    ) -> Result<dxgi::ModeChange<Box<dyn dxgi::FullscreenLease>>> {
        self.acquire_dxgi_fullscreen(window, target)
    }

    fn legacy_shared_resources(&self) -> Option<&crate::direct3d::programmed::SharedResources> {
        None
    }
}

#[derive(Clone)]
enum Object {
    Video(Rc<video::Video>),
    RootData(Rc<root_serialization::RootData>),
    Canvas(Rc<canvas::Canvas>),
    D3d12(d3d12::Object),
    CoreFactory(crate::dxcore::Factory),
    CoreList(crate::dxcore::AdapterList),
    CoreAdapter(crate::dxcore::Adapter),
    Factory(dxgi::Factory),
    Adapter(dxgi::Adapter),
    Monitor(Rc<dxgi::Monitor>),
    Duplication(Rc<dxgi_capture::Duplication>),
    Device(Device),
    Fence(super::Fence),
    DeviceContextState(super::DeviceContextState),
    Immediate(ImmediateContext),
    Deferred(Rc<RefCell<DeferredContext>>),
    SwapChain(Rc<RefCell<swap_chain::Chain>>),
    DecodeSwapChain(Rc<RefCell<Option<dxgi::DecodeSwapChain>>>),
    Buffer(Buffer),
    Texture2D(Texture2D),
    SubresourceSurface(Rc<dxgi_resource12::SubresourceSurface>),
    Texture3D(super::Texture3D),
    RenderTarget(super::RenderTargetView),
    DepthStencil(super::DepthStencilView),
    TextureSrv(super::ShaderResourceView),
    BufferSrv(super::BufferShaderResourceView),
    BufferUav(super::BufferUnorderedAccessView),
    TextureUav(super::TextureUnorderedAccessView),
    CommandList(CommandList),
    Query(queries::Query, u32),
    Shader(shaders::Shader),
    ClassLinkage(ClassLinkage),
    ClassInstance(ClassInstance),
    InputLayout(super::InputLayout),
    Blend(super::BlendState),
    DepthState(super::DepthStencilState),
    Rasterizer(super::RasterizerState),
    Sampler(super::SamplerState),
}

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
struct Identity {
    interface: Interface,
    allocation: usize,
    ordinal: usize,
}

struct IdentityRecord {
    id: u64,
    owner: Option<WeakNative>,
    data: HashMap<[u8; 16], private_data::Data>,
    eviction_priority: u32,
}

impl IdentityRecord {
    fn references(&self) -> impl Iterator<Item = InterfaceRef> {
        self.data.values().filter_map(|data| match data {
            private_data::Data::Interface(reference) => Some(*reference),
            private_data::Data::Bytes(_) => None,
        })
    }
}

impl Object {
    fn primary(&self) -> Interface {
        match self {
            Self::RootData(value) => value.interface,
            Self::Video(value) => value.interface(),
            Self::Canvas(value) => value.primary(),
            Self::D3d12(object) => object.primary(),
            Self::CoreFactory(_) => Interface::DxCoreFactory1,
            Self::CoreList(_) => Interface::DxCoreList,
            Self::CoreAdapter(_) => Interface::DxCoreAdapter1,
            Self::Factory(_) => Interface::DxgiFactory1,
            Self::Adapter(_) => Interface::DxgiAdapter1,
            Self::Monitor(_) => Interface::DxgiOutput,
            Self::Duplication(_) => Interface::DxgiOutputDuplication,
            Self::Device(_) => Interface::Device,
            Self::Fence(_) => Interface::Fence,
            Self::DeviceContextState(_) => Interface::DeviceContextState,
            Self::Immediate(_) | Self::Deferred(_) => Interface::DeviceContext,
            Self::SwapChain(_) => Interface::DxgiSwapChain,
            Self::DecodeSwapChain(_) => Interface::DxgiDecodeSwapChain,
            Self::Buffer(_) => Interface::Buffer,
            Self::Texture2D(texture)
                if matches!(
                    texture.dimension(),
                    crate::graphics::modern::TextureDimension::D1
                        | crate::graphics::modern::TextureDimension::D1Array
                ) =>
            {
                Interface::Texture1D
            }
            Self::Texture2D(_) => Interface::Texture2D,
            Self::SubresourceSurface(_) => Interface::DxgiSurface2,
            Self::Texture3D(_) => Interface::Texture3D,
            Self::RenderTarget(_) => Interface::RenderTargetView,
            Self::DepthStencil(_) => Interface::DepthStencilView,
            Self::TextureSrv(_) | Self::BufferSrv(_) => Interface::ShaderResourceView,
            Self::BufferUav(_) | Self::TextureUav(_) => Interface::UnorderedAccessView,
            Self::CommandList(_) => Interface::CommandList,
            Self::Query(query, _) => query.interface(),
            Self::Shader(shader) => shader.interface(),
            Self::ClassLinkage(_) => Interface::ClassLinkage,
            Self::ClassInstance(_) => Interface::ClassInstance,
            Self::InputLayout(_) => Interface::InputLayout,
            Self::Blend(_) => Interface::BlendState,
            Self::DepthState(_) => Interface::DepthStencilState,
            Self::Rasterizer(_) => Interface::RasterizerState,
            Self::Sampler(_) => Interface::SamplerState,
        }
    }

    fn vtable(&self, requested: Interface, revision10: Option<bool>) -> Option<Interface> {
        if revision10.is_none()
            && match self {
                Self::Device(d) => {
                    requested.derives(Interface::VideoDevice) && d.video_support().rgb
                }
                Self::Immediate(c) => {
                    requested.derives(Interface::VideoContext) && c.device().video_support().rgb
                }
                _ => false,
            }
        {
            return Some(requested);
        }
        if requested == Interface::VideoDevice12
            && matches!(self,Self::D3d12(d3d12::Object::Device(d)) if d.supports_video_processing())
        {
            return Some(requested);
        }
        if requested.derives(Interface::On12)
            && matches!(self, Self::Device(device) if device.2.on12.is_some())
        {
            return Some(requested);
        }
        if let Self::D3d12(object) = self
            && requested.derives(Interface::StateObjectProperties12)
        {
            return object.state_properties().filter(|v| v.derives(requested));
        }
        if dxgi_13::supports(self, requested) {
            return Some(requested);
        }
        let primary = self.primary();
        let public = revision10.map_or(primary, |revision1| d3d10::project(primary, revision1));
        if requested == Interface::D2dGdiInteropRenderTarget
            && matches!(self,Self::Canvas(v) if v.gdi_compatible())
        {
            return Some(requested);
        }
        if requested == Interface::D2dMultithread && primary.derives(Interface::D2dFactory) {
            return Some(requested);
        }
        if requested == Interface::D3d10Multithread
            && (matches!(self, Self::Device(_)) && revision10.is_some()
                || matches!(self, Self::Immediate(_)))
        {
            Some(requested)
        } else if public.derives(requested) {
            Some(public)
        } else if revision10.is_none()
            && (matches!(
                (primary, requested),
                (Interface::Texture2D, Interface::Texture2D1)
                    | (Interface::Texture3D, Interface::Texture3D1)
                    | (
                        Interface::ShaderResourceView,
                        Interface::ShaderResourceView1
                    )
                    | (Interface::RenderTargetView, Interface::RenderTargetView1)
                    | (
                        Interface::UnorderedAccessView,
                        Interface::UnorderedAccessView1
                    )
            ) || matches!(
                (self, requested),
                (
                    Self::Device(_),
                    Interface::Device1
                        | Interface::Device2
                        | Interface::Device3
                        | Interface::Device4
                        | Interface::Device5
                ) | (Self::Blend(_), Interface::BlendState1)
                    | (Self::Query(..), Interface::Query1)
                    | (
                        Self::Rasterizer(_),
                        Interface::RasterizerState1 | Interface::RasterizerState2
                    )
                    | (
                        Self::Immediate(_) | Self::Deferred(_),
                        Interface::DeviceContext1
                            | Interface::DeviceContext2
                            | Interface::DeviceContext3
                            | Interface::DeviceContext4
                    )
            ))
        {
            Some(requested)
        } else if matches!(self, Self::Device(_)) && Interface::DxgiDevice1.derives(requested) {
            Some(Interface::DxgiDevice1)
        } else if matches!(
            (self, requested),
            (Self::Device(_), Interface::DxgiDevice2)
                | (
                    Self::Factory(_),
                    Interface::DxgiFactory2 | Interface::DxgiDisplayControl
                )
                | (Self::Adapter(_), Interface::DxgiAdapter2)
                | (Self::SwapChain(_), Interface::DxgiSwapChain1)
        ) {
            Some(requested)
        } else if matches!(self, Self::Monitor(_)) && requested == Interface::DxgiOutput1 {
            Some(Interface::DxgiOutput1)
        } else if primary.derives(Interface::Resource)
            && Interface::DxgiResource1.derives(requested)
        {
            Some(if requested == Interface::DxgiResource1 {
                Interface::DxgiResource1
            } else {
                Interface::DxgiResource
            })
        } else if let Self::Texture2D(texture) = self
            && Interface::DxgiSurface2.derives(requested)
            && surface::has_surface(texture)
        {
            Some(if requested == Interface::DxgiSurface2 {
                Interface::DxgiSurface2
            } else {
                Interface::DxgiSurface1
            })
        } else if let Self::Texture2D(texture) = self
            && requested == Interface::DxgiKeyedMutex
            && texture.keyed_mutex().is_some()
        {
            Some(Interface::DxgiKeyedMutex)
        } else {
            None
        }
    }

    fn identity(&self) -> (Identity, Option<WeakNative>) {
        let interface = self.primary();
        let (ordinal, owner) = match self {
            Self::RootData(value) => (0, weak_native(value)),
            Self::Video(value) => (0, weak_native(value)),
            Self::Canvas(value) => (0, value.native_owner()),
            Self::D3d12(object) => object.native_owner(),
            Self::CoreFactory(value) => (0, value.weak_native()),
            Self::CoreList(value) => (0, value.weak_native()),
            Self::CoreAdapter(value) => (0, value.dxgi_adapter().weak_identity()),
            Self::Factory(value) => (0, value.weak_native()),
            Self::Adapter(value) => value.native_owner(),
            Self::Monitor(value) => (0, weak_native(value)),
            Self::Duplication(value) => (0, weak_native(value)),
            Self::DecodeSwapChain(value) => (0, weak_native(value)),
            Self::Device(value) => (0, weak_native(&value.1)),
            Self::Fence(value) => (0, value.weak_native()),
            Self::DeviceContextState(value) => (0, weak_native(&value.1)),
            Self::Immediate(value) => (0, weak_native(&value.1)),
            Self::Deferred(value) => (0, weak_native(value)),
            Self::SwapChain(value) => {
                // Present and resize require unique Rc access while borrowing across await.
                return (
                    Identity {
                        interface,
                        allocation: Rc::as_ptr(value) as usize,
                        ordinal: 0,
                    },
                    None,
                );
            }
            Self::Buffer(value) => (0, weak_native(&value.1)),
            Self::SubresourceSurface(value) => (0, weak_native(value)),
            Self::Texture2D(value) => match &value.storage {
                TextureStorage::Owned(value) => (0, weak_native(value)),
                TextureStorage::Shared(value) => (0, weak_native(value)),
                TextureStorage::BackBuffer(value) => value.native_owner(),
            },
            Self::Texture3D(value) => (0, value.weak_native()),
            Self::RenderTarget(value) => (0, weak_native(&value.1)),
            Self::DepthStencil(value) => (0, weak_native(&value.1)),
            Self::TextureSrv(value) => (0, weak_native(&value.1)),
            Self::BufferSrv(value) => (0, value.weak_native()),
            Self::BufferUav(value) => (0, value.weak_native()),
            Self::TextureUav(value) => (0, value.weak_native()),
            Self::CommandList(value) => (0, value.weak_native()),
            Self::Query(value, _) => (0, value.weak_native()),
            Self::Shader(value) => (0, value.weak_native()),
            Self::ClassLinkage(value) => (0, weak_native(&value.1)),
            Self::ClassInstance(value) => (0, weak_native(&value.1)),
            Self::InputLayout(value) => (0, weak_native(&value.1)),
            Self::Blend(value) => (0, weak_native(&value.1)),
            Self::DepthState(value) => (0, weak_native(&value.1)),
            Self::Rasterizer(value) => (0, weak_native(&value.1)),
            Self::Sampler(value) => (0, weak_native(&value.1)),
        };
        // A Weak keeps its control block address unique even after its payload drops.
        let allocation = owner.as_ptr() as *const () as usize;
        (
            Identity {
                interface,
                allocation,
                ordinal,
            },
            Some(owner),
        )
    }
}

struct Entry {
    object: Object,
    d3d10: Option<(bool, Rc<super::threading::ThreadState>)>,
    identity: Identity,
    refs: u32,
}

impl Entry {
    fn d3d10_revision(&self) -> Option<bool> {
        self.d3d10.as_ref().map(|(revision1, _)| *revision1)
    }

    fn thread_lock(
        &self,
        host: &impl Host,
        interface: Interface,
        slot: u32,
    ) -> Option<(Rc<super::threading::ThreadState>, u64, bool)> {
        if let Object::Canvas(value) = &self.object {
            if slot < 3 || interface == Interface::D2dMultithread && slot != 4 {
                return None;
            }
            let state = value.drawing_lock()?;
            let owner = state.owner(true)?;
            let thread = host.guest_thread_id();
            return (owner != thread).then_some((state, thread, true));
        }
        let state = if let Some((_, state)) = &self.d3d10 {
            state
        } else if let Object::Immediate(context) = &self.object {
            &context.0.2.thread_state
        } else {
            return None;
        };
        let explicit = if interface == Interface::D3d10Multithread {
            // A foreign Leave is an error. Neither Leave nor Get needs to park.
            if !matches!(slot, 3 | 5) {
                return None;
            }
            true
        } else {
            self.d3d10.is_some() && !interface.derives(Interface::D3d10Device)
        };
        let owner = state.owner(explicit)?;
        let thread = host.guest_thread_id();
        (owner != thread).then(|| (state.clone(), thread, explicit))
    }
}

pub struct Process {
    factory: dxgi::Factory,
    shared_textures: SharedTextures,
    entries: HashMap<u64, Entry>,
    identities: HashMap<Identity, IdentityRecord>,
    retired: usize,
    mappings: HashMap<mapping::Key, mapping::Mapping>,
    core_notifications: HashMap<u32, (u64, crate::dxcore::Notification)>,
    dxgi_dcs: HashMap<u64, surface::DcLease>,
    present_dirty: Vec<crate::graphics::Rect>,
    core_value: Vec<u8>,
    dxgi_shared_handles:
        HashMap<crate::direct3d::programmed::SharedToken, super::SharedResourceHandle>,
    fences: revision4::SharedFences,
    explicit: d3d12::Bindings,
    canvas: canvas::Bindings,
    retirement: frame::Retirement,
    process_id: u64,
    borrowed_mappings: HashMap<u64, u64>,
    d3d10_projection: bool,
}

impl Drop for Process {
    fn drop(&mut self) {
        self.core_notifications.clear();
        self.factory.release_reservations(self.process_id);
    }
}

impl Process {
    pub fn new(factory: dxgi::Factory) -> Self {
        Self::with_shared_textures(factory, SharedTextures::default())
    }

    pub fn with_shared_textures(factory: dxgi::Factory, shared_textures: SharedTextures) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static LAST_PROCESS: AtomicU64 = AtomicU64::new(1);
        Self {
            factory,
            shared_textures,
            entries: HashMap::new(),
            identities: HashMap::new(),
            retired: 0,
            mappings: HashMap::new(),
            core_notifications: HashMap::new(),
            dxgi_dcs: HashMap::new(),
            present_dirty: Vec::new(),
            core_value: Vec::new(),
            dxgi_shared_handles: HashMap::new(),
            fences: Default::default(),
            explicit: Default::default(),
            canvas: Default::default(),
            retirement: Default::default(),
            process_id: LAST_PROCESS.fetch_add(1, Ordering::Relaxed),
            borrowed_mappings: HashMap::new(),
            d3d10_projection: false,
        }
    }

    pub fn retire(mut self, host: &mut impl Host) {
        self.core_notifications.clear();
        for mapping in self.mappings.drain().map(|(_, mapping)| mapping) {
            if mapping.address != 0 {
                host.release_mapping(mapping.address);
            }
        }
        self.canvas.tables.retire(host);
        for (_, address) in self.borrowed_mappings.drain() {
            host.release_mapping(address);
        }
    }

    fn export(&mut self, object: Object, interface: Interface) -> Result<InterfaceRef> {
        use std::sync::atomic::{AtomicU64, Ordering};

        static LAST_ID: AtomicU64 = AtomicU64::new(0);
        let requested = if self.d3d10_projection {
            d3d10::project(interface, false)
        } else {
            interface
        };
        let d3d10 = object.d3d10_profile();
        let revision10 = d3d10.as_ref().map(|(revision1, _)| *revision1);
        let vtable = object.vtable(requested, revision10).ok_or(NO_INTERFACE)?;
        let (identity, owner) = object.identity();
        let existing = self.identities.get(&identity).map(|record| record.id);
        let id = if let Some(id) = existing {
            id
        } else {
            if self.identities.len() == self.identities.capacity() {
                self.prune_identities();
            }
            self.identities
                .try_reserve(1)
                .map_err(|_| Error::OUT_OF_MEMORY)?;
            self.entries
                .try_reserve(1)
                .map_err(|_| Error::OUT_OF_MEMORY)?;
            let id = LAST_ID
                .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
                .map_err(|_| Error::OUT_OF_MEMORY)?
                + 1;
            self.identities.insert(
                identity,
                IdentityRecord {
                    id,
                    owner,
                    data: HashMap::new(),
                    eviction_priority: 0x7800_0000,
                },
            );
            id
        };
        if let Some(entry) = self.entries.get_mut(&id) {
            entry.refs = entry.refs.checked_add(1).ok_or(Error::OUT_OF_MEMORY)?;
        } else {
            self.entries
                .try_reserve(1)
                .map_err(|_| Error::OUT_OF_MEMORY)?;
            if existing.is_some() {
                self.retired -= 1;
            }
            self.entries.insert(
                id,
                Entry {
                    object,
                    d3d10,
                    identity,
                    refs: 1,
                },
            );
        }
        Ok(InterfaceRef {
            id,
            interface: vtable,
        })
    }

    fn prune_identities(&mut self) {
        let mut discarded = Vec::new();
        self.collect_retired(&mut discarded);
        while let Some(reference) = discarded.pop() {
            self.release_one(reference, &mut discarded)
                .expect("private data retains a valid COM reference");
        }
    }

    fn collect_retired(&mut self, discarded: &mut Vec<InterfaceRef>) {
        if self.retired == 0 {
            return;
        }
        let previous = self.identities.len();
        self.identities.retain(|_, record| {
            let live = record
                .owner
                .as_ref()
                .is_none_or(|owner| owner.strong_count() != 0);
            if !live {
                discarded.extend(record.references());
            }
            live
        });
        self.retired -= previous - self.identities.len();
    }

    fn retain_reference(&mut self, reference: InterfaceRef) -> Result<u32> {
        self.object(reference)?;
        let entry = self.entries.get_mut(&reference.id).ok_or(POINTER)?;
        entry.refs = entry.refs.checked_add(1).ok_or(Error::OUT_OF_MEMORY)?;
        Ok(entry.refs)
    }

    fn object(&self, reference: InterfaceRef) -> Result<&Object> {
        Ok(&self.entry(reference)?.object)
    }

    fn entry(&self, reference: InterfaceRef) -> Result<&Entry> {
        let entry = self.entries.get(&reference.id).ok_or(POINTER)?;
        if entry
            .object
            .vtable(reference.interface, entry.d3d10_revision())
            == Some(reference.interface)
        {
            Ok(entry)
        } else {
            Err(NO_INTERFACE)
        }
    }

    fn release(&mut self, reference: InterfaceRef) -> Result<u32> {
        let mut discarded = Vec::new();
        let (count, owner) = self.release_one(reference, &mut discarded)?;
        if matches!(
            owner,
            Some(Interface::Device | Interface::DeviceContext | Interface::CommandList)
        ) {
            self.collect_retired(&mut discarded);
        }
        while let Some(reference) = discarded.pop() {
            self.release_one(reference, &mut discarded)?;
        }
        Ok(count)
    }

    fn release_one(
        &mut self,
        reference: InterfaceRef,
        discarded: &mut Vec<InterfaceRef>,
    ) -> Result<(u32, Option<Interface>)> {
        self.object(reference)?;
        let entry = self.entries.get_mut(&reference.id).ok_or(POINTER)?;
        entry.refs -= 1;
        if entry.refs != 0 {
            return Ok((entry.refs, None));
        }
        let identity = entry.identity;
        if let Object::D3d12(d3d12::Object::Descriptors(heap)) = &entry.object {
            self.explicit.release_heap(heap);
        }
        if let Object::Canvas(value) = &entry.object {
            match value.as_ref() {
                canvas::Canvas::Format(_, objects) | canvas::Canvas::Layout(_, objects) => {
                    discarded.extend(objects.borrow().references())
                }
                canvas::Canvas::Layers(layers) => discarded.extend(layers.face.get()),
                canvas::Canvas::Bitmap { .. } => {
                    self.canvas.bitmap_maps.remove(&reference.id);
                }
                _ => {}
            }
            self.canvas.tables.detach(reference.id);
        }
        self.entries.remove(&reference.id);
        if identity.interface.derives(Interface::Resource12) {
            self.explicit.release_resource(reference.id);
        }
        if self.identities[&identity]
            .owner
            .as_ref()
            .is_none_or(|owner| owner.strong_count() == 0)
        {
            let expired = self.identities.remove(&identity).ok_or(POINTER)?;
            discarded.extend(expired.references());
        } else {
            self.retired += 1;
        }
        Ok((0, Some(identity.interface)))
    }

    fn publish(&mut self, host: &mut impl Host, writes: &[Write<'_>]) -> Result<()> {
        if let Err(error) = host.publish(writes) {
            for write in writes {
                if let Value::Interface(Some(reference)) = write.value {
                    self.release(reference)?;
                }
            }
            return Err(error);
        }
        Ok(())
    }

    fn output(
        &mut self,
        host: &mut impl Host,
        address: u64,
        object: Object,
        interface: Interface,
    ) -> Result<()> {
        memory::span(host, address, memory::pointer_bytes(host))?;
        let reference = self.export(object, interface)?;
        self.publish(
            host,
            &[Write {
                address,
                value: Value::Interface(Some(reference)),
            }],
        )
    }

    fn output_optional(
        &mut self,
        host: &mut impl Host,
        address: u64,
        object: Option<Object>,
        interface: Interface,
    ) -> Result<u64> {
        memory::span(host, address, memory::pointer_bytes(host))?;
        let reference = object
            .map(|object| self.export(object, interface))
            .transpose()?;
        self.publish(
            host,
            &[Write {
                address,
                value: Value::Interface(reference),
            }],
        )?;
        Ok(0)
    }

    fn get(&self, host: &impl Host, address: u64, interface: Interface) -> Result<Object> {
        self.get_with_reference(host, address, interface)
            .map(|(object, _)| object)
    }

    fn get_with_reference(
        &self,
        host: &impl Host,
        address: u64,
        interface: Interface,
    ) -> Result<(Object, InterfaceRef)> {
        memory::span(host, address, memory::pointer_bytes(host))?;
        let reference = host.interface(address)?;
        let expected = if self.d3d10_projection {
            d3d10::project(interface, false)
        } else {
            interface
        };
        if !reference.interface.derives(expected) {
            return Err(NO_INTERFACE);
        }
        Ok((self.object(reference)?.clone(), reference))
    }

    pub fn create_dxgi_factory(
        &mut self,
        host: &mut impl Host,
        iid: u64,
        output: u64,
    ) -> Result<()> {
        self.create_dxgi_factory_with_flags(host, 0, iid, output)
    }

    pub async fn invoke(
        &mut self,
        host: &mut impl Host,
        renderer: &mut impl Renderer,
        address: u64,
        slot: u32,
        arguments: &[u64],
    ) -> Result<u64> {
        self.invoke_call(host, renderer, address, slot, arguments, &mut None)
            .await
    }

    async fn invoke_call(
        &mut self,
        host: &mut impl Host,
        renderer: &mut impl Renderer,
        address: u64,
        slot: u32,
        arguments: &[u64],
        raised: &mut Option<Error>,
    ) -> Result<u64> {
        memory::span(host, address, memory::pointer_bytes(host))?;
        let reference = host.interface(address)?;
        let entry = self.entry(reference)?;
        if slot >= reference.interface.slots() {
            return Err(NO_INTERFACE);
        }
        if entry.thread_lock(host, reference.interface, slot).is_some() {
            return Err(Error::WAS_STILL_DRAWING);
        }
        let args = memory::Arguments::new(arguments);
        match slot {
            0 => {
                args.count(2)?;
                let pointer = memory::pointer_bytes(host);
                memory::validate_output(host, args[1], pointer)?;
                let iid = Interface::from_iid(&memory::read(host, args[0])?);
                let revision10 = entry.d3d10_revision();
                let object = &entry.object;
                if let Some(iid) = iid.filter(|iid| object.vtable(*iid, revision10).is_some()) {
                    self.output(host, args[1], object.clone(), iid)?;
                    return Ok(0);
                }
                self.output_optional(host, args[1], None, Interface::Unknown)?;
                Err(NO_INTERFACE)
            }
            1 => {
                args.count(0)?;
                self.retain_reference(reference).map(u64::from)
            }
            2 => {
                args.count(0)?;
                if entry.refs == 1
                    && self
                        .core_notifications
                        .values()
                        .any(|(id, _)| *id == reference.id)
                {
                    *raised = Some(Error::INVALID_CALL);
                    return Err(Error::INVALID_CALL);
                }
                let remaining = self.release(reference)?;
                if remaining == 0
                    && (!self.mappings.is_empty()
                        || !self.borrowed_mappings.is_empty()
                        || self.canvas.tables.pending()
                        || !self.dxgi_dcs.is_empty())
                {
                    self.release_orphaned_mappings(host);
                }
                Ok(u64::from(remaining))
            }
            _ => {
                if let Some(operation) = private_data::Operation::slot(reference.interface, slot) {
                    return self.private_data(host, reference, operation, args);
                }
                let object = entry.object.clone();
                if let Some(context) = object.dependent_queue(reference.interface, slot) {
                    if !revision4::nonblocking(reference.interface, slot, arguments) {
                        context.wait_with_renderer(renderer).await?;
                    } else if matches!(object, Object::SwapChain(_))
                        && arguments[1] as u32 & dxgi::PRESENT_TEST == 0
                    {
                        return Err(Error::WAS_STILL_DRAWING);
                    }
                }
                let result = self
                    .invoke_method(host, renderer, reference, object, slot, args)
                    .await;
                if result == Err(Error::DEVICE_REMOVED)
                    && let Ok(object) = self.object(reference)
                {
                    let device = match object {
                        Object::Device(device) => Some(device.clone()),
                        Object::Immediate(context) => Some(context.device()),
                        Object::Deferred(context) => {
                            context.try_borrow().ok().map(|context| context.device())
                        }
                        Object::SwapChain(chain) => chain
                            .try_borrow()
                            .ok()
                            .and_then(|chain| chain.immediate_device().cloned()),
                        _ => None,
                    };
                    if device.is_some_and(|device| {
                        device.exception_mode() != 0
                            && device.dxgi_device().removal_reason()
                                == Err(dxgi::Error::DRIVER_INTERNAL_ERROR)
                    }) {
                        *raised = Some(Error::DRIVER_INTERNAL_ERROR);
                        return Err(Error::DRIVER_INTERNAL_ERROR);
                    }
                }
                if slot == ContextMethod::ClearState as u32
                    && reference.interface.derives(Interface::DeviceContext)
                    || slot == d3d10::CLEAR_STATE_SLOT
                        && reference.interface.derives(Interface::D3d10Device)
                {
                    self.prune_identities();
                    if !self.mappings.is_empty() {
                        self.release_orphaned_mappings(host);
                    }
                }
                result
            }
        }
    }
}

#[cfg(test)]
mod tests;
