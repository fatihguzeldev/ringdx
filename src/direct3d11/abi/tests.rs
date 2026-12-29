use super::*;
use crate::{
    direct3d11::creation::{DRIVER_HARDWARE, SDK_VERSION},
    graphics::{Clear, Draw, RenderError},
};
use std::{
    future::Future,
    pin::pin,
    task::{Context, Poll, Waker},
};

#[path = "tests_video.rs"]
mod video;

#[path = "tests_d3d9on12.rs"]
mod d3d9on12;

#[path = "tests_d3d10.rs"]
mod d3d10;

#[path = "tests_canvas.rs"]
mod canvas;

#[path = "tests_on12.rs"]
mod on12;

#[path = "tests_d3d12.rs"]
mod explicit;

#[path = "tests_programs12.rs"]
mod programs;

#[path = "tests_features12.rs"]
mod features12;

#[path = "tests_revision1.rs"]
mod revision1;

#[path = "tests_revision2.rs"]
mod revision2;

#[path = "tests_revision3.rs"]
mod revision3;

#[path = "tests_revision4.rs"]
mod revision4;

#[path = "tests_dxcore.rs"]
mod dxcore;

#[path = "tests_dxgi.rs"]
mod dxgi_surfaces;

#[path = "tests_dxgi13.rs"]
mod dxgi13;

struct Backend;
impl Renderer for Backend {
    fn supports_default_resource_mapping(&self) -> bool {
        true
    }

    fn supports_depth_shader_views(&self) -> bool {
        true
    }

    fn modern_texture_support(
        &self,
        format: crate::graphics::PixelFormat,
    ) -> crate::graphics::modern::TextureSupport {
        use crate::graphics::{PixelFormat, TypedFormat};
        let depth = matches!(
            format,
            PixelFormat::Z16 | PixelFormat::Z24S8 | PixelFormat::Z32Float
        );
        let color = matches!(
            format,
            PixelFormat::Abgr8888
                | PixelFormat::Abgr8888Srgb
                | PixelFormat::Argb8888
                | PixelFormat::Argb8888Srgb
        );
        let xr = format == PixelFormat::Typed(TypedFormat::Rgb10A2XrBias);
        let xr_view = matches!(
            format,
            PixelFormat::Typed(TypedFormat::Rgb10A2Unorm | TypedFormat::Rgb10A2Uint)
        );
        let typed_volume =
            format == crate::graphics::PixelFormat::Typed(crate::graphics::TypedFormat::R32Uint);
        crate::graphics::modern::TextureSupport {
            texture_1d: depth,
            texture_2d: depth || color || xr || xr_view,
            texture_3d: color || typed_volume,
            cpu_lockable: depth || xr,
            display: xr,
            mip: depth,
            depth_stencil: depth,
            render_target: color || xr_view,
            shader_load: xr_view,
            multisample_load: color,
            sample_count_four: depth || color,
            ..Default::default()
        }
    }

    fn preload(&mut self, _: &crate::graphics::Image) -> std::result::Result<(), RenderError> {
        Ok(())
    }

    fn copy_rect(
        &mut self,
        source: &crate::graphics::Image,
        region: crate::graphics::Rect,
        destination: &crate::graphics::Image,
        x: u32,
        y: u32,
    ) -> std::result::Result<(), RenderError> {
        if region != source.bounds() || region != destination.bounds() || x != 0 || y != 0 {
            return Err(RenderError::Unsupported);
        }
        source
            .try_read(|bytes| destination.replace_bytes(bytes))
            .unwrap()
            .unwrap();
        Ok(())
    }

    fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }

    fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }
}

struct Guest {
    shader_cache: Option<Rc<dyn ShaderCache>>,
    width: PointerWidth,
    guest_thread: u64,
    base: u64,
    memory: Vec<u8>,
    recycled: Option<u64>,
    read_oom: Option<u64>,
    interfaces: HashMap<u64, InterfaceRef>,
    resource12_lookups: std::cell::Cell<u32>,
    legacy: HashMap<u64, crate::direct3d::programmed::com::ObjectId>,
    annotation_context: Option<u64>,
    mapped: bool,
    gdi: Option<Rc<std::cell::Cell<u32>>>,
    gdi_tracks_damage: bool,
    desktop: Option<Rc<dxgi_surfaces::TestDesktop>>,
    resizable_window: Option<[u32; 2]>,
    window_monitoring: Option<Option<(u64, u32)>>,
    dxgi_monitor: Option<(u64, dxgi::MonitorDesc)>,
    dxgi_stereo_modes: Vec<dxgi::DisplayMode>,
    exclusive: Option<Rc<ExclusiveOutput>>,
    exclusive_error: Option<Error>,
    shared_resources: Option<crate::direct3d::programmed::SharedResources>,
    event: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
    keyed_deadline: Option<crate::graphics::BlitCompletion>,
    vblank: Option<crate::graphics::BlitCompletion>,
    dxgi13: dxgi13::Broker,
    core_events: Rc<RefCell<Vec<u32>>>,
    core_handler: Option<Rc<dyn Fn()>>,
    eudc: crate::directwrite::FontCollection,
    font_loader: Rc<canvas::Loader>,
    remote: Rc<canvas::downloads::Source>,
    printer: Option<Box<dyn D2dPrintTarget>>,
    image_services: bool,
    svg_stream: Option<Vec<u8>>,
    metafile: Option<Rc<dyn crate::direct2d::metafile::Source>>,
    metafile_records: Vec<u32>,
    wic: Option<Rc<dyn crate::direct2d::WicSource>>,
    d2d_commands: Vec<&'static str>,
    outlines: Vec<Vec<crate::directwrite::OutlineSegment>>,
    text_runs: Vec<(u64, Vec<u16>)>,
    text_inline: Vec<(u64, Option<u64>)>,
    text_refs: Rc<std::cell::Cell<u32>>,
    substitution: Option<InterfaceRef>,
    analysis_ranges: Vec<(std::ops::Range<u32>, u8)>,
}

impl Guest {
    fn new(width: PointerWidth) -> Self {
        Self {
            width,
            guest_thread: 0,
            shader_cache: None,
            core_events: Default::default(),
            core_handler: None,
            eudc: Default::default(),
            font_loader: Rc::new(canvas::Loader),
            remote: Rc::default(),
            printer: None,
            image_services: false,
            svg_stream: None,
            metafile: None,
            metafile_records: Vec::new(),
            wic: None,
            d2d_commands: Vec::new(),
            outlines: Vec::new(),
            text_runs: Vec::new(),
            text_inline: Vec::new(),
            text_refs: Default::default(),
            analysis_ranges: Vec::new(),
            substitution: None,
            base: if width == PointerWidth::Bits32 {
                0x1000
            } else {
                0x100000000
            },
            memory: vec![0; 1024],
            recycled: None,
            read_oom: None,
            interfaces: HashMap::new(),
            resource12_lookups: Default::default(),
            legacy: HashMap::new(),
            annotation_context: None,
            mapped: false,
            gdi: None,
            gdi_tracks_damage: true,
            desktop: None,
            resizable_window: None,
            window_monitoring: None,
            dxgi_monitor: None,
            dxgi_stereo_modes: Vec::new(),
            exclusive: None,
            exclusive_error: None,
            shared_resources: None,
            event: None,
            keyed_deadline: None,
            vblank: None,
            dxgi13: dxgi13::Broker::default(),
        }
    }

    fn range(&self, address: u64, len: usize) -> Result<std::ops::Range<usize>> {
        let offset =
            usize::try_from(address.checked_sub(self.base).ok_or(POINTER)?).map_err(|_| POINTER)?;
        Ok(offset
            ..offset
                .checked_add(len)
                .filter(|end| *end <= self.memory.len())
                .ok_or(POINTER)?)
    }

    fn store(&mut self, offset: usize, bytes: &[u8]) -> u64 {
        self.memory[offset..offset + bytes.len()].copy_from_slice(bytes);
        self.base + offset as u64
    }
}

impl Host for Guest {
    fn dxgi_presentation_qpc(&self, clock_ns: u64) -> i64 {
        // Use a 10 MHz guest counter to detect direct publication of nanoseconds.
        (clock_ns / 100) as i64
    }

    fn d3d12_resolve_sdk(&mut self, _version: u32, path: u64) -> Result<()> {
        if memory::read::<3>(self, path)? == *b"./\0" {
            Ok(())
        } else {
            Err(Error::UNSUPPORTED)
        }
    }

    fn d3d12_shader_cache(&self) -> Option<&dyn ShaderCache> {
        self.shader_cache.as_deref()
    }
    fn dwrite_eudc_fonts(&mut self, _refresh: bool) -> Result<crate::directwrite::FontCollection> {
        Ok(self.eudc.clone())
    }
    fn dwrite_gdi(&mut self) -> Option<&mut dyn crate::directwrite::GdiHost> {
        self.gdi.is_some().then_some(self)
    }
    fn dwrite_analysis_attributes(
        &mut self,
        _source: u64,
        _positions: std::ops::Range<u32>,
    ) -> Result<AnalysisAttributes> {
        Ok(AnalysisAttributes {
            substitution: self.substitution,
            ..Default::default()
        })
    }
    fn dwrite_analysis_sink(
        &mut self,
        sink: u64,
        positions: std::ops::Range<u32>,
        value: TextAnalysis<'_>,
    ) -> Result<()> {
        if sink != 71 {
            return Err(Error::UNSUPPORTED);
        }
        let marker = match value {
            TextAnalysis::LineBreakpoints(v) => {
                assert_eq!(v.len(), positions.len());
                assert_eq!(v[1] >> 2 & 3, 2);
                assert_eq!(v[3] >> 2 & 3, 3);
                6
            }
            TextAnalysis::Bidi { resolved, .. } => resolved,
            TextAnalysis::Script { no_visual, .. } => u8::from(no_visual),
            TextAnalysis::NumberSubstitution(reference) => {
                assert_eq!(reference, self.substitution);
                5
            }
            TextAnalysis::Orientation { angle, .. } => angle as u8,
        };
        self.analysis_ranges.push((positions, marker));
        Ok(())
    }
    fn dwrite_text_span(
        &mut self,
        source: u64,
        positions: std::ops::Range<u32>,
    ) -> Result<TextSpan> {
        if source == 64 && matches!(positions.start, 5 | 7) && positions.end == 9 {
            return Ok(TextSpan {
                text: if positions.start == 5 {
                    vec![0x41, 0xd83d]
                } else {
                    vec![0xde42, 10]
                },
                locale: "en-US".into(),
            });
        }
        if source != 57 || positions != (5..8) {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(TextSpan {
            text: "HH ".encode_utf16().collect(),
            locale: "en-US".into(),
        })
    }
    fn dwrite_remote_font(
        &mut self,
        base: Option<&str>,
        url: &str,
        referrer: Option<&str>,
        headers: Option<&str>,
    ) -> Result<Rc<crate::directwrite::RemoteFont>> {
        if base != Some("https://example.invalid/")
            || url != "permitted.ttf"
            || referrer.is_some()
            || headers.is_some()
        {
            return Err(crate::directwrite::Error::FILE_NOT_FOUND.into());
        }
        Ok(crate::directwrite::RemoteFont::new(self.remote.clone())?)
    }
    fn dwrite_download_event(&mut self) -> Result<Rc<dyn DwriteEvent>> {
        Ok(self.remote.clone())
    }
    fn dwrite_local_file(
        &mut self,
        path: &str,
        time: Option<u64>,
    ) -> Result<crate::directwrite::FontFile> {
        if path != "local.ttf" || time.is_some_and(|t| t != 0x123456789) {
            return Err(crate::directwrite::Error::FILE_NOT_FOUND.into());
        }
        Ok(crate::directwrite::FontFile::new(
            font_test_data::AHEM,
            0x123456789,
        ))
    }
    fn dwrite_file_loader(
        &mut self,
        address: u64,
    ) -> Result<Rc<dyn crate::directwrite::FileLoader>> {
        if address != 93 {
            return Err(POINTER);
        }
        Ok(self.font_loader.clone())
    }
    fn dwrite_collection_loader(
        &mut self,
        address: u64,
    ) -> Result<Rc<dyn crate::directwrite::CollectionLoader>> {
        if address != 94 {
            return Err(POINTER);
        }
        Ok(self.font_loader.clone())
    }
    fn dwrite_publish_file_loader(
        &mut self,
        loader: &Rc<dyn crate::directwrite::FileLoader>,
        output: u64,
    ) -> Result<()> {
        let known = self.dwrite_file_loader(93)?;
        assert!(Rc::ptr_eq(loader, &known));
        memory::bytes(
            self,
            output,
            &93u64.to_le_bytes()[..memory::pointer_bytes(self)],
        )?;
        Ok(())
    }

    fn dwrite_retain_object(&mut self, address: u64) -> Result<Rc<dyn DwriteObject>> {
        if address != self.base + 740 {
            return Err(POINTER);
        }
        self.text_refs.set(self.text_refs.get() + 1);
        Ok(Rc::new(canvas::ApplicationObject(self.text_refs.clone())))
    }
    fn dwrite_publish_object(
        &mut self,
        address: u64,
        out: u64,
        companion: Option<Write<'_>>,
    ) -> Result<()> {
        let pointer = address.to_le_bytes();
        let write = Write {
            address: out,
            value: Value::Bytes(&pointer[..memory::pointer_bytes(self)]),
        };
        if let Some(extra) = companion {
            self.publish(&[write, extra])?;
        } else {
            self.publish(&[write])?;
        }
        self.text_refs.set(self.text_refs.get() + 1);
        Ok(())
    }

    fn d2d_svg_streams(&mut self) -> Option<&mut dyn D2dSvgStreams> {
        self.svg_stream.as_ref()?;
        Some(self)
    }
    fn d2d_print_target(
        &mut self,
        wic: u64,
        document: u64,
        options: Option<D2dPrintProperties>,
    ) -> Result<Box<dyn D2dPrintTarget>> {
        let target = self.printer.take().ok_or(NOT_IMPLEMENTED)?;
        assert_eq!((wic, document), (11, 12));
        assert_eq!(
            options,
            Some(D2dPrintProperties {
                font_subset: 1,
                raster_dpi: 144.,
                color_space: 1
            })
        );
        Ok(target)
    }
    fn d2d_image_services(&self) -> bool {
        self.image_services
    }

    fn d2d_wic_source(&mut self, address: u64) -> Result<Rc<dyn crate::direct2d::WicSource>> {
        if address != 43 {
            return Err(POINTER);
        }
        self.wic.clone().ok_or(NOT_IMPLEMENTED)
    }

    fn d2d_publish_wic_source(
        &mut self,
        source: &Rc<dyn crate::direct2d::WicSource>,
        output: u64,
    ) -> Result<()> {
        assert!(Rc::ptr_eq(source, &self.d2d_wic_source(43)?));
        memory::bytes(
            self,
            output,
            &43u64.to_le_bytes()[..memory::pointer_bytes(self)],
        )?;
        Ok(())
    }

    fn d2d_gdi_metafile(
        &mut self,
        stream: u64,
    ) -> Result<Rc<dyn crate::direct2d::metafile::Source>> {
        if stream != 67 {
            return Err(POINTER);
        }
        self.metafile.clone().ok_or(NOT_IMPLEMENTED)
    }
    fn d2d_metafile_sink(
        &mut self,
        sink: u64,
    ) -> Result<Box<dyn crate::direct2d::metafile::Sink + '_>> {
        if !matches!(sink, 71 | 72) {
            return Err(POINTER);
        }
        Ok(Box::new(canvas::metafile::Sink(
            &mut self.metafile_records,
            sink == 72,
        )))
    }

    fn d2d_command_sink(
        &mut self,
        sink: u64,
    ) -> Result<Box<dyn crate::direct2d::CommandSink + '_>> {
        if !matches!(sink, 19 | 20) {
            return Err(POINTER);
        }
        Ok(Box::new(canvas::Sink(&mut self.d2d_commands, sink == 20)))
    }

    fn dwrite_glyph_outline(
        &mut self,
        sink: u64,
        outline: &[crate::directwrite::OutlineSegment],
    ) -> Result<()> {
        if sink != 47 {
            return Err(POINTER);
        }
        self.outlines.push(outline.to_vec());
        Ok(())
    }

    fn dwrite_renderer(
        &mut self,
        context: u64,
        renderer: u64,
    ) -> Result<Box<dyn crate::directwrite::TextRenderer + '_>> {
        if renderer != 53 {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(Box::new(canvas::Capture(
            context,
            &mut self.text_runs,
            &mut self.text_inline,
        )))
    }

    fn d3d11_annotations_enabled(&self, context: InterfaceRef) -> bool {
        self.annotation_context == Some(context.id)
    }

    fn guest_thread_id(&self) -> u64 {
        self.guest_thread
    }

    fn dxgi_stereo_display_modes(
        &self,
        target: dxgi::MonitorTarget,
        include_disabled: bool,
    ) -> Result<Vec<dxgi::DisplayMode>> {
        self.dxgi_monitor(target)?;
        Ok(self
            .dxgi_stereo_modes
            .iter()
            .copied()
            .take(if include_disabled { 2 } else { 1 })
            .collect())
    }

    fn dxgi_capture_source(
        &self,
        _target: dxgi::MonitorTarget,
    ) -> Result<Box<dyn dxgi::CaptureSource>> {
        self.desktop
            .as_ref()
            .map(|source| Box::new(source.clone()) as Box<dyn dxgi::CaptureSource>)
            .ok_or(dxgi::Error::UNSUPPORTED.into())
    }

    fn dxgi_retain_queue_event(
        &self,
        handle: u64,
    ) -> Result<std::sync::Arc<dyn Fn() + Send + Sync>> {
        self.event
            .clone()
            .filter(|_| handle == 75)
            .ok_or(Error::INVALID_ARGUMENT)
    }

    fn dxgi_retain_core_window(
        &mut self,
        reference: u64,
    ) -> Result<Box<dyn dxgi::CoreWindowLease>> {
        if reference != self.base + 400 {
            return Err(Error::INVALID_CALL);
        }
        Ok(Box::new(dxgi_surfaces::WindowLease(
            self.dxgi13.target.clone(),
        )))
    }
    fn dxgi_publish_core_window(&mut self, window: u64, iid: [u8; 16], output: u64) -> Result<()> {
        if window != 91 || iid != Interface::Unknown.iid() {
            return Err(NO_INTERFACE);
        }
        let address = (self.base + 400).to_le_bytes();
        memory::bytes(self, output, &address[..memory::pointer_bytes(self)])?;
        self.dxgi13.published += 1;
        Ok(())
    }
    fn dxgi_composition_surface(&mut self, handle: u64) -> Result<Box<dyn dxgi::CoreWindowLease>> {
        if handle != 550 {
            return Err(Error(0x8007_0006));
        }
        Ok(Box::new(dxgi_surfaces::WindowLease(
            self.dxgi13.target.clone(),
        )))
    }

    fn dxgi_register_notification(
        &mut self,
        target: dxgi::NotificationTarget,
        stereo: bool,
    ) -> Result<Box<dyn std::any::Any>> {
        if let dxgi::NotificationTarget::Event(handle) = target {
            self.dxgi_retain_queue_event(handle)?;
        }
        let lease = Rc::new((target, stereo));
        self.dxgi13.queued.push(Rc::downgrade(&lease));
        Ok(Box::new(lease))
    }

    fn dxgi_debug_available(&self) -> bool {
        self.dxgi13.debug
    }

    fn dxgi_publish_debug_interface(&mut self, iid: [u8; 16], output: u64) -> Result<()> {
        if iid != [0xda; 16] {
            return Err(NO_INTERFACE);
        }
        let ptr = (self.base + 800).to_le_bytes();
        memory::bytes(self, output, &ptr[..memory::pointer_bytes(self)])?;
        Ok(())
    }

    fn dxgi_attach_factory_debug_stream(&mut self, factory: &dxgi::Factory) {
        self.dxgi13.debug_factory = Some(factory.clone());
    }

    fn dxgi_frame_latency_handle(&mut self, event: &dxgi::FrameLatencyEvent) -> Result<u64> {
        let handle = self.base + 712;
        self.dxgi13.event = Some(event.clone());
        Ok(handle)
    }

    fn dxgi_wait_for_vblank(
        &self,
        target: dxgi::MonitorTarget,
    ) -> Result<crate::graphics::BlitCompletion> {
        self.dxgi_monitor(target)?;
        self.vblank
            .clone()
            .ok_or(dxgi::Error::NOT_CURRENTLY_AVAILABLE.into())
    }

    fn dxgi_timeout(&self, timeout_ms: u32) -> Result<impl Future<Output = ()> + 'static> {
        assert_eq!(timeout_ms, 4);
        let deadline = self
            .keyed_deadline
            .clone()
            .ok_or(dxgi::Error::UNSUPPORTED)?;
        Ok(async move { deadline.wait().await })
    }

    fn pointer_width(&self) -> PointerWidth {
        self.width
    }
    fn validate_read(&self, address: u64, len: usize) -> Result<()> {
        if self.read_oom == Some(address) {
            return Err(Error::OUT_OF_MEMORY);
        }
        self.range(address, len).map(|_| ())
    }
    fn output_generation(&self, address: u64, _len: usize) -> u64 {
        u64::from(self.recycled == Some(address))
    }
    fn validate_write(&self, address: u64, len: usize) -> Result<()> {
        self.range(address, len).map(|_| ())
    }
    fn read(&self, address: u64, bytes: &mut [u8]) -> Result<()> {
        bytes.copy_from_slice(&self.memory[self.range(address, bytes.len())?]);
        Ok(())
    }
    fn interface(&self, address: u64) -> Result<InterfaceRef> {
        let reference = self.interfaces.get(&address).copied().ok_or(POINTER)?;
        if reference.interface.derives(Interface::Resource12) {
            self.resource12_lookups
                .set(self.resource12_lookups.get() + 1);
        }
        Ok(reference)
    }
    fn dxcore_notification(
        &mut self,
        _: InterfaceRef,
        kind: u32,
        callback: u64,
        context: u64,
    ) -> Result<Rc<dyn Fn()>> {
        if callback != self.base + 600 || context != 99 {
            return Err(POINTER);
        }
        let events = self.core_events.clone();
        let handler = self.core_handler.clone();
        Ok(Rc::new(move || {
            events.borrow_mut().push(kind);
            if let Some(handler) = &handler {
                handler();
            }
        }))
    }
    fn publish(&mut self, writes: &[Write<'_>]) -> Result<()> {
        let size = memory::pointer_bytes(self);
        for write in writes {
            let len = match write.value {
                Value::Bytes(bytes) => bytes.len(),
                Value::Interface(_) => size,
            };
            self.range(write.address, len)?;
        }
        for write in writes {
            let pointer;
            let bytes = match write.value {
                Value::Bytes(bytes) => bytes,
                Value::Interface(reference) => {
                    let address = if let Some(reference) = reference {
                        if let Some((&address, _)) = self
                            .interfaces
                            .iter()
                            .find(|(_, value)| **value == reference)
                        {
                            address
                        } else {
                            let address = self.base + 0x800 + (self.interfaces.len() * size) as u64;
                            self.interfaces.insert(address, reference);
                            address
                        }
                    } else {
                        0
                    };
                    pointer = address.to_le_bytes();
                    &pointer[..size]
                }
            };
            let range = self.range(write.address, bytes.len())?;
            self.memory[range].copy_from_slice(bytes);
            if write.address == self.base + 512 && bytes.len() == 4 {
                self.core_events
                    .borrow_mut()
                    .push(u32::from_le_bytes(bytes.try_into().unwrap()));
            }
        }
        Ok(())
    }
    fn allocate_mapping(&mut self, bytes: &[u8], _: bool) -> Result<u64> {
        if self.mapped || bytes.len() > self.memory.len().saturating_sub(896) {
            return Err(Error::OUT_OF_MEMORY);
        }
        self.mapped = true;
        Ok(self.store(896, bytes))
    }
    fn release_mapping(&mut self, address: u64) {
        assert_eq!(address, self.base + 896);
        assert!(std::mem::replace(&mut self.mapped, false));
    }

    fn dxgi_gdi_available(&self) -> bool {
        self.gdi.is_some()
    }

    fn open_dxgi_dc(
        &mut self,
        pixels: &[u8],
        extent: [u32; 2],
        pitch: u32,
        format: crate::graphics::PixelFormat,
        discard: bool,
    ) -> Result<Box<dyn DxgiDc>> {
        assert!(matches!(extent, [2, 2] | [1024, 1024]));
        assert_eq!(
            (pitch, format),
            (extent[0] * 4, crate::graphics::PixelFormat::Argb8888)
        );
        if !discard {
            assert!(pixels.iter().all(|&byte| byte == 7));
        }
        Ok(Box::new(dxgi_surfaces::TestDc(
            self.gdi.clone().unwrap(),
            self.gdi_tracks_damage,
        )))
    }
    fn window_extent(&self, _: u64) -> Result<[u32; 2]> {
        Ok(self.resizable_window.unwrap_or([640, 480]))
    }

    fn resize_window(&mut self, _: u64, extent: [u32; 2]) -> Result<[u32; 2]> {
        let window = self
            .resizable_window
            .as_mut()
            .ok_or(dxgi::Error::NOT_CURRENTLY_AVAILABLE)?;
        *window = extent;
        Ok(extent)
    }
    fn monitor_dxgi_window(
        &mut self,
        previous: Option<u64>,
        next: Option<(u64, u32)>,
    ) -> Result<()> {
        let state = self
            .window_monitoring
            .as_mut()
            .ok_or(dxgi::Error::NOT_CURRENTLY_AVAILABLE)?;
        assert_eq!(state.map(|(handle, _)| handle), previous);
        *state = next;
        Ok(())
    }

    fn dxgi_monitor(&self, target: dxgi::MonitorTarget) -> Result<dxgi::MonitorDesc> {
        let Some((window, desc)) = self.dxgi_monitor else {
            return Err(match target {
                dxgi::MonitorTarget::Window(_) => dxgi::Error::UNSUPPORTED,
                _ => dxgi::Error::NOT_FOUND,
            }
            .into());
        };
        let listed = match target {
            dxgi::MonitorTarget::AdapterIndex {
                adapter_luid,
                index,
            } => index == 0 && desc.adapter_luid == adapter_luid,
            dxgi::MonitorTarget::Window(handle) => handle == window,
            dxgi::MonitorTarget::Handle {
                adapter_luid,
                handle,
            } => handle == desc.handle && desc.adapter_luid == adapter_luid,
        };
        if !listed {
            return Err(dxgi::Error::NOT_FOUND.into());
        }
        Ok(desc)
    }

    fn acquire_dxgi_fullscreen(
        &mut self,
        window: u64,
        target: &dxgi::MonitorDesc,
    ) -> Result<dxgi::ModeChange<Box<dyn dxgi::FullscreenLease>>> {
        if let Some(error) = self.exclusive_error {
            return Err(error);
        }
        let state = self
            .exclusive
            .as_ref()
            .ok_or(dxgi::Error::NOT_CURRENTLY_AVAILABLE)?;
        assert_eq!(Some((window, *target)), self.dxgi_monitor);
        if state.pending.get() {
            return Ok(dxgi::ModeChange::InProgress);
        }
        assert!(state.claim.replace(Some(target.handle)).is_none());
        Ok(dxgi::ModeChange::Complete(Box::new(TestFullscreen(
            state.clone(),
            target.handle,
        ))))
    }

    fn legacy_shared_resources(&self) -> Option<&crate::direct3d::programmed::SharedResources> {
        self.shared_resources.as_ref()
    }
}

fn ready<F: Future>(future: F) -> F::Output {
    match pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("CPU fixture should complete immediately"),
    }
}

fn factory() -> dxgi::Factory {
    dxgi::Factory::new(vec![dxgi::AdapterDesc::new(1)]).unwrap()
}

#[test]
fn driver_removal_reason_and_noncontinuable_guest_exception_are_distinct() {
    use crate::graphics::{DeviceLoss, DeviceLossReason};

    struct LostBackend(DeviceLoss);
    impl Renderer for LostBackend {
        fn device_loss(&self) -> Option<DeviceLoss> {
            Some(self.0.clone())
        }
        fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
        fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
    }
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        for (flags, reason, expected_flush) in [
            (
                0,
                DeviceLossReason::DriverInternal,
                Err(Error::DEVICE_REMOVED),
            ),
            (1, DeviceLossReason::Removed, Err(Error::DEVICE_REMOVED)),
            (
                1,
                DeviceLossReason::DriverInternal,
                Ok(Completion {
                    value: ReturnValue::NonContinuableException(Error::DRIVER_INTERNAL_ERROR.0),
                    x86_stack_argument_bytes: 0,
                }),
            ),
        ] {
            let mut host = Guest::new(width);
            let mut backend = LostBackend(DeviceLoss::default());
            let factory = factory();
            let device = Device::new(factory.enum_adapter(0).unwrap(), &backend);
            device.set_exception_mode(flags).unwrap();
            let mut process = Process::new(factory);
            let output = host.base + 64;
            process
                .output(
                    &mut host,
                    output,
                    Object::Device(device.clone()),
                    Interface::Device,
                )
                .unwrap();
            let guest_device = memory::pointer(&host, output).unwrap();
            process
                .output(
                    &mut host,
                    output,
                    Object::Immediate(device.immediate_context()),
                    Interface::DeviceContext,
                )
                .unwrap();
            let guest_context = memory::pointer(&host, output).unwrap();
            backend.0.report_reason(reason);
            backend.0.report();

            let device_frame = frame(&mut host, 320, &[guest_device], None);
            let got_reason = ready(process.invoke_frame(
                &mut host,
                &mut backend,
                DeviceMethod::GetDeviceRemovedReason as u32,
                device_frame,
            ))
            .unwrap();
            let hresult = if reason == DeviceLossReason::DriverInternal {
                Error::DRIVER_INTERNAL_ERROR.0
            } else {
                Error::DEVICE_REMOVED.0
            };
            assert_eq!(got_reason.value, ReturnValue::HResult(hresult));

            let context_frame = frame(&mut host, 320, &[guest_context], None);
            assert_eq!(
                ready(process.invoke_frame(
                    &mut host,
                    &mut backend,
                    ContextMethod::Flush as u32,
                    context_frame
                )),
                expected_flush
            );
        }
    }
}

#[test]
fn guest_vertex_and_stream_output_getters_publish_current_bindings_and_exception_mode() {
    use crate::direct3d11::{BufferBind, BufferDesc, BufferUsage, StreamOutputTarget};

    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let mut backend = Backend;
        let mut process = Process::new(factory());
        let device = Device::new(factory().enum_adapter(0).unwrap(), &backend);
        let buffer = |bind| {
            device
                .create_buffer(
                    BufferDesc {
                        byte_width: 64,
                        bind,
                        usage: BufferUsage::Default,
                    },
                    None,
                )
                .unwrap()
        };
        let vertex = buffer(BufferBind::VERTEX);
        let stream = buffer(BufferBind::STREAM_OUTPUT);
        let output = host.base + 64;
        let pointer = memory::pointer_bytes(&host) as u64;
        let context = device.immediate_context();
        context.set_vertex_buffer(30, Some(&vertex), 16, 8).unwrap();
        context
            .set_stream_output_targets(&[
                None,
                Some(StreamOutputTarget {
                    buffer: &stream,
                    offset: 4,
                }),
            ])
            .unwrap();
        process
            .output(
                &mut host,
                output,
                Object::Device(device.clone()),
                Interface::Device,
            )
            .unwrap();
        let guest_device = memory::pointer(&host, output).unwrap();
        process
            .output(
                &mut host,
                output,
                Object::Immediate(context),
                Interface::DeviceContext,
            )
            .unwrap();
        let guest_context = memory::pointer(&host, output).unwrap();
        process
            .output(&mut host, output, Object::Buffer(vertex), Interface::Buffer)
            .unwrap();
        let guest_vertex = memory::pointer(&host, output).unwrap();
        process
            .output(&mut host, output, Object::Buffer(stream), Interface::Buffer)
            .unwrap();
        let guest_stream = memory::pointer(&host, output).unwrap();

        let mut invoke = |host: &mut Guest, this, method, args: &[u64]| {
            ready(process.invoke(host, &mut backend, this, method, args))
        };
        let stride = output + 24;
        let offset = output + 36;
        invoke(
            &mut host,
            guest_context,
            ContextMethod::IAGetVertexBuffers as u32,
            &[30, 2, output, stride, offset],
        )
        .unwrap();
        assert_eq!(memory::pointer(&host, output).unwrap(), guest_vertex);
        assert_eq!(memory::pointer(&host, output + pointer).unwrap(), 0);
        assert_eq!(
            memory::read::<8>(&host, stride).unwrap(),
            [16, 0, 0, 0, 0, 0, 0, 0]
        );
        assert_eq!(
            memory::read::<8>(&host, offset).unwrap(),
            [8, 0, 0, 0, 0, 0, 0, 0]
        );
        assert!(
            invoke(
                &mut host,
                guest_context,
                ContextMethod::IAGetVertexBuffers as u32,
                &[30, 2, output, 1, 0]
            )
            .is_err()
        );
        assert_eq!(memory::pointer(&host, output).unwrap(), guest_vertex);
        invoke(
            &mut host,
            guest_context,
            ContextMethod::SOGetTargets as u32,
            &[2, output],
        )
        .unwrap();
        assert_eq!(memory::pointer(&host, output).unwrap(), 0);
        assert_eq!(
            memory::pointer(&host, output + pointer).unwrap(),
            guest_stream
        );
        assert_eq!(
            invoke(
                &mut host,
                guest_device,
                DeviceMethod::GetExceptionMode as u32,
                &[]
            ),
            Ok(0)
        );
        assert_eq!(
            invoke(
                &mut host,
                guest_device,
                DeviceMethod::SetExceptionMode as u32,
                &[1]
            ),
            Ok(0)
        );
        assert_eq!(
            invoke(
                &mut host,
                guest_device,
                DeviceMethod::SetExceptionMode as u32,
                &[2]
            ),
            Err(Error::INVALID_ARGUMENT)
        );
        assert_eq!(
            invoke(
                &mut host,
                guest_device,
                DeviceMethod::GetExceptionMode as u32,
                &[]
            ),
            Ok(1)
        );
        assert_eq!(device.exception_mode(), 1);
    }
}

#[test]
fn guest_dxgi_shared_handle_reopens_between_processes_until_last_release() {
    let registry = SharedTextures::default();
    let factory = factory();
    let mut backend = Backend;
    let mut producer = Process::with_shared_textures(factory.clone(), registry.clone());
    let mut consumer = Process::with_shared_textures(factory.clone(), registry.clone());
    let mut source = Guest::new(PointerWidth::Bits32);
    let mut dest = Guest::new(PointerWidth::Bits64);
    let source_out = source.base + 128;
    let dest_out = dest.base + 128;
    for (process, host, address) in [
        (&mut producer, &mut source, source_out),
        (&mut consumer, &mut dest, dest_out),
    ] {
        let device = Device::new(factory.enum_adapter(0).unwrap(), &backend);
        process
            .output(host, address, Object::Device(device), Interface::Device)
            .unwrap();
    }
    let source_device = memory::pointer(&source, source_out).unwrap();
    let dest_device = memory::pointer(&dest, dest_out).unwrap();
    let desc = [4u32, 4, 1, 1, 28, 1, 0, 0, 0x28, 0, 2].map(u32::to_le_bytes);
    let desc_address = source.store(0, desc.as_flattened());
    let method = DeviceMethod::CreateTexture2D as u32;
    let entries = producer.entries.len();
    assert_eq!(
        ready(producer.invoke(
            &mut source,
            &mut backend,
            source_device,
            method,
            &[desc_address, 0, 0]
        )),
        Ok(1)
    );
    assert_eq!(producer.entries.len(), entries);
    assert_eq!(registry.registered_handles(), 0);

    let invalid = [4u32, 4, 2, 1, 28, 1, 0, 0, 0x28, 0, 2].map(u32::to_le_bytes);
    let invalid_desc = source.store(400, invalid.as_flattened());
    assert_eq!(
        ready(producer.invoke(
            &mut source,
            &mut backend,
            source_device,
            method,
            &[invalid_desc, 0, 0]
        )),
        Err(Error::INVALID_ARGUMENT)
    );
    let invalid_out = source.base + 1022;
    assert_eq!(
        ready(producer.invoke(
            &mut source,
            &mut backend,
            source_device,
            method,
            &[desc_address, 0, invalid_out]
        )),
        Err(POINTER)
    );
    assert_eq!(registry.registered_handles(), 0);

    ready(producer.invoke(
        &mut source,
        &mut backend,
        source_device,
        5,
        &[desc_address, 0, source_out],
    ))
    .unwrap();
    assert_eq!(registry.registered_handles(), 1);
    let original = memory::pointer(&source, source_out).unwrap();
    let iid = source.store(64, &Interface::DxgiResource.iid());
    ready(producer.invoke(&mut source, &mut backend, original, 0, &[iid, source_out])).unwrap();
    let dxgi = memory::pointer(&source, source_out).unwrap();
    ready(producer.invoke(&mut source, &mut backend, dxgi, 9, &[source_out])).unwrap();
    assert_eq!(memory::pointer(&source, source_out).unwrap(), 0xb0);
    ready(producer.invoke(&mut source, &mut backend, dxgi, 10, &[0xa000_0000])).unwrap();
    assert_eq!(
        ready(producer.invoke(&mut source, &mut backend, original, 9, &[])),
        Ok(0xa000_0000)
    );
    ready(producer.invoke(&mut source, &mut backend, dxgi, 8, &[source_out])).unwrap();
    let handle = memory::pointer(&source, source_out).unwrap();
    assert_ne!(handle, 0);

    let iid = dest.store(0, &Interface::Texture2D.iid());
    let slot = DeviceMethod::OpenSharedResource as u32;
    ready(consumer.invoke(
        &mut dest,
        &mut backend,
        dest_device,
        slot,
        &[handle, iid, dest_out],
    ))
    .unwrap();
    let first = memory::pointer(&dest, dest_out).unwrap();
    let source_id = match producer
        .get(&source, original, Interface::Resource)
        .unwrap()
    {
        Object::Texture2D(texture) => texture.image().id(),
        _ => unreachable!(),
    };
    ready(producer.invoke(&mut source, &mut backend, original, 2, &[])).unwrap();
    ready(producer.invoke(&mut source, &mut backend, dxgi, 2, &[])).unwrap();
    ready(consumer.invoke(
        &mut dest,
        &mut backend,
        dest_device,
        slot,
        &[handle, iid, dest_out],
    ))
    .unwrap();
    let second = memory::pointer(&dest, dest_out).unwrap();
    assert_ne!(first, second);
    for address in [first, second] {
        let Object::Texture2D(texture) = consumer.get(&dest, address, Interface::Resource).unwrap()
        else {
            unreachable!()
        };
        assert_eq!(texture.image().id(), source_id);
        ready(consumer.invoke(&mut dest, &mut backend, address, 10, &[dest_out])).unwrap();
        let offset = (dest_out - dest.base) as usize;
        assert_eq!(&dest.memory[offset..offset + 44], desc.as_flattened());
        assert_eq!(
            ready(consumer.invoke(&mut dest, &mut backend, address, 2, &[])),
            Ok(0)
        );
    }
    assert_eq!(
        ready(consumer.invoke(
            &mut dest,
            &mut backend,
            dest_device,
            slot,
            &[handle, iid, dest_out]
        )),
        Err(Error::INVALID_ARGUMENT)
    );
}

#[test]
fn keyed_mutex_frames_preserve_uint64_keys_and_park_without_borrowing_the_renderer() {
    fn key_frame(host: &mut Guest, receiver: u64, key: u64, timeout: Option<u32>) -> Frame {
        if host.width == PointerWidth::Bits32 {
            let mut words = vec![receiver, key & u32::MAX as u64, key >> 32];
            words.extend(timeout.map(u64::from));
            frame(host, 640, &words, None)
        } else {
            let mut words = vec![receiver, key];
            words.extend(timeout.map(u64::from));
            frame(host, 640, &words, None)
        }
    }

    let key = 0x12ab_45cd_9876_0011;
    for (source_width, dest_width) in [
        (PointerWidth::Bits32, PointerWidth::Bits64),
        (PointerWidth::Bits64, PointerWidth::Bits32),
    ] {
        let factory = factory();
        let registry = SharedTextures::default();
        let mut producer = Process::with_shared_textures(factory.clone(), registry.clone());
        let mut consumer = Process::with_shared_textures(factory.clone(), registry.clone());
        let mut source = Guest::new(source_width);
        let mut dest = Guest::new(dest_width);
        let source_out = source.base + 128;
        let dest_out = dest.base + 128;
        let mut backend = Backend;
        for (process, host, out) in [
            (&mut producer, &mut source, source_out),
            (&mut consumer, &mut dest, dest_out),
        ] {
            let device = Device::new(factory.enum_adapter(0).unwrap(), &backend);
            process
                .output(host, out, Object::Device(device), Interface::Device)
                .unwrap();
        }
        let source_device = memory::pointer(&source, source_out).unwrap();
        let dest_device = memory::pointer(&dest, dest_out).unwrap();
        let desc = [4u32, 4, 1, 1, 87, 1, 0, 0, 0x28, 0, 0x100].map(u32::to_le_bytes);
        let desc = source.store(0, desc.as_flattened());
        ready(producer.invoke(
            &mut source,
            &mut backend,
            source_device,
            DeviceMethod::CreateTexture2D as u32,
            &[desc, 0, source_out],
        ))
        .unwrap();
        let texture = memory::pointer(&source, source_out).unwrap();
        let Object::Texture2D(original) = producer
            .get(&source, texture, Interface::Texture2D)
            .unwrap()
        else {
            unreachable!();
        };
        let token = original.shared_token().unwrap().0;
        let source_iid = source.store(64, &Interface::DxgiKeyedMutex.iid());
        ready(producer.invoke(
            &mut source,
            &mut backend,
            texture,
            0,
            &[source_iid, source_out],
        ))
        .unwrap();
        let source_mutex = memory::pointer(&source, source_out).unwrap();
        let dest_iid = dest.store(64, &Interface::DxgiKeyedMutex.iid());
        ready(consumer.invoke(
            &mut dest,
            &mut backend,
            dest_device,
            DeviceMethod::OpenSharedResource as u32,
            &[token, dest_iid, dest_out],
        ))
        .unwrap();
        let dest_mutex = memory::pointer(&dest, dest_out).unwrap();
        let source_frame = key_frame(&mut source, source_mutex, 0, Some(0));
        let acquired =
            ready(producer.invoke_frame(&mut source, &mut backend, 8, source_frame)).unwrap();
        assert_eq!(acquired.value, ReturnValue::HResult(0));
        assert_eq!(
            acquired.x86_stack_argument_bytes,
            if source_width == PointerWidth::Bits32 {
                16
            } else {
                0
            }
        );
        let dest_poll = key_frame(&mut dest, dest_mutex, key, Some(0));
        assert_eq!(
            ready(consumer.invoke_frame(&mut dest, &mut backend, 8, dest_poll))
                .unwrap()
                .value,
            ReturnValue::HResult(0x102)
        );
        let deadline = crate::graphics::BlitCompletion::default();
        dest.keyed_deadline = Some(deadline.clone());
        let timed_frame = key_frame(&mut dest, dest_mutex, key, Some(4));
        let mut timed = pin!(
            consumer
                .prepare_keyed_acquire(&dest, timed_frame)
                .unwrap()
                .wait()
        );
        let mut cx = Context::from_waker(Waker::noop());
        assert!(timed.as_mut().poll(&mut cx).is_pending());
        deadline.complete();
        let Poll::Ready(Ok(timed_out)) = timed.as_mut().poll(&mut cx) else {
            panic!("finite acquire should complete through the guest deadline");
        };
        assert_eq!(timed_out.value, ReturnValue::HResult(0x102));
        let dest_wait = key_frame(&mut dest, dest_mutex, key, Some(u32::MAX));
        let mut parked = pin!(
            consumer
                .prepare_keyed_acquire(&dest, dest_wait)
                .unwrap()
                .wait()
        );
        assert!(parked.as_mut().poll(&mut cx).is_pending());
        let release = key_frame(&mut source, source_mutex, key, None);
        let released = ready(producer.invoke_frame(&mut source, &mut backend, 9, release)).unwrap();
        assert_eq!(released.value, ReturnValue::HResult(0));
        assert_eq!(
            released.x86_stack_argument_bytes,
            if source_width == PointerWidth::Bits32 {
                12
            } else {
                0
            }
        );
        let Poll::Ready(Ok(acquired)) = parked.as_mut().poll(&mut cx) else {
            panic!("release with the full 64-bit key must wake the matching guest");
        };
        assert_eq!(acquired.value, ReturnValue::HResult(0));
        assert_eq!(
            acquired.x86_stack_argument_bytes,
            if dest_width == PointerWidth::Bits32 {
                16
            } else {
                0
            }
        );
        let release = key_frame(&mut dest, dest_mutex, 0, None);
        assert_eq!(
            ready(consumer.invoke_frame(&mut dest, &mut backend, 9, release))
                .unwrap()
                .value,
            ReturnValue::HResult(0),
        );
    }
}

#[test]
fn guest_opens_legacy_shared_textures_with_distinct_interfaces_and_one_backing() {
    use crate::{direct3d::programmed as d3d9, graphics::PixelFormat};

    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let mut backend = Backend;
        let legacy =
            d3d9::Factory::for_renderer(d3d9::SdkProfile::D3d9Ex, Default::default(), &backend);
        let adapter = dxgi::AdapterDesc::new(legacy.adapter_luid(0).unwrap())
            .with_legacy_id(legacy.adapter_guid(0).unwrap());
        let factory = dxgi::Factory::new(vec![adapter]).unwrap();
        let mut producer = legacy
            .create_device(
                1,
                1,
                d3d9::PresentationParameters::windowed(2, 2, PixelFormat::Xrgb8888),
            )
            .unwrap();
        let mut registry = d3d9::SharedResources::new();
        let (source, token) = registry
            .export_texture(
                &mut producer,
                d3d9::SharedTextureDesc {
                    width: 2,
                    height: 2,
                    format: PixelFormat::Abgr8888,
                    usage: d3d9::Usage(d3d9::Usage::RENDER_TARGET),
                },
            )
            .unwrap();
        host.shared_resources = Some(registry);
        let mut process = Process::new(factory.clone());
        let device = Device::new(factory.enum_adapter(0).unwrap(), &backend);
        let out = host.base + 192;
        let iid = host.store(32, &Interface::Texture2D.iid());
        let bad_iid = host.store(48, &Interface::Buffer.iid());
        process
            .output(&mut host, out, Object::Device(device), Interface::Device)
            .unwrap();
        let device = memory::pointer(&host, out).unwrap();
        let slot = DeviceMethod::OpenSharedResource as u32;
        assert_eq!(
            ready(process.invoke(
                &mut host,
                &mut backend,
                device,
                slot,
                &[token.0, bad_iid, out]
            )),
            Err(NO_INTERFACE)
        );
        assert_eq!(memory::pointer(&host, out).unwrap(), device);
        ready(process.invoke(&mut host, &mut backend, device, slot, &[token.0, iid, out])).unwrap();
        let first = memory::pointer(&host, out).unwrap();
        drop(source);
        ready(process.invoke(&mut host, &mut backend, device, slot, &[token.0, iid, out])).unwrap();
        let second = memory::pointer(&host, out).unwrap();
        assert_ne!(first, second);
        let image_id = |address| match process.get(&host, address, Interface::Texture2D).unwrap() {
            Object::Texture2D(texture) => texture.image().id(),
            _ => unreachable!(),
        };
        assert_eq!(image_id(first), image_id(second));
        for texture in [first, second] {
            assert_eq!(
                ready(process.invoke(&mut host, &mut backend, texture, 2, &[])),
                Ok(0)
            );
        }
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, device, slot, &[token.0, iid, out])),
            Err(Error::INVALID_ARGUMENT)
        );
        assert_eq!(memory::pointer(&host, out).unwrap(), second);
    }
}

#[test]
fn typeless_color_view_descriptors_keep_the_original_guest_resource() {
    use crate::graphics::{PixelFormat, TypedFormat, modern::TextureSupport};

    struct CastViews;
    impl Renderer for CastViews {
        fn modern_texture_support(&self, format: PixelFormat) -> TextureSupport {
            let typed = matches!(
                format,
                PixelFormat::Typed(
                    TypedFormat::Rgba32Float | TypedFormat::Rgba32Uint | TypedFormat::Rgba32Sint
                )
            );
            TextureSupport {
                texture_2d: typed,
                render_target: typed,
                shader_load: typed,
                typed_uav_store: typed,
                ..Default::default()
            }
        }

        fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }

        fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
    }

    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let mut process = Process::new(factory());
        let mut backend = CastViews;
        let out = host.base + 128;
        let desc = host.base + 256;
        let device = Device::new(factory().enum_adapter(0).unwrap(), &backend);
        process
            .output(&mut host, out, Object::Device(device), Interface::Device)
            .unwrap();
        let device = memory::pointer(&host, out).unwrap();
        let args = [4u32, 4, 1, 1, 1, 1, 0, 0, 0xa8, 0, 0].map(u32::to_le_bytes);
        let input = host.store(0, args.as_flattened());
        ready(process.invoke(&mut host, &mut backend, device, 5, &[input, 0, out])).unwrap();
        let texture = memory::pointer(&host, out).unwrap();
        ready(process.invoke(&mut host, &mut backend, texture, 10, &[desc])).unwrap();
        assert_eq!(&host.memory[256..300], args.as_flattened());
        for (slot, words) in [
            (7, [3u32, 4, 0, 1, 0, 0]),
            (9, [4u32, 4, 0, 0, 0, 0]),
            (8, [3u32, 4, 0, 0, 0, 0]),
        ] {
            assert_eq!(
                ready(process.invoke(&mut host, &mut backend, device, slot, &[texture, 0, out])),
                Err(Error::INVALID_ARGUMENT)
            );
            let words = words.map(u32::to_le_bytes);
            let args = host.store(0, words.as_flattened());
            ready(process.invoke(&mut host, &mut backend, device, slot, &[texture, args, out]))
                .unwrap();
            let view = memory::pointer(&host, out).unwrap();
            ready(process.invoke(&mut host, &mut backend, view, 8, &[desc])).unwrap();
            assert_eq!(&host.memory[256..260], words[0].as_slice());
            ready(process.invoke(&mut host, &mut backend, view, 7, &[out])).unwrap();
            assert_eq!(memory::pointer(&host, out).unwrap(), texture);
        }
    }
}

#[test]
fn mip_generation_obeys_guest_creation_flags_and_volume_extents() {
    use crate::graphics::{Image, PixelFormat, modern::TextureSupport};

    #[derive(Default)]
    struct Mips(Vec<Option<f32>>);
    impl Renderer for Mips {
        fn modern_texture_support(&self, format: PixelFormat) -> TextureSupport {
            let supported = format == PixelFormat::Abgr8888;
            TextureSupport {
                texture_1d: supported,
                texture_2d: supported,
                texture_3d: supported,
                shader_load: supported,
                render_target: supported,
                mip: supported,
                mip_autogen: supported,
                ..Default::default()
            }
        }

        fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }

        fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }

        fn generate_mip(
            &mut self,
            _: &Image,
            adjacent: Option<(&Image, f32)>,
            _: &Image,
        ) -> std::result::Result<(), RenderError> {
            self.0.push(adjacent.map(|(_, weight)| weight));
            Ok(())
        }
    }

    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let mut process = Process::new(factory());
        let mut backend = Mips::default();
        let out = host.base + 128;
        let desc = host.base + 256;
        let device = Device::new(factory().enum_adapter(0).unwrap(), &backend);
        process
            .output(
                &mut host,
                out,
                Object::Immediate(device.immediate_context()),
                Interface::DeviceContext,
            )
            .unwrap();
        let context = memory::pointer(&host, out).unwrap();
        process
            .output(&mut host, out, Object::Device(device), Interface::Device)
            .unwrap();
        let device = memory::pointer(&host, out).unwrap();
        for (slot, words) in [
            (4, vec![4, 3, 1, 28, 0, 0x28, 0]),
            (5, vec![4, 4, 3, 1, 28, 1, 0, 0, 0x28, 0]),
            (6, vec![4, 4, 4, 3, 28, 0, 0x28, 0]),
        ] {
            for flags in [0u32, 1] {
                let mut descriptor = words.clone();
                descriptor.push(flags);
                let bytes = descriptor
                    .into_iter()
                    .flat_map(u32::to_le_bytes)
                    .collect::<Vec<_>>();
                let args = host.store(0, &bytes);
                ready(process.invoke(&mut host, &mut backend, device, slot, &[args, 0, out]))
                    .unwrap();
                let texture = memory::pointer(&host, out).unwrap();
                ready(process.invoke(&mut host, &mut backend, texture, 10, &[desc])).unwrap();
                assert_eq!(&host.memory[256..256 + bytes.len()], bytes);
                ready(process.invoke(&mut host, &mut backend, device, 7, &[texture, 0, out]))
                    .unwrap();
                let view = memory::pointer(&host, out).unwrap();
                ready(process.invoke(
                    &mut host,
                    &mut backend,
                    context,
                    ContextMethod::GenerateMips as u32,
                    &[view],
                ))
                .unwrap();
                let expected = match (flags, slot) {
                    (0, _) => &[][..],
                    (_, 6) => &[Some(0.5); 3][..],
                    _ => &[None; 2][..],
                };
                assert_eq!(backend.0, expected);
                backend.0.clear();
            }
        }
    }
}

#[test]
fn created_class_instances_keep_their_class_library_and_offsets() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let mut process = Process::new(factory());
        let mut backend = Backend;
        let out = host.base + 64;
        let desc = host.base + 128;
        let device = Device::new(factory().enum_adapter(0).unwrap(), &backend);
        process
            .output(&mut host, out, Object::Device(device), Interface::Device)
            .unwrap();
        let device = memory::pointer(&host, out).unwrap();
        ready(process.invoke(
            &mut host,
            &mut backend,
            device,
            DeviceMethod::CreateClassLinkage as u32,
            &[out],
        ))
        .unwrap();
        let linkage = memory::pointer(&host, out).unwrap();
        let name = host.store(0, b"Material\0");
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, linkage, 8, &[name, 3, 41, 8, 7, 0])),
            Err(POINTER)
        );
        ready(process.invoke(
            &mut host,
            &mut backend,
            linkage,
            8,
            &[name, 3, 41, 8, 7, out],
        ))
        .unwrap();
        let instance = memory::pointer(&host, out).unwrap();
        assert_eq!(
            host.interface(instance).unwrap().interface(),
            Interface::ClassInstance
        );
        ready(process.invoke(&mut host, &mut backend, instance, 8, &[desc])).unwrap();
        assert_eq!(
            memory::read::<32>(&host, desc).unwrap().as_slice(),
            [0u32, 0, 0, 3, 41, 8, 7, 1]
                .map(u32::to_le_bytes)
                .as_flattened()
        );
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, linkage, 2, &[])),
            Ok(0)
        );
        ready(process.invoke(&mut host, &mut backend, instance, 7, &[out])).unwrap();
        assert_eq!(memory::pointer(&host, out).unwrap(), linkage);
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, linkage, 7, &[name, 0, out])),
            Err(Error::INVALID_ARGUMENT)
        );
        assert_eq!(memory::pointer(&host, out).unwrap(), linkage);
    }
}

#[test]
fn linked_shader_getter_preserves_instance_identity_and_guest_size_width() {
    let bytes = crate::direct3d11::test_dxbc::class_linked_pixel_shader();
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let mut process = Process::new(factory());
        let mut backend = Backend;
        let out = host.base + 64;
        let slots = host.base + 96;
        let count = host.base + 128;
        let code = host.store(256, &bytes);
        let device = Device::new(factory().enum_adapter(0).unwrap(), &backend);
        process
            .output(
                &mut host,
                slots,
                Object::Immediate(device.immediate_context()),
                Interface::DeviceContext,
            )
            .unwrap();
        let context = memory::pointer(&host, slots).unwrap();
        process
            .output(&mut host, out, Object::Device(device), Interface::Device)
            .unwrap();
        let device = memory::pointer(&host, out).unwrap();
        let mut call = |object, slot, arguments: &[u64]| {
            ready(process.invoke(&mut host, &mut backend, object, slot, arguments))
        };
        call(device, DeviceMethod::CreateClassLinkage as u32, &[out]).unwrap();
        let linkage = memory::pointer(&host, out).unwrap();
        let name = host.store(0, b"Named\0");
        let create = DeviceMethod::CreatePixelShader as u32;
        let code_len = bytes.len() as u64;
        assert_eq!(
            ready(process.invoke(
                &mut host,
                &mut backend,
                device,
                create,
                &[code, code_len, linkage, 0]
            )),
            Ok(1)
        );
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, linkage, 7, &[name, 0, out])),
            Err(Error::INVALID_ARGUMENT)
        );
        let invalid = host.base + 1022;
        assert_eq!(
            ready(process.invoke(
                &mut host,
                &mut backend,
                device,
                create,
                &[code, code_len, linkage, invalid]
            )),
            Err(POINTER)
        );
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, linkage, 7, &[name, 0, out])),
            Err(Error::INVALID_ARGUMENT)
        );
        ready(process.invoke(
            &mut host,
            &mut backend,
            device,
            DeviceMethod::CreatePixelShader as u32,
            &[code, bytes.len() as u64, linkage, out],
        ))
        .unwrap();
        let shader = memory::pointer(&host, out).unwrap();
        ready(process.invoke(&mut host, &mut backend, linkage, 7, &[name, 0, out])).unwrap();
        let named = memory::pointer(&host, out).unwrap();
        let pointer_bytes = memory::pointer_bytes(&host);
        host.store(96, &named.to_le_bytes()[..pointer_bytes]);
        host.store(96 + pointer_bytes, &named.to_le_bytes()[..pointer_bytes]);
        let mut call = |object, slot, arguments: &[u64]| {
            ready(process.invoke(&mut host, &mut backend, object, slot, arguments))
        };
        call(
            context,
            ContextMethod::PSSetShader as u32,
            &[shader, slots, 2],
        )
        .unwrap();
        assert_eq!(call(named, 2, &[]), Ok(0));
        assert_eq!(call(shader, 2, &[]), Ok(0));
        host.store(128, &2u32.to_le_bytes());
        ready(process.invoke(
            &mut host,
            &mut backend,
            context,
            ContextMethod::PSGetShader as u32,
            &[out, slots, count],
        ))
        .unwrap();
        assert_eq!(memory::pointer(&host, out).unwrap(), shader);
        assert_eq!(memory::pointer(&host, slots).unwrap(), named);
        assert_eq!(
            memory::pointer(&host, slots + pointer_bytes as u64).unwrap(),
            named
        );
        assert_eq!(memory::read::<4>(&host, count).unwrap(), 2u32.to_le_bytes());
        let text = host.store(192, &[0; 8]);
        host.store(128, &8u64.to_le_bytes()[..pointer_bytes]);
        ready(process.invoke(&mut host, &mut backend, named, 9, &[text, count])).unwrap();
        assert_eq!(memory::pointer(&host, count).unwrap(), 6);
        assert_eq!(memory::read::<6>(&host, text).unwrap(), *b"Named\0");
    }
}

#[test]
fn guest_typeless_depth_and_stencil_views_preserve_descriptors_and_resource_identity() {
    use crate::shaders::ShaderStage;

    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        for (samples, srv_dimension, dsv_dimension) in [(1, 4, 3), (4, 6, 5)] {
            let mut host = Guest::new(width);
            let mut process = Process::new(factory());
            let mut backend = Backend;
            let out = host.base + 64;
            let device = Device::new(factory().enum_adapter(0).unwrap(), &backend);
            let context = device.immediate_context();
            process
                .output(&mut host, out, Object::Device(device), Interface::Device)
                .unwrap();
            let device = memory::pointer(&host, out).unwrap();

            let words = [8, 8, 1, 1, 44, samples, 0, 0, 0x48, 0, 0];
            let desc = words.map(u32::to_le_bytes).concat();
            let input = host.store(0, &desc);
            ready(process.invoke(&mut host, &mut backend, device, 5, &[input, 0, out])).unwrap();
            let texture = memory::pointer(&host, out).unwrap();
            let descriptor = host.base + 128;
            ready(process.invoke(&mut host, &mut backend, texture, 10, &[descriptor])).unwrap();
            assert_eq!(&host.memory[128..172], desc);

            for (slot, view_format, view_dimension, read_desc) in [
                (10, 45, dsv_dimension, 8),
                (7, 46, srv_dimension, 8),
                (7, 47, srv_dimension, 8),
            ] {
                assert_eq!(
                    ready(process.invoke(
                        &mut host,
                        &mut backend,
                        device,
                        slot,
                        &[texture, 0, out]
                    )),
                    Err(Error::INVALID_ARGUMENT)
                );
                let mut view_desc = [view_format, view_dimension, 0, 0, 0, 0];
                if slot == 7 && samples == 1 {
                    view_desc[3] = 1;
                }
                let expected = view_desc.map(u32::to_le_bytes).concat();
                let input = host.store(0, &expected);
                ready(process.invoke(
                    &mut host,
                    &mut backend,
                    device,
                    slot,
                    &[texture, input, out],
                ))
                .unwrap();
                let view = memory::pointer(&host, out).unwrap();
                ready(process.invoke(&mut host, &mut backend, view, read_desc, &[descriptor]))
                    .unwrap();
                assert_eq!(&host.memory[128..152], expected);
                ready(process.invoke(&mut host, &mut backend, view, 7, &[out])).unwrap();
                let resource = memory::pointer(&host, out).unwrap();
                assert_eq!(
                    host.interface(resource).unwrap().id,
                    host.interface(texture).unwrap().id
                );

                let object = process.object(host.interface(view).unwrap()).unwrap();
                match object {
                    Object::DepthStencil(dsv) => {
                        context.set_render_targets(None, Some(dsv)).unwrap()
                    }
                    Object::TextureSrv(srv) => {
                        context
                            .set_shader_resource(ShaderStage::Pixel, 4, Some(srv))
                            .unwrap();
                        assert!(context.shader_resource(ShaderStage::Pixel, 4).is_none());
                        context.set_render_targets(None, None).unwrap();
                        context
                            .set_shader_resource(ShaderStage::Pixel, 4, Some(srv))
                            .unwrap();
                        assert!(context.shader_resource(ShaderStage::Pixel, 4).is_some());
                    }
                    _ => unreachable!(),
                }
                if view_format == 46 {
                    let wrong_format = host.store(
                        0,
                        &[41, view_dimension, 0, 1, 0, 0]
                            .map(u32::to_le_bytes)
                            .concat(),
                    );
                    assert_eq!(
                        ready(process.invoke(
                            &mut host,
                            &mut backend,
                            device,
                            slot,
                            &[texture, wrong_format, out]
                        )),
                        Err(Error::INVALID_ARGUMENT)
                    );
                    let wrong_dimension = host.store(
                        0,
                        &[46, 10 - view_dimension, 0, 1, 0, 0]
                            .map(u32::to_le_bytes)
                            .concat(),
                    );
                    assert_eq!(
                        ready(process.invoke(
                            &mut host,
                            &mut backend,
                            device,
                            slot,
                            &[texture, wrong_dimension, out]
                        )),
                        Err(Error::INVALID_ARGUMENT)
                    );
                    let dsv_desc = host.store(
                        0,
                        &[45, dsv_dimension, 0, 0, 0, 0]
                            .map(u32::to_le_bytes)
                            .concat(),
                    );
                    ready(process.invoke(
                        &mut host,
                        &mut backend,
                        device,
                        10,
                        &[texture, dsv_desc, out],
                    ))
                    .unwrap();
                    let dsv = memory::pointer(&host, out).unwrap();
                    let Object::DepthStencil(dsv) =
                        process.object(host.interface(dsv).unwrap()).unwrap()
                    else {
                        unreachable!()
                    };
                    context.set_render_targets(None, Some(dsv)).unwrap();
                    assert!(context.shader_resource(ShaderStage::Pixel, 4).is_none());
                }
            }
            let read_only = [45, dsv_dimension, 3, 0, 0, 0]
                .map(u32::to_le_bytes)
                .concat();
            let input = host.store(0, &read_only);
            ready(process.invoke(&mut host, &mut backend, device, 10, &[texture, input, out]))
                .unwrap();
            let view = memory::pointer(&host, out).unwrap();
            ready(process.invoke(&mut host, &mut backend, view, 8, &[descriptor])).unwrap();
            assert_eq!(&host.memory[128..152], read_only);
            let unknown = host.store(
                0,
                &[45, dsv_dimension, 4, 0, 0, 0]
                    .map(u32::to_le_bytes)
                    .concat(),
            );
            assert_eq!(
                ready(process.invoke(
                    &mut host,
                    &mut backend,
                    device,
                    10,
                    &[texture, unknown, out]
                )),
                Err(Error::INVALID_ARGUMENT)
            );
        }
    }
}

#[test]
fn guest_depth_arrays_keep_explicit_mip_and_slice_ranges() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let mut process = Process::new(factory());
        let mut backend = Backend;
        let out = host.base + 64;
        let device = Device::new(factory().enum_adapter(0).unwrap(), &backend);
        process
            .output(&mut host, out, Object::Device(device), Interface::Device)
            .unwrap();
        let device = memory::pointer(&host, out).unwrap();
        let descriptor = host.base + 128;
        for (create, resource_desc, srv_kind, dsv_kind, srv_count, first) in [
            (4, vec![4, 2, 3, 44, 0, 0x48, 0, 0], 3, 2, 2, 1),
            (5, vec![4, 4, 2, 3, 44, 1, 0, 0, 0x48, 0, 0], 5, 4, 2, 1),
            (5, vec![4, 4, 2, 12, 44, 1, 0, 0, 0x48, 0, 4], 10, 4, 1, 6),
            (
                5,
                vec![4, 4, 2, 12, 44, 1, 0, 0, 0x48, 0, 0x84],
                10,
                4,
                1,
                6,
            ),
        ] {
            let resource_desc: Vec<u8> = resource_desc
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect();
            let input = host.store(0, &resource_desc);
            ready(process.invoke(&mut host, &mut backend, device, create, &[input, 0, out]))
                .unwrap();
            let texture = memory::pointer(&host, out).unwrap();
            ready(process.invoke(&mut host, &mut backend, texture, 10, &[descriptor])).unwrap();
            assert_eq!(&host.memory[128..128 + resource_desc.len()], resource_desc);
            for (slot, words) in [
                (7, [47, srv_kind, 1, 1, first, srv_count]),
                (10, [45, dsv_kind, 0, 1, first, 2]),
            ] {
                let bytes = words.map(u32::to_le_bytes).concat();
                let input = host.store(0, &bytes);
                ready(process.invoke(
                    &mut host,
                    &mut backend,
                    device,
                    slot,
                    &[texture, input, out],
                ))
                .unwrap();
                let view = memory::pointer(&host, out).unwrap();
                ready(process.invoke(&mut host, &mut backend, view, 8, &[descriptor])).unwrap();
                assert_eq!(&host.memory[128..152], bytes);
            }
        }
    }
}

#[test]
fn guest_msaa_depth_array_get_desc_preserves_slice_offset_and_count() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let mut process = Process::new(factory());
        let mut backend = Backend;
        let out = host.base + 64;
        let device = Device::new(factory().enum_adapter(0).unwrap(), &backend);
        process
            .output(&mut host, out, Object::Device(device), Interface::Device)
            .unwrap();
        let device = memory::pointer(&host, out).unwrap();

        let texture = [4, 4, 1, 3, 44, 4, 0, 0, 0x48, 0, 0]
            .map(u32::to_le_bytes)
            .concat();
        let input = host.store(0, &texture);
        ready(process.invoke(&mut host, &mut backend, device, 5, &[input, 0, out])).unwrap();
        let texture = memory::pointer(&host, out).unwrap();
        let descriptor = host.base + 128;
        for (slot, words) in [(7, [46, 7, 1, 2, 0, 0]), (10, [45, 6, 1, 1, 2, 0])] {
            let bytes = words.map(u32::to_le_bytes).concat();
            let input = host.store(0, &bytes);
            ready(process.invoke(
                &mut host,
                &mut backend,
                device,
                slot,
                &[texture, input, out],
            ))
            .unwrap();
            let view = memory::pointer(&host, out).unwrap();
            ready(process.invoke(&mut host, &mut backend, view, 8, &[descriptor])).unwrap();
            assert_eq!(&host.memory[128..152], bytes);
        }
    }
}

#[test]
fn guest_msaa_color_array_views_round_trip_explicit_slices() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let mut process = Process::new(factory());
        let mut backend = Backend;
        let out = host.base + 64;
        let device = Device::new(factory().enum_adapter(0).unwrap(), &backend);
        process
            .output(&mut host, out, Object::Device(device), Interface::Device)
            .unwrap();
        let device = memory::pointer(&host, out).unwrap();

        let texture = [4, 4, 1, 3, 28, 4, 0, 0, 0x28, 0, 0]
            .map(u32::to_le_bytes)
            .concat();
        let input = host.store(0, &texture);
        ready(process.invoke(&mut host, &mut backend, device, 5, &[input, 0, out])).unwrap();
        let texture = memory::pointer(&host, out).unwrap();
        let descriptor = host.base + 128;
        let rtv = [28, 7, 1, 2, 0].map(u32::to_le_bytes).concat();
        let input = host.store(0, &rtv);
        ready(process.invoke(&mut host, &mut backend, device, 9, &[texture, input, out])).unwrap();
        let view = memory::pointer(&host, out).unwrap();
        ready(process.invoke(&mut host, &mut backend, view, 8, &[descriptor])).unwrap();
        assert_eq!(&host.memory[128..148], rtv);
        ready(process.invoke(&mut host, &mut backend, device, 9, &[texture, 0, out])).unwrap();
        let view = memory::pointer(&host, out).unwrap();
        ready(process.invoke(&mut host, &mut backend, view, 8, &[descriptor])).unwrap();
        assert_eq!(
            &host.memory[128..148],
            [28, 7, 0, 3, 0].map(u32::to_le_bytes).concat()
        );
        for (first, count) in [(0, 0), (2, 2), (1, u32::MAX)] {
            let bytes = [28, 7, first, count, 0].map(u32::to_le_bytes).concat();
            let input = host.store(0, &bytes);
            assert_eq!(
                ready(process.invoke(&mut host, &mut backend, device, 9, &[texture, input, out])),
                Err(Error::INVALID_ARGUMENT),
            );
            assert_eq!(memory::pointer(&host, out).unwrap(), view);
        }
        let srv = [28, 7, 1, 2, 0, 0].map(u32::to_le_bytes).concat();
        let input = host.store(0, &srv);
        ready(process.invoke(&mut host, &mut backend, device, 7, &[texture, input, out])).unwrap();
        let view = memory::pointer(&host, out).unwrap();
        ready(process.invoke(&mut host, &mut backend, view, 8, &[descriptor])).unwrap();
        assert_eq!(&host.memory[128..152], srv);
    }
}

#[test]
fn guest_volume_render_targets_keep_the_resource_and_normalize_w_slices() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let mut process = Process::new(factory());
        let mut backend = Backend;
        let out = host.base + 64;
        let desc_out = host.base + 128;
        let device = Device::new(factory().enum_adapter(0).unwrap(), &backend);
        process
            .output(&mut host, out, Object::Device(device), Interface::Device)
            .unwrap();
        let device = memory::pointer(&host, out).unwrap();
        let texture_desc = [4, 4, 6, 3, 28, 0, 0x28, 0, 0]
            .map(u32::to_le_bytes)
            .concat();
        let desc = host.store(0, &texture_desc);
        ready(process.invoke(
            &mut host,
            &mut backend,
            device,
            DeviceMethod::CreateTexture3D as u32,
            &[desc, 0, out],
        ))
        .unwrap();
        let resource = memory::pointer(&host, out).unwrap();
        let explicit = [0, 8, 1, 1, u32::MAX].map(u32::to_le_bytes).concat();
        let desc = host.store(0, &explicit);

        for (desc, expected) in [(desc, [28, 8, 1, 1, 2]), (0, [28, 8, 0, 0, 6])] {
            assert_eq!(
                ready(process.invoke(
                    &mut host,
                    &mut backend,
                    device,
                    DeviceMethod::CreateRenderTargetView as u32,
                    &[resource, desc, 0]
                )),
                Ok(1)
            );
            ready(process.invoke(
                &mut host,
                &mut backend,
                device,
                DeviceMethod::CreateRenderTargetView as u32,
                &[resource, desc, out],
            ))
            .unwrap();
            let rtv = memory::pointer(&host, out).unwrap();
            ready(process.invoke(&mut host, &mut backend, rtv, 8, &[desc_out])).unwrap();
            assert_eq!(
                &host.memory[128..148],
                expected.map(u32::to_le_bytes).concat()
            );
            ready(process.invoke(&mut host, &mut backend, rtv, 7, &[out])).unwrap();
            assert_eq!(memory::pointer(&host, out).unwrap(), resource);
            ready(process.invoke(&mut host, &mut backend, resource, 7, &[desc_out])).unwrap();
            assert_eq!(&host.memory[128..132], &4u32.to_le_bytes());
        }
        for (kind, mip, first, count) in [
            (4, 1, 0, 1),
            (8, 3, 0, 1),
            (8, 1, 3, u32::MAX),
            (8, 1, 1, 0),
            (8, 1, 1, 3),
            (8, 1, u32::MAX, 2),
        ] {
            let invalid = [28, kind, mip, first, count].map(u32::to_le_bytes).concat();
            let invalid = host.store(0, &invalid);
            assert_eq!(
                ready(process.invoke(
                    &mut host,
                    &mut backend,
                    device,
                    DeviceMethod::CreateRenderTargetView as u32,
                    &[resource, invalid, out]
                )),
                Err(Error::INVALID_ARGUMENT)
            );
            assert_eq!(memory::pointer(&host, out).unwrap(), resource);
        }
    }
}

#[test]
fn guest_fully_typed_back_buffer_exposes_default_and_cast_views() {
    use crate::{
        dxgi::{Output, SwapChainDesc, SwapEffect},
        graphics::PixelFormat,
    };

    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let factory = factory();
        let mut process = Process::new(factory.clone());
        let mut backend = Backend;
        let device = Device::new(factory.enum_adapter(0).unwrap(), &backend);
        let mut chain = ready(factory.create_swap_chain(
            device.dxgi_device(),
            &mut backend,
            SwapChainDesc {
                width: 2,
                height: 1,
                format: PixelFormat::Abgr8888,
                output: Output::Headless,
                buffer_count: 2,
                effect: SwapEffect::Sequential,
            },
        ))
        .unwrap();
        let write_only = device
            .texture_from_back_buffer(chain.get_buffer(0).unwrap())
            .unwrap();
        assert!(matches!(
            device.create_shader_resource_view(&write_only, 0, 1),
            Err(Error::INVALID_ARGUMENT)
        ));
        drop(write_only);
        chain.set_creation_details(dxgi::SwapChainDetails {
            usage: 0x30,
            ..Default::default()
        });
        let previous = device
            .texture_from_back_buffer(chain.get_buffer(1).unwrap())
            .unwrap();
        let resource_view = device
            .create_shader_resource_view(&previous, 0, u32::MAX)
            .unwrap();
        let before = resource_view.1.levels()[0].id();
        assert!(
            matches!(&resource_view.resource(), super::super::TextureResource::Texture2D(resource) if resource.same_object(&previous))
        );
        assert_eq!(
            previous.desc().bind,
            super::super::TextureBind::SHADER_RESOURCE
        );
        ready(chain.present(&mut backend, 0, 0)).unwrap();
        assert_ne!(resource_view.1.levels()[0].id(), before);
        let texture = device
            .texture_from_back_buffer(chain.get_buffer(0).unwrap())
            .unwrap();
        let out = host.base + 64;
        let metadata = host.base + 128;
        process
            .output(&mut host, out, Object::Device(device), Interface::Device)
            .unwrap();
        let device = memory::pointer(&host, out).unwrap();
        process
            .output(
                &mut host,
                out,
                Object::Texture2D(texture),
                Interface::Texture2D,
            )
            .unwrap();
        let texture = memory::pointer(&host, out).unwrap();
        let srgb = host.store(0, &[29u32, 4, 0, 0, 0].map(u32::to_le_bytes).concat());
        for (desc, expected) in [(0, 28), (srgb, 29)] {
            ready(process.invoke(
                &mut host,
                &mut backend,
                device,
                DeviceMethod::CreateRenderTargetView as u32,
                &[texture, desc, out],
            ))
            .unwrap();
            let view = memory::pointer(&host, out).unwrap();
            ready(process.invoke(&mut host, &mut backend, view, 8, &[metadata])).unwrap();
            assert_eq!(
                u32::from_le_bytes(memory::read(&host, metadata).unwrap()),
                expected
            );
            ready(process.invoke(&mut host, &mut backend, view, 7, &[out])).unwrap();
            assert_eq!(memory::pointer(&host, out).unwrap(), texture);
        }
    }
}

#[test]
fn guest_xr_texture_keeps_desc_and_requires_typed_render_view() {
    use crate::direct3d11::queries::{
        FORMAT_BACK_BUFFER_CAST, FORMAT_CPU_LOCKABLE, FORMAT_DISPLAY,
    };

    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let mut process = Process::new(factory());
        let mut backend = Backend;
        let device = Device::new(factory().enum_adapter(0).unwrap(), &backend);
        let out = host.base + 64;
        let metadata = host.base + 128;
        process
            .output(&mut host, out, Object::Device(device), Interface::Device)
            .unwrap();
        let device = memory::pointer(&host, out).unwrap();
        let mut invoke = |host: &mut Guest, object, slot, args: &[u64]| {
            ready(process.invoke(host, &mut backend, object, slot, args))
        };
        invoke(
            &mut host,
            device,
            DeviceMethod::CheckFormatSupport as u32,
            &[89, metadata],
        )
        .unwrap();
        let support = u32::from_le_bytes(memory::read(&host, metadata).unwrap());
        let expected = FORMAT_CPU_LOCKABLE | FORMAT_BACK_BUFFER_CAST | FORMAT_DISPLAY;
        assert_eq!(support & expected, expected);
        let desc = host.store(
            0,
            &[2u32, 1, 1, 1, 89, 1, 0, 0, 0x20, 0, 0]
                .map(u32::to_le_bytes)
                .concat(),
        );
        invoke(
            &mut host,
            device,
            DeviceMethod::CreateTexture2D as u32,
            &[desc, 0, out],
        )
        .unwrap();
        let texture = memory::pointer(&host, out).unwrap();
        invoke(&mut host, texture, 10, &[metadata]).unwrap();
        assert_eq!(
            u32::from_le_bytes(memory::read(&host, metadata + 16).unwrap()),
            89
        );
        let create = DeviceMethod::CreateRenderTargetView as u32;
        assert_eq!(
            invoke(&mut host, device, create, &[texture, 0, out]),
            Err(Error::INVALID_ARGUMENT)
        );
        for format in [24u32, 25] {
            let desc = host.store(0, &[format, 4, 0, 0, 0].map(u32::to_le_bytes).concat());
            invoke(&mut host, device, create, &[texture, desc, out]).unwrap();
            let view = memory::pointer(&host, out).unwrap();
            invoke(&mut host, view, 8, &[metadata]).unwrap();
            assert_eq!(
                u32::from_le_bytes(memory::read(&host, metadata).unwrap()),
                format
            );
            invoke(&mut host, view, 7, &[out]).unwrap();
            assert_eq!(memory::pointer(&host, out).unwrap(), texture);
        }
    }
}

#[test]
fn guest_copies_depth_storage_into_color_typeless_staging() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let mut process = Process::new(factory());
        let mut backend = Backend;
        let out = host.base + 64;
        let map_out = host.base + 128;
        let device = Device::new(factory().enum_adapter(0).unwrap(), &backend);
        process
            .output(
                &mut host,
                out,
                Object::Immediate(device.immediate_context()),
                Interface::DeviceContext,
            )
            .unwrap();
        let context = memory::pointer(&host, out).unwrap();
        process
            .output(&mut host, out, Object::Device(device), Interface::Device)
            .unwrap();
        let device = memory::pointer(&host, out).unwrap();
        let pointer = memory::pointer_bytes(&host);
        let float_bytes = [0.25f32.to_le_bytes(), 0.625f32.to_le_bytes()].concat();
        for (depth, typeless, data) in [
            (55, 53, [0x23, 0x81, 0x21, 0x7f].as_slice()),
            (40, 39, float_bytes.as_slice()),
        ] {
            let pixels = host.store(384, data);
            let mut initial = pixels.to_le_bytes()[..pointer].to_vec();
            initial.extend_from_slice(&[data.len() as u32; 2].map(u32::to_le_bytes).concat());
            let initial = host.store(320, &initial);
            let mut texture = |format, initial| {
                let desc = host.store(
                    0,
                    &[2u32, 1, 1, 1, format, 1, 0, 3, 0, 0x30000, 0]
                        .map(u32::to_le_bytes)
                        .concat(),
                );
                ready(process.invoke(
                    &mut host,
                    &mut backend,
                    device,
                    DeviceMethod::CreateTexture2D as u32,
                    &[desc, initial, out],
                ))
                .unwrap();
                memory::pointer(&host, out).unwrap()
            };
            let source = texture(depth, initial);
            let dest = texture(typeless, 0);
            ready(process.invoke(
                &mut host,
                &mut backend,
                context,
                ContextMethod::CopyResource as u32,
                &[dest, source],
            ))
            .unwrap();
            ready(process.invoke(
                &mut host,
                &mut backend,
                context,
                ContextMethod::Map as u32,
                &[dest, 0, 1, 0, map_out],
            ))
            .unwrap();
            let mapped = memory::pointer(&host, map_out).unwrap();
            assert_eq!(memory::read_vec(&host, mapped, data.len()).unwrap(), data);
            ready(process.invoke(
                &mut host,
                &mut backend,
                context,
                ContextMethod::Unmap as u32,
                &[dest, 0],
            ))
            .unwrap();
        }
    }
}

#[test]
fn guest_depth_staging_maps_preserve_requested_format_and_packing() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let mut process = Process::new(factory());
        let mut backend = Backend;
        let out = host.base + 64;
        let map_out = host.base + 128;
        let desc_out = host.base + 192;
        let device = Device::new(factory().enum_adapter(0).unwrap(), &backend);
        process
            .output(
                &mut host,
                out,
                Object::Immediate(device.immediate_context()),
                Interface::DeviceContext,
            )
            .unwrap();
        let context = memory::pointer(&host, out).unwrap();
        process
            .output(&mut host, out, Object::Device(device), Interface::Device)
            .unwrap();
        let device = memory::pointer(&host, out).unwrap();
        let format_offset = |one_dimensional| if one_dimensional { 12 } else { 16 };
        let pointer = memory::pointer_bytes(&host);
        let make_source = |host: &mut Guest, bytes| {
            let data = host.store(256, bytes);
            let mut initial = data.to_le_bytes()[..pointer].to_vec();
            initial.extend_from_slice(&[8u32, 8].map(u32::to_le_bytes).concat());
            host.store(320, &initial)
        };
        let expected = [0x34, 0x12, 0xff, 0x32, 0x54, 0xcd, 0xab, 0x99];
        let initial = make_source(&mut host, &expected);
        for one_dimensional in [true, false] {
            for format in [44u32, 45, 46, 47] {
                let desc = if one_dimensional {
                    vec![2, 1, 1, format, 3, 0, 0x30000, 0]
                } else {
                    vec![2, 1, 1, 1, format, 1, 0, 3, 0, 0x30000, 0]
                };
                let desc = host.store(
                    0,
                    &desc
                        .into_iter()
                        .flat_map(u32::to_le_bytes)
                        .collect::<Vec<_>>(),
                );
                let method = if one_dimensional {
                    DeviceMethod::CreateTexture1D
                } else {
                    DeviceMethod::CreateTexture2D
                };
                ready(process.invoke(
                    &mut host,
                    &mut backend,
                    device,
                    method as u32,
                    &[desc, initial, out],
                ))
                .unwrap();
                let resource = memory::pointer(&host, out).unwrap();
                ready(process.invoke(&mut host, &mut backend, resource, 10, &[desc_out])).unwrap();
                assert_eq!(
                    u32::from_le_bytes(
                        memory::read(&host, desc_out + format_offset(one_dimensional)).unwrap()
                    ),
                    format
                );
                for (map_mode, bytes) in [(3, expected), (1, [0x53; 8])] {
                    ready(process.invoke(
                        &mut host,
                        &mut backend,
                        context,
                        ContextMethod::Map as u32,
                        &[resource, 0, map_mode, 0, map_out],
                    ))
                    .unwrap();
                    let mapping = memory::pointer(&host, map_out).unwrap();
                    assert_eq!(memory::read_vec(&host, mapping, 8).unwrap(), bytes);
                    if map_mode == 3 {
                        host.store(896, &[0x53; 8]);
                    }
                    ready(process.invoke(
                        &mut host,
                        &mut backend,
                        context,
                        ContextMethod::Unmap as u32,
                        &[resource, 0],
                    ))
                    .unwrap();
                }
            }
        }
    }
}

#[test]
fn guest_volume_maps_and_copies_preserve_depth_pitch_and_regions() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let mut process = Process::new(factory());
        let mut backend = Backend;
        let out = host.base + 64;
        let map_out = host.base + 128;
        let device = Device::new(factory().enum_adapter(0).unwrap(), &backend);
        process
            .output(
                &mut host,
                out,
                Object::Immediate(device.immediate_context()),
                Interface::DeviceContext,
            )
            .unwrap();
        let ctx = memory::pointer(&host, out).unwrap();
        process
            .output(&mut host, out, Object::Device(device), Interface::Device)
            .unwrap();
        let device = memory::pointer(&host, out).unwrap();
        let desc = host.store(
            0,
            &[2u32, 2, 3, 2, 42, 3, 0, 0x30000, 0]
                .map(u32::to_le_bytes)
                .concat(),
        );
        let mut volume = || {
            ready(process.invoke(
                &mut host,
                &mut backend,
                device,
                DeviceMethod::CreateTexture3D as u32,
                &[desc, 0, out],
            ))
            .unwrap();
            memory::pointer(&host, out).unwrap()
        };
        let source = volume();
        let dest = volume();
        let mut update = [0xee; 72];
        for value in 0..12usize {
            let offset = (value / 4) * 24 + (value / 2 % 2) * 12 + (value % 2) * 4;
            update[offset..offset + 4].copy_from_slice(&((value + 1) as u32).to_le_bytes());
        }
        let data = host.store(256, &update);
        ready(process.invoke(
            &mut host,
            &mut backend,
            ctx,
            ContextMethod::UpdateSubresource as u32,
            &[source, 0, 0, data, 12, 24],
        ))
        .unwrap();
        ready(process.invoke(
            &mut host,
            &mut backend,
            ctx,
            ContextMethod::CopyResource as u32,
            &[dest, source],
        ))
        .unwrap();
        let box_3d = host.store(0, &[0u32, 0, 0, 1, 2, 1].map(u32::to_le_bytes).concat());
        ready(process.invoke(
            &mut host,
            &mut backend,
            ctx,
            ContextMethod::CopySubresourceRegion as u32,
            &[dest, 0, 1, 0, 1, source, 0, box_3d],
        ))
        .unwrap();
        ready(process.invoke(
            &mut host,
            &mut backend,
            ctx,
            ContextMethod::Map as u32,
            &[dest, 0, 3, 0, map_out],
        ))
        .unwrap();
        let map = memory::pointer(&host, map_out).unwrap();
        let pointer = memory::pointer_bytes(&host);
        assert_eq!(
            &host.memory[128 + pointer..136 + pointer],
            [8u32, 16].map(u32::to_le_bytes).concat()
        );
        let mut expected = [1u32, 2, 3, 4, 5, 1, 7, 3, 9, 10, 11, 12];
        assert_eq!(
            memory::read_vec(&host, map, 48).unwrap(),
            expected.map(u32::to_le_bytes).concat()
        );
        assert_eq!(
            ready(process.invoke(
                &mut host,
                &mut backend,
                ctx,
                ContextMethod::CopyResource as u32,
                &[dest, source]
            )),
            Err(Error::INVALID_CALL)
        );
        assert_eq!(
            ready(process.invoke(
                &mut host,
                &mut backend,
                ctx,
                ContextMethod::Unmap as u32,
                &[dest, 1]
            )),
            Err(Error::INVALID_CALL)
        );
        expected[9] = 0xa247_4510;
        host.store(896 + 9 * 4, &expected[9].to_le_bytes());
        ready(process.invoke(
            &mut host,
            &mut backend,
            ctx,
            ContextMethod::Unmap as u32,
            &[dest, 0],
        ))
        .unwrap();
        ready(process.invoke(
            &mut host,
            &mut backend,
            ctx,
            ContextMethod::Map as u32,
            &[dest, 0, 1, 0, map_out],
        ))
        .unwrap();
        let map = memory::pointer(&host, map_out).unwrap();
        assert_eq!(
            memory::read_vec(&host, map, 48).unwrap(),
            expected.map(u32::to_le_bytes).concat()
        );
        ready(process.invoke(
            &mut host,
            &mut backend,
            ctx,
            ContextMethod::Unmap as u32,
            &[dest, 0],
        ))
        .unwrap();
    }
}

#[test]
fn guest_deferred_volume_discard_replays_its_snapshot() {
    use crate::{
        direct3d11::{CpuAccess, Texture3DDesc, TextureBind, TextureUsage},
        graphics::{PixelFormat, TypedFormat},
    };

    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let mut process = Process::new(factory());
        let mut backend = Backend;
        let out = host.base + 64;
        let mapped = host.base + 128;
        let device = Device::new(factory().enum_adapter(0).unwrap(), &backend);
        let desc = Texture3DDesc {
            width: 1,
            height: 1,
            depth: 2,
            mip_levels: 1,
            format: PixelFormat::Typed(TypedFormat::R32Uint),
            bind: TextureBind::SHADER_RESOURCE,
            usage: TextureUsage::Dynamic,
        };
        let source = device.create_texture_3d(desc, None).unwrap();
        let staging = device
            .create_texture_3d(
                Texture3DDesc {
                    bind: TextureBind(0),
                    usage: TextureUsage::Staging(CpuAccess::Read),
                    ..desc
                },
                None,
            )
            .unwrap();
        let mut publish = |object, interface| {
            process.output(&mut host, out, object, interface).unwrap();
            memory::pointer(&host, out).unwrap()
        };
        let immediate = publish(
            Object::Immediate(device.immediate_context()),
            Interface::DeviceContext,
        );
        let deferred = publish(
            Object::Deferred(Rc::new(RefCell::new(
                device.create_deferred_context().unwrap(),
            ))),
            Interface::DeviceContext,
        );
        let source = publish(Object::Texture3D(source), Interface::Texture3D);
        let staging = publish(Object::Texture3D(staging), Interface::Texture3D);
        let mut invoke = |host: &mut Guest, context, method, args: &[u64]| {
            ready(process.invoke(host, &mut backend, context, method as u32, args))
        };
        assert_eq!(
            invoke(
                &mut host,
                deferred,
                ContextMethod::Map,
                &[source, 0, 5, 0, mapped]
            ),
            Err(Error::INVALID_ARGUMENT)
        );
        invoke(
            &mut host,
            deferred,
            ContextMethod::Map,
            &[source, 0, 4, 0, mapped],
        )
        .unwrap();
        let pointer = memory::pointer_bytes(&host);
        assert_eq!(
            &host.memory[128 + pointer..136 + pointer],
            [4u32, 4].map(u32::to_le_bytes).concat()
        );
        let map = memory::pointer(&host, mapped).unwrap();
        let expected: [u8; 8] = [0xaabb_ccdd_u32, 0xff12_3456]
            .map(u32::to_le_bytes)
            .concat()
            .try_into()
            .unwrap();
        assert_eq!(map, host.store(896, &expected));
        invoke(&mut host, deferred, ContextMethod::Unmap, &[source, 0]).unwrap();
        host.store(896, &[0xff; 8]);
        invoke(
            &mut host,
            deferred,
            ContextMethod::FinishCommandList,
            &[0, out],
        )
        .unwrap();
        let list = memory::pointer(&host, out).unwrap();
        for expected in [[0; 8], expected, expected] {
            invoke(
                &mut host,
                immediate,
                ContextMethod::CopyResource,
                &[staging, source],
            )
            .unwrap();
            invoke(
                &mut host,
                immediate,
                ContextMethod::Map,
                &[staging, 0, 1, 0, mapped],
            )
            .unwrap();
            let map = memory::pointer(&host, mapped).unwrap();
            assert_eq!(memory::read_vec(&host, map, 8).unwrap(), expected);
            invoke(&mut host, immediate, ContextMethod::Unmap, &[staging, 0]).unwrap();
            invoke(
                &mut host,
                immediate,
                ContextMethod::ExecuteCommandList,
                &[list, 0],
            )
            .unwrap();
        }
    }
}

#[test]
fn guest_fixed_sample_quality_round_trips_for_color_and_typeless_depth() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let mut process = Process::new(factory());
        let mut backend = Backend;
        let out = host.base + 64;
        let device = Device::new(factory().enum_adapter(0).unwrap(), &backend);
        for format in [44, 45, 46, 47] {
            assert_eq!(device.check_multisample_quality_levels(format, 4), Ok(1));
        }
        process
            .output(&mut host, out, Object::Device(device), Interface::Device)
            .unwrap();
        let device = memory::pointer(&host, out).unwrap();
        let descriptor = host.base + 128;

        for (format, bind) in [(28, 0x28), (44, 0x48)] {
            for (samples, quality) in [
                (1, u32::MAX),
                (1, u32::MAX - 1),
                (4, u32::MAX),
                (4, u32::MAX - 1),
            ] {
                let desc = [2, 2, 1, 1, format, samples, quality, 0, bind, 0, 0]
                    .map(u32::to_le_bytes)
                    .concat();
                let input = host.store(0, &desc);
                ready(process.invoke(&mut host, &mut backend, device, 5, &[input, 0, out]))
                    .unwrap();
                let texture = memory::pointer(&host, out).unwrap();
                ready(process.invoke(&mut host, &mut backend, texture, 10, &[descriptor])).unwrap();
                assert_eq!(&host.memory[128..172], desc);
            }
        }
        let desc = [2, 2, 1, 1, 28, 4, 1, 0, 0x28, 0, 0]
            .map(u32::to_le_bytes)
            .concat();
        let input = host.store(0, &desc);
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, device, 5, &[input, 0, out])),
            Err(Error::INVALID_ARGUMENT)
        );
    }
}

#[test]
fn guest_rasterizer_depth_options_round_trip_and_share_com_identity() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let mut process = Process::new(factory());
        let mut backend = Backend;
        let out = host.base + 64;
        let device = Device::new(factory().enum_adapter(0).unwrap(), &backend);
        process
            .output(&mut host, out, Object::Device(device), Interface::Device)
            .unwrap();
        let device = memory::pointer(&host, out).unwrap();
        for (clip, clamp, multisample, line_antialias) in [(0, -0.125_f32, 0, 1), (1, 0.25, 1, 0)] {
            let words = [
                if line_antialias == 0 { 3u32 } else { 2u32 },
                3,
                0,
                20,
                clamp.to_bits(),
                1.0_f32.to_bits(),
                clip,
                0,
                multisample,
                line_antialias,
            ];
            let bytes = words.map(u32::to_le_bytes).concat();
            let input = host.store(0, &bytes);
            ready(process.invoke(&mut host, &mut backend, device, 22, &[input, out])).unwrap();
            let rasterizer = memory::pointer(&host, out).unwrap();
            ready(process.invoke(&mut host, &mut backend, device, 22, &[input, out])).unwrap();
            assert_eq!(memory::pointer(&host, out).unwrap(), rasterizer);
            let descriptor = host.base + 128;
            ready(process.invoke(&mut host, &mut backend, rasterizer, 7, &[descriptor])).unwrap();
            assert_eq!(&host.memory[128..168], bytes);
        }
    }
}

#[test]
fn x86_and_x64_walk_dxgi_vtables_and_keep_canonical_com_identity() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let mut process = Process::new(factory());
        let mut backend = Backend;
        let iid = host.store(0, &Interface::DxgiFactory1.iid());
        let out = host.base + 24;
        process.create_dxgi_factory(&mut host, iid, out).unwrap();
        let factory = memory::pointer(&host, out).unwrap();
        assert_eq!(
            host.interface(factory).unwrap().interface(),
            Interface::DxgiFactory1
        );
        ready(process.invoke(&mut host, &mut backend, factory, 12, &[0, out])).unwrap();
        let adapter = memory::pointer(&host, out).unwrap();
        ready(process.invoke(&mut host, &mut backend, adapter, 6, &[iid, out])).unwrap();
        assert_eq!(memory::pointer(&host, out).unwrap(), factory);

        let adapter_ref = host.interface(adapter).unwrap();
        let Object::Adapter(native_adapter) = process.object(adapter_ref).unwrap() else {
            unreachable!()
        };
        process
            .output(
                &mut host,
                out,
                Object::Device(Device::new(native_adapter.clone(), &backend)),
                Interface::Device,
            )
            .unwrap();
        let device = memory::pointer(&host, out).unwrap();
        let iid = host.store(0, &Interface::DxgiDevice.iid());
        ready(process.invoke(&mut host, &mut backend, device, 0, &[iid, out])).unwrap();
        let dxgi = memory::pointer(&host, out).unwrap();
        assert_ne!(dxgi, device);
        assert_eq!(
            host.interface(dxgi).unwrap().interface(),
            Interface::DxgiDevice1
        );
        let value = host.base + 96;
        let set_latency = frame(&mut host, 640, &[dxgi, 16], None);
        assert_eq!(
            ready(process.invoke_frame(&mut host, &mut backend, 12, set_latency)),
            Ok(Completion {
                value: ReturnValue::HResult(0),
                x86_stack_argument_bytes: if width == PointerWidth::Bits32 { 8 } else { 0 },
            })
        );
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, dxgi, 13, &[value])),
            Ok(0)
        );
        assert_eq!(memory::at_u32(&host.memory, 96), 16);
        assert_eq!(
            ready(process.invoke(
                &mut host,
                &mut backend,
                dxgi,
                10,
                &[u64::from(-7i32 as u32)]
            )),
            Ok(0)
        );
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, dxgi, 11, &[value])),
            Ok(0)
        );
        assert_eq!(memory::at_u32(&host.memory, 96) as i32, -7);
        let iid = host.store(0, &Interface::Unknown.iid());
        ready(process.invoke(&mut host, &mut backend, dxgi, 0, &[iid, out])).unwrap();
        assert_eq!(memory::pointer(&host, out).unwrap(), device);

        let bad_out = host.base + 1023;
        let before = process.entries.len();
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, device, 40, &[bad_out])),
            Err(POINTER)
        );
        assert_eq!(process.entries.len(), before);

        let before = process.entries[&host.interface(device).unwrap().id].refs;
        assert_eq!(before, 3);
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, device, 2, &[])),
            Ok(2)
        );
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, dxgi, 2, &[])),
            Ok(1)
        );
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, device, 2, &[])),
            Ok(0)
        );
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, device, 1, &[])),
            Err(POINTER)
        );
        let mut other = Process::new(crate::direct3d11::abi::tests::factory());
        assert_eq!(
            ready(other.invoke(&mut host, &mut backend, adapter, 1, &[])),
            Err(POINTER)
        );
    }
}

#[test]
fn swap_chain_desc_and_feature_level_list_decode_guest_pointer_width() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let mut process = Process::new(factory());
        let backend = Backend;
        let mut desc = [0; 72];
        for (offset, word) in [(16, 28u32), (28, 1), (36, 0x20), (40, 2)] {
            desc[offset..offset + 4].copy_from_slice(&word.to_le_bytes());
        }
        let size = memory::pointer_bytes(&host);
        let window_offset = if size == 4 { 44 } else { 48 };
        let window = host.base + 42;
        desc[window_offset..window_offset + size].copy_from_slice(&window.to_le_bytes()[..size]);
        desc[window_offset + size] = 1;
        desc[window_offset + size + 4] = 1;
        let desc_addr = host.store(64, &desc);
        let decoded = creation::swap_chain_desc(&host, desc_addr).unwrap().native;
        assert_eq!(decoded.effect, dxgi::SwapEffect::Sequential);
        assert_eq!(
            decoded.output,
            dxgi::Output::Window {
                handle: window,
                extent: [640, 480]
            }
        );
        assert_eq!(decoded.buffer_count, 2);
        use crate::graphics::{PixelFormat, TypedFormat};
        for typed in [
            TypedFormat::Rgba16Float,
            TypedFormat::Rgb10A2Unorm,
            TypedFormat::Rgb10A2XrBias,
        ] {
            desc[16..20].copy_from_slice(&(typed as u32).to_le_bytes());
            let desc_addr = host.store(64, &desc);
            assert_eq!(
                creation::swap_chain_desc(&host, desc_addr)
                    .unwrap()
                    .native
                    .format,
                PixelFormat::Typed(typed)
            );
        }

        let levels = host.store(0, &0xdead_u32.to_le_bytes());
        let out = host.store(32, &[0xda; 8]);
        assert_eq!(
            process.d3d11_create_device(
                &mut host,
                &backend,
                [
                    0,
                    DRIVER_HARDWARE.into(),
                    0,
                    0,
                    levels,
                    1,
                    SDK_VERSION.into(),
                    0,
                    out,
                    0,
                ]
            ),
            Err(Error::INVALID_ARGUMENT)
        );
        assert_eq!(&host.memory[32..40], &[0xda; 8]);
        assert_eq!(
            memory::span(&host, if size == 4 { u32::MAX.into() } else { u64::MAX }, 4),
            Err(POINTER)
        );
    }
}

#[test]
fn guest_shader_layout_binding_and_patch_list_use_device_and_context_slots() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let factory = factory();
        let mut process = Process::new(factory.clone());
        let mut backend = Backend;
        let device = Device::new(factory.enum_adapter(0).unwrap(), &backend);
        let out = host.base + 24;
        process
            .output(&mut host, out, Object::Device(device), Interface::Device)
            .unwrap();
        let device = memory::pointer(&host, out).unwrap();
        ready(process.invoke(&mut host, &mut backend, device, 40, &[out])).unwrap();
        let context = memory::pointer(&host, out).unwrap();
        let bytecode = crate::direct3d11::test_dxbc::vertex_shader();
        let size = bytecode.len() as u64;
        let bytecode = host.store(192, &bytecode);
        ready(process.invoke(
            &mut host,
            &mut backend,
            device,
            12,
            &[bytecode, size, 0, out],
        ))
        .unwrap();
        let vertex_shader = memory::pointer(&host, out).unwrap();
        ready(process.invoke(&mut host, &mut backend, context, 11, &[vertex_shader, 0, 0]))
            .unwrap();
        ready(process.invoke(&mut host, &mut backend, context, 76, &[out, 0, 0])).unwrap();
        assert_eq!(memory::pointer(&host, out).unwrap(), vertex_shader);

        let position = host.store(40, b"POSITION\0");
        let color = host.store(52, b"COLOR\0");
        let pointer_len = memory::pointer_bytes(&host);
        let stride = pointer_len + 24;
        let mut elements = [0; 64];
        for (index, name) in [position, color].into_iter().enumerate() {
            let element = &mut elements[index * stride..][..stride];
            element[..pointer_len].copy_from_slice(&name.to_le_bytes()[..pointer_len]);
            element[pointer_len + 4..pointer_len + 8].copy_from_slice(&2u32.to_le_bytes());
            let offset = index as u32 * 16;
            element[pointer_len + 12..pointer_len + 16].copy_from_slice(&offset.to_le_bytes());
        }
        let desc = host.store(64, &elements);
        ready(process.invoke(
            &mut host,
            &mut backend,
            device,
            11,
            &[desc, 2, bytecode, size, out],
        ))
        .unwrap();
        let layout = memory::pointer(&host, out).unwrap();
        ready(process.invoke(&mut host, &mut backend, context, 17, &[layout])).unwrap();
        ready(process.invoke(&mut host, &mut backend, context, 78, &[out])).unwrap();
        assert_eq!(memory::pointer(&host, out).unwrap(), layout);

        ready(process.invoke(&mut host, &mut backend, context, 24, &[35])).unwrap();
        ready(process.invoke(&mut host, &mut backend, context, 83, &[out])).unwrap();
        assert_eq!(u32::from_le_bytes(memory::read(&host, out).unwrap()), 35);
    }
}

#[test]
fn guest_texture_upload_reads_the_last_texel_without_requiring_trailing_padding() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let factory = factory();
        let mut process = Process::new(factory.clone());
        let mut backend = Backend;
        let device = Device::new(factory.enum_adapter(0).unwrap(), &backend);
        let out = host.base + 24;
        process
            .output(&mut host, out, Object::Device(device), Interface::Device)
            .unwrap();
        let device = memory::pointer(&host, out).unwrap();

        let desc = [2u32, 2, 1, 1, 28, 1, 0, 1, 8, 0, 0]
            .map(u32::to_le_bytes)
            .concat();
        let desc = host.store(64, &desc);
        let samples = host.store(1000, &[2; 24]);
        let pointer_len = memory::pointer_bytes(&host);
        let mut initial = [0; 16];
        initial[..pointer_len].copy_from_slice(&samples.to_le_bytes()[..pointer_len]);
        initial[pointer_len..pointer_len + 4].copy_from_slice(&16u32.to_le_bytes());
        let initial = host.store(128, &initial);
        ready(process.invoke(&mut host, &mut backend, device, 5, &[desc, initial, out])).unwrap();
        let texture = memory::pointer(&host, out).unwrap();
        ready(process.invoke(&mut host, &mut backend, device, 7, &[texture, 0, out])).unwrap();
        let view = memory::pointer(&host, out).unwrap();
        ready(process.invoke(&mut host, &mut backend, view, 7, &[out])).unwrap();
        assert_eq!(memory::pointer(&host, out).unwrap(), texture);
        let output_desc = host.base + 160;
        ready(process.invoke(&mut host, &mut backend, texture, 10, &[output_desc])).unwrap();
        assert_eq!(
            memory::read_vec(&host, output_desc, 44).unwrap(),
            memory::read_vec(&host, desc, 44).unwrap()
        );
    }
}

#[test]
fn guest_map_writes_back_on_unmap_and_releases_failed_publication() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let factory = factory();
        let mut process = Process::new(factory.clone());
        let mut backend = Backend;
        let device = Device::new(factory.enum_adapter(0).unwrap(), &backend);
        let out = host.base + 24;
        process
            .output(&mut host, out, Object::Device(device), Interface::Device)
            .unwrap();
        let device = memory::pointer(&host, out).unwrap();
        ready(process.invoke(&mut host, &mut backend, device, 40, &[out])).unwrap();
        let context = memory::pointer(&host, out).unwrap();
        let desc = host.store(
            64,
            &[16u32, 3, 0, 0x30000, 0, 0].map(u32::to_le_bytes).concat(),
        );
        ready(process.invoke(&mut host, &mut backend, device, 3, &[desc, 0, out])).unwrap();
        let buffer = memory::pointer(&host, out).unwrap();

        let invalid = host.base + 1020;
        assert_eq!(
            ready(process.invoke(
                &mut host,
                &mut backend,
                context,
                14,
                &[buffer, 0, 3, 0, invalid]
            )),
            Err(POINTER)
        );
        assert!(!host.mapped);
        ready(process.invoke(
            &mut host,
            &mut backend,
            context,
            14,
            &[buffer, 0, 3, 0, out],
        ))
        .unwrap();
        let data = memory::pointer(&host, out).unwrap();
        let pitch = out + memory::pointer_bytes(&host) as u64;
        assert_eq!(u32::from_le_bytes(memory::read(&host, pitch).unwrap()), 16);
        assert_eq!(memory::read::<16>(&host, data).unwrap(), [0; 16]);
        assert_eq!(host.store(896, &[0x45; 16]), data);
        ready(process.invoke(&mut host, &mut backend, context, 15, &[buffer, 0])).unwrap();
        assert!(!host.mapped);

        ready(process.invoke(
            &mut host,
            &mut backend,
            context,
            14,
            &[buffer, 0, 1, 0x100000, out],
        ))
        .unwrap();
        assert_eq!(memory::read::<16>(&host, data).unwrap(), [0x45; 16]);
        ready(process.invoke(&mut host, &mut backend, buffer, 2, &[])).unwrap();
        assert!(!host.mapped);
    }
}

#[test]
fn guest_buffer_views_bind_and_copy_independent_uav_counts() {
    use crate::graphics::modern::BufferMemory;

    struct CounterBackend;
    impl Renderer for CounterBackend {
        fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
        fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
        fn copy_modern_buffer(
            &mut self,
            source: &BufferMemory,
            source_offset: u32,
            target: &BufferMemory,
            target_offset: u32,
            size: u32,
        ) -> std::result::Result<(), RenderError> {
            let source = source.cpu_contents().unwrap();
            let mut data = target.cpu_contents().unwrap().to_vec();
            data[target_offset as usize..(target_offset + size) as usize]
                .copy_from_slice(&source[source_offset as usize..(source_offset + size) as usize]);
            target.replace_cpu_contents(data.into());
            Ok(())
        }
        fn clear_modern_buffer(
            &mut self,
            memory: &BufferMemory,
            range: std::ops::Range<u32>,
            value: u32,
            _: Option<&crate::graphics::modern::Predicate>,
        ) -> std::result::Result<(), RenderError> {
            let mut bytes = memory.cpu_contents().unwrap().to_vec();
            let pattern = value.to_le_bytes();
            for offset in range {
                bytes[offset as usize] = pattern[offset as usize % pattern.len()];
            }
            memory.replace_cpu_contents(bytes.into());
            Ok(())
        }
    }

    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let mut process = Process::new(factory());
        let mut backend = CounterBackend;
        let adapter = factory().enum_adapter(0).unwrap();
        let native = Device::new(adapter, &backend);
        let out = host.base + 32;
        process
            .output(&mut host, out, Object::Device(native), Interface::Device)
            .unwrap();
        let device = memory::pointer(&host, out).unwrap();
        ready(process.invoke(
            &mut host,
            &mut backend,
            device,
            DeviceMethod::GetImmediateContext as u32,
            &[out],
        ))
        .unwrap();
        let context = memory::pointer(&host, out).unwrap();
        let words = |values: &[u32]| {
            values
                .iter()
                .flat_map(|word| word.to_le_bytes())
                .collect::<Vec<_>>()
        };
        let desc = host.store(64, &words(&[32, 0, 0x88, 0, 0x40, 4]));
        ready(process.invoke(
            &mut host,
            &mut backend,
            device,
            DeviceMethod::CreateBuffer as u32,
            &[desc, 0, out],
        ))
        .unwrap();
        let resource = memory::pointer(&host, out).unwrap();
        ready(process.invoke(
            &mut host,
            &mut backend,
            device,
            DeviceMethod::CreateShaderResourceView as u32,
            &[resource, 0, out],
        ))
        .unwrap();
        let srv = memory::pointer(&host, out).unwrap();
        ready(process.invoke(&mut host, &mut backend, srv, 7, &[out])).unwrap();
        assert_eq!(memory::pointer(&host, out).unwrap(), resource);
        let descriptor = host.base + 96;
        ready(process.invoke(&mut host, &mut backend, srv, 8, &[descriptor])).unwrap();
        assert_eq!(
            memory::read::<24>(&host, descriptor).unwrap().as_slice(),
            words(&[0, 1, 0, 8, 0, 0])
        );
        let desc = host.store(64, &words(&[0, 1, 1, 6, 4]));
        assert_eq!(
            ready(process.invoke(
                &mut host,
                &mut backend,
                device,
                DeviceMethod::CreateUnorderedAccessView as u32,
                &[resource, desc, 0]
            )),
            Ok(1)
        );
        ready(process.invoke(
            &mut host,
            &mut backend,
            device,
            DeviceMethod::CreateUnorderedAccessView as u32,
            &[resource, desc, out],
        ))
        .unwrap();
        let uav = memory::pointer(&host, out).unwrap();
        ready(process.invoke(&mut host, &mut backend, uav, 8, &[descriptor])).unwrap();
        assert_eq!(
            memory::read::<20>(&host, descriptor).unwrap().as_slice(),
            words(&[0, 1, 1, 6, 4])
        );
        let size = memory::pointer_bytes(&host);
        let set = host.store(120, &srv.to_le_bytes()[..size]);
        ready(process.invoke(
            &mut host,
            &mut backend,
            context,
            ContextMethod::CSSetShaderResources as u32,
            &[3, 1, set],
        ))
        .unwrap();
        ready(process.invoke(
            &mut host,
            &mut backend,
            context,
            ContextMethod::CSGetShaderResources as u32,
            &[3, 1, out],
        ))
        .unwrap();
        assert_eq!(memory::pointer(&host, out).unwrap(), srv);
        let set = host.store(120, &uav.to_le_bytes()[..size]);
        let initial = host.store(136, &7u32.to_le_bytes());
        ready(process.invoke(
            &mut host,
            &mut backend,
            context,
            ContextMethod::CSSetUnorderedAccessViews as u32,
            &[2, 1, set, initial],
        ))
        .unwrap();
        ready(process.invoke(
            &mut host,
            &mut backend,
            context,
            ContextMethod::CSGetShaderResources as u32,
            &[3, 1, out],
        ))
        .unwrap();
        assert_eq!(memory::pointer(&host, out).unwrap(), 0);
        ready(process.invoke(
            &mut host,
            &mut backend,
            context,
            ContextMethod::CSGetUnorderedAccessViews as u32,
            &[2, 1, out],
        ))
        .unwrap();
        assert_eq!(memory::pointer(&host, out).unwrap(), uav);
        ready(process.invoke(
            &mut host,
            &mut backend,
            context,
            ContextMethod::CSSetUnorderedAccessViews as u32,
            &[2, 1, 0, 0],
        ))
        .unwrap();
        let desc = host.store(64, &words(&[16, 3, 0, 0x20000, 0, 0]));
        ready(process.invoke(
            &mut host,
            &mut backend,
            device,
            DeviceMethod::CreateBuffer as u32,
            &[desc, 0, out],
        ))
        .unwrap();
        let staging = memory::pointer(&host, out).unwrap();
        ready(process.invoke(
            &mut host,
            &mut backend,
            context,
            ContextMethod::CopyStructureCount as u32,
            &[staging, 4, uav],
        ))
        .unwrap();
        let Object::Buffer(buffer) = process.get(&host, staging, Interface::Buffer).unwrap() else {
            unreachable!()
        };
        assert_eq!(
            buffer.1.memory.cpu_contents().unwrap().as_ref(),
            words(&[0, 7, 0, 0])
        );

        let desc = host.store(64, &words(&[32, 0, 0x88, 0, 0x20, 0]));
        ready(process.invoke(
            &mut host,
            &mut backend,
            device,
            DeviceMethod::CreateBuffer as u32,
            &[desc, 0, out],
        ))
        .unwrap();
        let raw_resource = memory::pointer(&host, out).unwrap();
        let desc = host.store(64, &words(&[39, 11, 4, 4, 1, 0]));
        ready(process.invoke(
            &mut host,
            &mut backend,
            device,
            DeviceMethod::CreateShaderResourceView as u32,
            &[raw_resource, desc, out],
        ))
        .unwrap();
        let raw_view = memory::pointer(&host, out).unwrap();
        let data = host.store(144, &words(&[0xabcd_u32, 2, 3, 4]));
        ready(process.invoke(&mut host, &mut backend, raw_view, 8, &[descriptor])).unwrap();
        assert_eq!(
            memory::read::<24>(&host, descriptor).unwrap().as_slice(),
            words(&[39, 11, 4, 4, 1, 0])
        );
        assert_eq!(
            ready(process.invoke(
                &mut host,
                &mut backend,
                context,
                ContextMethod::ClearUnorderedAccessViewFloat as u32,
                &[uav, data]
            )),
            Err(Error::INVALID_ARGUMENT)
        );
        ready(process.invoke(
            &mut host,
            &mut backend,
            context,
            ContextMethod::ClearUnorderedAccessViewUint as u32,
            &[uav, data],
        ))
        .unwrap();
        let Object::Buffer(resource) = process.get(&host, resource, Interface::Buffer).unwrap()
        else {
            unreachable!()
        };
        assert_eq!(
            resource.1.memory.cpu_contents().unwrap().as_ref(),
            words(&[0, 0xabcd, 0xabcd, 0xabcd, 0xabcd, 0xabcd, 0xabcd, 0])
        );

        let desc = host.store(64, &words(&[61, 1, 1, 2, 0])); // R8_UNORM
        ready(process.invoke(
            &mut host,
            &mut backend,
            device,
            DeviceMethod::CreateUnorderedAccessView as u32,
            &[raw_resource, desc, out],
        ))
        .unwrap();
        let typed = memory::pointer(&host, out).unwrap();
        let Object::Buffer(resource) = process.get(&host, raw_resource, Interface::Buffer).unwrap()
        else {
            unreachable!()
        };
        for (method, input, expected) in [
            (
                ContextMethod::ClearUnorderedAccessViewUint,
                0xabcd_u32,
                0xcd,
            ),
            (
                ContextMethod::ClearUnorderedAccessViewFloat,
                0.5f32.to_bits(),
                128,
            ),
        ] {
            let data = host.store(144, &words(&[input, 2, 3, 4]));
            ready(process.invoke(
                &mut host,
                &mut backend,
                context,
                method as u32,
                &[typed, data],
            ))
            .unwrap();
            assert_eq!(
                &resource.1.memory.cpu_contents().unwrap()[..4],
                &[0, expected, expected, 0]
            );
        }
    }
}

#[test]
fn bound_guest_objects_keep_their_pointer_until_native_ownership_ends() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let mut process = Process::new(factory());
        let mut backend = Backend;
        let native = Device::new(factory().enum_adapter(0).unwrap(), &backend);
        let out = host.base + 24;
        process
            .output(&mut host, out, Object::Device(native), Interface::Device)
            .unwrap();
        let device = memory::pointer(&host, out).unwrap();
        ready(process.invoke(&mut host, &mut backend, device, 40, &[out])).unwrap();
        let context = memory::pointer(&host, out).unwrap();
        let bytecode = crate::direct3d11::test_dxbc::vertex_shader();
        let size = bytecode.len() as u64;
        let bytecode = host.store(192, &bytecode);
        let create = DeviceMethod::CreateVertexShader as u32;
        let bind = ContextMethod::VSSetShader as u32;
        let get = ContextMethod::VSGetShader as u32;
        let clear = ContextMethod::ClearState as u32;
        ready(process.invoke(
            &mut host,
            &mut backend,
            device,
            create,
            &[bytecode, size, 0, out],
        ))
        .unwrap();
        let original = memory::pointer(&host, out).unwrap();
        let reference = host.interface(original).unwrap();
        let identity = process.entries[&reference.id].identity;
        ready(process.invoke(&mut host, &mut backend, context, bind, &[original, 0, 0])).unwrap();
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, original, 2, &[])),
            Ok(0)
        );
        assert!(!process.entries.contains_key(&reference.id));
        assert_eq!(process.identities[&identity].id, reference.id);
        ready(process.invoke(&mut host, &mut backend, context, get, &[out, 0, 0])).unwrap();
        assert_eq!(memory::pointer(&host, out).unwrap(), original);
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, original, 2, &[])),
            Ok(0)
        );
        ready(process.invoke(&mut host, &mut backend, context, clear, &[])).unwrap();
        assert!(!process.identities.contains_key(&identity));
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, original, 1, &[])),
            Err(POINTER)
        );

        ready(process.invoke(
            &mut host,
            &mut backend,
            device,
            create,
            &[bytecode, size, 0, out],
        ))
        .unwrap();
        assert_ne!(memory::pointer(&host, out).unwrap(), original);
    }
}

#[test]
fn guest_raster_region_arrays_preserve_counts_padding_and_context_state() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let mut process = Process::new(factory());
        let mut backend = Backend;
        let device = Device::new(factory().enum_adapter(0).unwrap(), &backend);
        let immediate = Object::Immediate(device.immediate_context());
        let deferred = Object::Deferred(Rc::new(RefCell::new(
            device.create_deferred_context().unwrap(),
        )));
        let address = host.base;
        process
            .output(&mut host, address, immediate, Interface::DeviceContext)
            .unwrap();
        let immediate = memory::pointer(&host, address).unwrap();
        process
            .output(&mut host, address, deferred, Interface::DeviceContext)
            .unwrap();
        let deferred = memory::pointer(&host, address).unwrap();
        let count_out = host.base;
        let output = host.base + 512;

        let viewport_bytes: Vec<_> = (0..16)
            .flat_map(|i| {
                [i as f32 + 0.125, -2., 4., 5., -0.0, 0.75]
                    .into_iter()
                    .flat_map(f32::to_le_bytes)
            })
            .collect();
        let scissor_bytes: Vec<_> = (0..16)
            .flat_map(|i| {
                [i - 16, -3, i + 4, 7]
                    .into_iter()
                    .flat_map(i32::to_le_bytes)
            })
            .collect();
        let mut call = |host: &mut Guest, context, method: ContextMethod, args: &[u64]| {
            ready(process.invoke(host, &mut backend, context, method as u32, args))
        };
        for (set, get, stride, bytes) in [
            (
                ContextMethod::RSSetViewports,
                ContextMethod::RSGetViewports,
                24,
                &viewport_bytes,
            ),
            (
                ContextMethod::RSSetScissorRects,
                ContextMethod::RSGetScissorRects,
                16,
                &scissor_bytes,
            ),
        ] {
            let input = host.store(64, bytes);
            call(&mut host, immediate, set, &[3, input]).unwrap();
            call(&mut host, deferred, set, &[16, input]).unwrap();
            for (context, bound) in [(immediate, 3usize), (deferred, 16)] {
                host.store(0, &u32::MAX.to_le_bytes());
                call(&mut host, context, get, &[count_out, 0]).unwrap();
                assert_eq!(memory::at_u32(&host.memory, 0) as usize, bound);
                for capacity in [0usize, 1, bound, 16] {
                    host.store(0, &(capacity as u32).to_le_bytes());
                    host.memory[512..].fill(0xa5);
                    call(&mut host, context, get, &[count_out, output]).unwrap();
                    assert_eq!(memory::at_u32(&host.memory, 0) as usize, bound);
                    let copied = capacity.min(bound) * stride;
                    let requested = capacity * stride;
                    assert_eq!(&host.memory[512..512 + copied], &bytes[..copied]);
                    assert!(
                        host.memory[512 + copied..512 + requested]
                            .iter()
                            .all(|&byte| byte == 0)
                    );
                    assert_eq!(host.memory[512 + requested], 0xa5);
                }

                let truncated = host.base + (host.memory.len() - stride + 1) as u64;
                assert_eq!(call(&mut host, context, set, &[1, truncated]), Err(POINTER));
                assert_eq!(
                    call(&mut host, context, set, &[17, 0]),
                    Err(Error::INVALID_ARGUMENT)
                );
                host.store(0, &1u32.to_le_bytes());
                assert_eq!(
                    call(&mut host, context, get, &[count_out, truncated]),
                    Err(POINTER)
                );
                assert_eq!(memory::at_u32(&host.memory, 0), 1);
                assert_eq!(*host.memory.last().unwrap(), 0xa5);
                host.store(0, &17u32.to_le_bytes());
                assert_eq!(
                    call(&mut host, context, get, &[count_out, output]),
                    Err(Error::INVALID_ARGUMENT)
                );
                assert_eq!(memory::at_u32(&host.memory, 0), 17);
                call(&mut host, context, get, &[count_out, 0]).unwrap();
                assert_eq!(memory::at_u32(&host.memory, 0) as usize, bound);

                call(&mut host, context, set, &[0, 0]).unwrap();
                call(&mut host, context, get, &[count_out, 0]).unwrap();
                assert_eq!(memory::at_u32(&host.memory, 0), 0);
            }
        }
    }
}

#[test]
fn guest_graphics_state_getters_return_the_still_bound_object_and_descriptor() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let factory = factory();
        let mut process = Process::new(factory.clone());
        let mut backend = Backend;
        let device = Device::new(factory.enum_adapter(0).unwrap(), &backend);
        let out = host.base + 24;
        process
            .output(&mut host, out, Object::Device(device), Interface::Device)
            .unwrap();
        let device = memory::pointer(&host, out).unwrap();
        ready(process.invoke(&mut host, &mut backend, device, 40, &[out])).unwrap();
        let context = memory::pointer(&host, out).unwrap();

        let raw = [1u32, 1, 2, 0, 0xffff, 1, 1, 1, 8, 1, 1, 1, 8]
            .map(u32::to_le_bytes)
            .concat();
        let desc = host.store(64, &raw);
        ready(process.invoke(&mut host, &mut backend, device, 21, &[desc, out])).unwrap();
        let depth = memory::pointer(&host, out).unwrap();
        ready(process.invoke(&mut host, &mut backend, context, 36, &[depth, 97])).unwrap();
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, depth, 2, &[])),
            Ok(0)
        );
        let stencil = host.base + 128;
        ready(process.invoke(&mut host, &mut backend, context, 92, &[out, stencil])).unwrap();
        assert_eq!(memory::pointer(&host, out).unwrap(), depth);
        assert_eq!(
            u32::from_le_bytes(memory::read(&host, stencil).unwrap()),
            97
        );
        let decoded = host.base + 256;
        ready(process.invoke(&mut host, &mut backend, depth, 7, &[decoded])).unwrap();
        assert_eq!(memory::read_vec(&host, decoded, raw.len()).unwrap(), raw);

        let mut previous = 0;
        for (filter, max_anisotropy, lod_bias, address_u) in [
            (0x15u32, 1, 0.0f32, 1),
            (0x55, 1, 0., 1),
            (0x55, 4, 0., 1),
            (0x55, 4, -1.5, 1),
            (0x55, 16, 0., 3),
            (0x55, 16, 0., 5),
            (0x55, 16, 0., 4),
            (0xd5, 16, 0., 4),
        ] {
            let [r, g, b, a] = if address_u == 4 {
                [-0.5f32, 2.0, 0.25, 0.75].map(f32::to_bits)
            } else {
                [0; 4]
            };
            let raw = [
                filter,
                address_u,
                2,
                3,
                lod_bias.to_bits(),
                max_anisotropy,
                if filter & 0x80 != 0 { 4 } else { 1 },
                r,
                g,
                b,
                a,
                (-f32::MAX).to_bits(),
                f32::MAX.to_bits(),
            ]
            .map(u32::to_le_bytes)
            .concat();
            let desc = host.store(64, &raw);
            ready(process.invoke(&mut host, &mut backend, device, 23, &[desc, out])).unwrap();
            let sampler = memory::pointer(&host, out).unwrap();
            assert_ne!(sampler, previous);
            previous = sampler;
            ready(process.invoke(&mut host, &mut backend, device, 23, &[desc, out])).unwrap();
            assert_eq!(memory::pointer(&host, out).unwrap(), sampler);
            let size = memory::pointer_bytes(&host);
            let binding = host.store(160, &sampler.to_le_bytes()[..size]);
            ready(process.invoke(&mut host, &mut backend, context, 10, &[3, 1, binding])).unwrap();
            ready(process.invoke(&mut host, &mut backend, context, 75, &[3, 1, out])).unwrap();
            assert_eq!(memory::pointer(&host, out).unwrap(), sampler);
            ready(process.invoke(&mut host, &mut backend, sampler, 7, &[decoded])).unwrap();
            assert_eq!(memory::read_vec(&host, decoded, raw.len()).unwrap(), raw);
        }
        let desc = host.base + 64;
        for invalid in [0u32, 17, 257, u32::MAX] {
            let max_anisotropy = host.base + 64 + 20;
            memory::bytes(&mut host, max_anisotropy, &invalid.to_le_bytes()).unwrap();
            assert_eq!(
                ready(process.invoke(&mut host, &mut backend, device, 23, &[desc, out])),
                Err(Error::INVALID_ARGUMENT)
            );
        }
        memory::bytes(&mut host, desc + 20, &16u32.to_le_bytes()).unwrap();
        for bias in [-16.01f32, 16., f32::NAN, f32::INFINITY] {
            memory::bytes(&mut host, desc + 16, &bias.to_bits().to_le_bytes()).unwrap();
            assert_eq!(
                ready(process.invoke(&mut host, &mut backend, device, 23, &[desc, out])),
                Err(Error::INVALID_ARGUMENT)
            );
        }

        memory::bytes(&mut host, desc + 16, &0u32.to_le_bytes()).unwrap();
        memory::bytes(&mut host, desc + 28, &f32::NAN.to_bits().to_le_bytes()).unwrap();
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, device, 23, &[desc, out])),
            Err(Error::INVALID_ARGUMENT)
        );

        memory::bytes(&mut host, desc + 28, &0u32.to_le_bytes()).unwrap();
        for func in [0u32, 9] {
            memory::bytes(&mut host, desc + 24, &func.to_le_bytes()).unwrap();
            assert_eq!(
                ready(process.invoke(&mut host, &mut backend, device, 23, &[desc, out])),
                Err(Error::INVALID_ARGUMENT)
            );
        }
    }
}

#[test]
fn guest_private_data_owns_interface_references_and_reports_output_sizes() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let factory = factory();
        let mut process = Process::new(factory.clone());
        let mut backend = Backend;
        let device = Device::new(factory.enum_adapter(0).unwrap(), &backend);
        let out = host.base + 24;
        process
            .output(&mut host, out, Object::Device(device), Interface::Device)
            .unwrap();
        let device = memory::pointer(&host, out).unwrap();
        ready(process.invoke(&mut host, &mut backend, device, 40, &[out])).unwrap();
        let context = memory::pointer(&host, out).unwrap();
        let key = host.store(0, &[0x7a; 16]);
        let source = host.store(64, b"ringdx");
        let size = host.store(128, &2u32.to_le_bytes());
        ready(process.invoke(&mut host, &mut backend, device, 35, &[key, 6, source])).unwrap();
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, device, 34, &[key, size, out])),
            Err(Error(0x887a0003))
        );
        assert_eq!(u32::from_le_bytes(memory::read(&host, size).unwrap()), 6);
        ready(process.invoke(&mut host, &mut backend, device, 34, &[key, size, out])).unwrap();
        assert_eq!(memory::read::<6>(&host, out).unwrap(), *b"ringdx");

        let buffer_desc = [16u32, 0, 1, 0, 0, 0].map(u32::to_le_bytes).concat();
        let buffer_desc = host.store(192, &buffer_desc);
        ready(process.invoke(&mut host, &mut backend, device, 3, &[buffer_desc, 0, out])).unwrap();
        let buffer = memory::pointer(&host, out).unwrap();
        ready(process.invoke(&mut host, &mut backend, context, 6, &[key, buffer])).unwrap();
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, buffer, 2, &[])),
            Ok(1)
        );
        let width = memory::pointer_bytes(&host) as u32;
        host.store(128, &width.to_le_bytes());
        ready(process.invoke(&mut host, &mut backend, context, 4, &[key, size, out])).unwrap();
        assert_eq!(memory::pointer(&host, out).unwrap(), buffer);

        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, buffer, 2, &[])),
            Ok(1)
        );
        ready(process.invoke(&mut host, &mut backend, context, 6, &[key, 0])).unwrap();
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, buffer, 1, &[])),
            Err(POINTER)
        );
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, context, 4, &[key, size, out])),
            Err(Error(0x887a0002))
        );
        assert_eq!(u32::from_le_bytes(memory::read(&host, size).unwrap()), 0);

        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, device, 0, &[key, out])),
            Err(NO_INTERFACE)
        );
        assert_eq!(memory::pointer(&host, out).unwrap(), 0);
    }
}

#[test]
fn guest_sampled_bindings_keep_native_identity_and_stage_ownership() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let mut process = Process::new(factory());
        let mut backend = Backend;
        let device = Device::new(factory().enum_adapter(0).unwrap(), &backend);
        let out = host.base + 32;
        process
            .output(&mut host, out, Object::Device(device), Interface::Device)
            .unwrap();
        let device = memory::pointer(&host, out).unwrap();
        ready(process.invoke(
            &mut host,
            &mut backend,
            device,
            DeviceMethod::GetImmediateContext as u32,
            &[out],
        ))
        .unwrap();
        let context = memory::pointer(&host, out).unwrap();
        let texture = [2u32, 2, 1, 1, 28, 1, 0, 0, 8, 0, 0]
            .map(u32::to_le_bytes)
            .concat();
        let desc = host.store(64, &texture);
        ready(process.invoke(
            &mut host,
            &mut backend,
            device,
            DeviceMethod::CreateTexture2D as u32,
            &[desc, 0, out],
        ))
        .unwrap();
        let texture = memory::pointer(&host, out).unwrap();
        ready(process.invoke(
            &mut host,
            &mut backend,
            device,
            DeviceMethod::CreateShaderResourceView as u32,
            &[texture, 0, out],
        ))
        .unwrap();
        let view = memory::pointer(&host, out).unwrap();

        let sampler = [0u32, 3, 3, 3, 0, 1, 1, 0, 0, 0, 0, 0, f32::MAX.to_bits()]
            .map(u32::to_le_bytes)
            .concat();
        let desc = host.store(64, &sampler);
        ready(process.invoke(
            &mut host,
            &mut backend,
            device,
            DeviceMethod::CreateSamplerState as u32,
            &[desc, out],
        ))
        .unwrap();
        let sampler = memory::pointer(&host, out).unwrap();

        for (object, slot, set, get, graphics_get) in [
            (
                view,
                4,
                ContextMethod::CSSetShaderResources,
                ContextMethod::CSGetShaderResources,
                ContextMethod::PSGetShaderResources,
            ),
            (
                sampler,
                2,
                ContextMethod::CSSetSamplers,
                ContextMethod::CSGetSamplers,
                ContextMethod::PSGetSamplers,
            ),
        ] {
            let pointer_size = memory::pointer_bytes(&host);
            let binding = host.store(160, &object.to_le_bytes()[..pointer_size]);
            ready(process.invoke(
                &mut host,
                &mut backend,
                context,
                set as u32,
                &[slot, 1, binding],
            ))
            .unwrap();
            assert_eq!(
                ready(process.invoke(&mut host, &mut backend, object, 2, &[])),
                Ok(0)
            );
            ready(process.invoke(
                &mut host,
                &mut backend,
                context,
                get as u32,
                &[slot, 1, out],
            ))
            .unwrap();
            assert_eq!(memory::pointer(&host, out).unwrap(), object);
            ready(process.invoke(
                &mut host,
                &mut backend,
                context,
                graphics_get as u32,
                &[slot, 1, out],
            ))
            .unwrap();
            assert_eq!(memory::pointer(&host, out).unwrap(), 0);
        }
        use ContextMethod::*;
        let stages = [
            [
                GSSetShaderResources,
                GSGetShaderResources,
                GSSetSamplers,
                GSGetSamplers,
            ],
            [
                HSSetShaderResources,
                HSGetShaderResources,
                HSSetSamplers,
                HSGetSamplers,
            ],
            [
                DSSetShaderResources,
                DSGetShaderResources,
                DSSetSamplers,
                DSGetSamplers,
            ],
        ];
        for (active, [set_srv, _, set_sampler, _]) in stages.into_iter().enumerate() {
            let pointer_size = memory::pointer_bytes(&host);
            let reset = host.store(168, &[0; 8]);
            for (setter, slot, object) in [(set_srv, 4, view), (set_sampler, 2, sampler)] {
                let pointer = host.store(160, &object.to_le_bytes()[..pointer_size]);
                ready(process.invoke(
                    &mut host,
                    &mut backend,
                    context,
                    setter as u32,
                    &[slot, 1, pointer],
                ))
                .unwrap();
            }
            for (bound, [_, get_srv, _, get_sampler]) in stages.into_iter().enumerate() {
                for (getter, slot, object) in [(get_srv, 4, view), (get_sampler, 2, sampler)] {
                    ready(process.invoke(
                        &mut host,
                        &mut backend,
                        context,
                        getter as u32,
                        &[slot, 1, out],
                    ))
                    .unwrap();
                    assert_eq!(
                        memory::pointer(&host, out).unwrap(),
                        if active == bound { object } else { 0 }
                    );
                }
            }
            for (setter, slot) in [(set_srv, 4), (set_sampler, 2)] {
                ready(process.invoke(
                    &mut host,
                    &mut backend,
                    context,
                    setter as u32,
                    &[slot, 1, reset],
                ))
                .unwrap();
            }
        }
        let buffer_desc = [32u32, 0, 8 | 128, 0, 32, 0].map(u32::to_le_bytes).concat();
        let desc = host.store(64, &buffer_desc);
        ready(process.invoke(
            &mut host,
            &mut backend,
            device,
            DeviceMethod::CreateBuffer as u32,
            &[desc, 0, out],
        ))
        .unwrap();
        let buffer = memory::pointer(&host, out).unwrap();
        let buffer_srv = [39u32, 11, 4, 2, 1, 0].map(u32::to_le_bytes).concat();
        let desc = host.store(64, &buffer_srv);
        ready(process.invoke(
            &mut host,
            &mut backend,
            device,
            DeviceMethod::CreateShaderResourceView as u32,
            &[buffer, desc, out],
        ))
        .unwrap();
        let buffer_srv = memory::pointer(&host, out).unwrap();
        let uav_desc = [39u32, 1, 0, 8, 1].map(u32::to_le_bytes).concat();
        let desc = host.store(64, &uav_desc);
        ready(process.invoke(
            &mut host,
            &mut backend,
            device,
            DeviceMethod::CreateUnorderedAccessView as u32,
            &[buffer, desc, out],
        ))
        .unwrap();
        let buffer_uav = memory::pointer(&host, out).unwrap();
        let pointer_width = memory::pointer_bytes(&host);
        for [set, get, _, _] in stages {
            for object in [view, buffer_srv] {
                let at = host.store(160, &object.to_le_bytes()[..pointer_width]);
                ready(process.invoke(&mut host, &mut backend, context, set as u32, &[4, 1, at]))
                    .unwrap();
                ready(process.invoke(&mut host, &mut backend, context, get as u32, &[4, 1, out]))
                    .unwrap();
                assert_eq!(memory::pointer(&host, out).unwrap(), object);
            }
        }
        let at = host.store(160, &buffer_uav.to_le_bytes()[..pointer_width]);
        ready(process.invoke(
            &mut host,
            &mut backend,
            context,
            CSSetUnorderedAccessViews as u32,
            &[0, 1, at, 0],
        ))
        .unwrap();
        for [set, get, _, _] in stages {
            ready(process.invoke(&mut host, &mut backend, context, get as u32, &[4, 1, out]))
                .unwrap();
            assert_eq!(memory::pointer(&host, out).unwrap(), 0);
            let at = host.store(160, &buffer_srv.to_le_bytes()[..pointer_width]);
            ready(process.invoke(&mut host, &mut backend, context, set as u32, &[4, 1, at]))
                .unwrap();
            ready(process.invoke(&mut host, &mut backend, context, get as u32, &[4, 1, out]))
                .unwrap();
            assert_eq!(memory::pointer(&host, out).unwrap(), 0);
        }
        ready(process.invoke(
            &mut host,
            &mut backend,
            context,
            ContextMethod::ClearState as u32,
            &[],
        ))
        .unwrap();
        for (slot, get) in [
            (4, ContextMethod::CSGetShaderResources),
            (2, ContextMethod::CSGetSamplers),
        ] {
            ready(process.invoke(
                &mut host,
                &mut backend,
                context,
                get as u32,
                &[slot, 1, out],
            ))
            .unwrap();
            assert_eq!(memory::pointer(&host, out).unwrap(), 0);
        }
    }
}

fn frame(host: &mut Guest, stack: usize, args: &[u64], float: Option<usize>) -> Frame {
    let bytes = memory::pointer_bytes(host);
    let mut contents = vec![0; (args.len() + 1) * bytes];
    if bytes == 4 {
        for (index, value) in args.iter().enumerate() {
            contents[(index + 1) * bytes..][..bytes].copy_from_slice(&value.to_le_bytes()[..bytes]);
        }
        return Frame::X86 {
            stack_pointer: host.store(stack, &contents) as u32,
        };
    }
    let mut integer = [0; 4];
    let mut xmm_low_word = [0; 4];
    for (index, &value) in args.iter().enumerate() {
        if index >= 4 {
            contents[(index + 1) * bytes..][..bytes].copy_from_slice(&value.to_le_bytes());
        } else if float == Some(index) {
            integer[index] = u64::from(f32::NAN.to_bits());
            xmm_low_word[index] = value as u32;
        } else {
            integer[index] = value;
        }
    }
    Frame::X64 {
        stack_pointer: host.store(stack, &contents),
        integer,
        xmm_low_word,
    }
}

#[test]
fn guest_resource_lod_preserves_fractions_and_deferred_order() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let factory = factory();
        let mut process = Process::new(factory.clone());
        let mut backend = Backend;
        let device = Device::new(factory.enum_adapter(0).unwrap(), &backend);
        let out = host.base + 128;
        let mut publish = |object, interface| {
            process.output(&mut host, out, object, interface).unwrap();
            memory::pointer(&host, out).unwrap()
        };
        let device_abi = publish(Object::Device(device.clone()), Interface::Device);
        let immediate = publish(
            Object::Immediate(device.immediate_context()),
            Interface::DeviceContext,
        );
        let deferred = publish(
            Object::Deferred(Rc::new(RefCell::new(
                device.create_deferred_context().unwrap(),
            ))),
            Interface::DeviceContext,
        );
        let desc = [4u32, 4, 3, 1, 28, 1, 0, 0, 8, 0, 0x80].map(u32::to_le_bytes);
        let desc_at = host.store(0, desc.as_flattened());
        ready(process.invoke(
            &mut host,
            &mut backend,
            device_abi,
            DeviceMethod::CreateTexture2D as u32,
            &[desc_at, 0, out],
        ))
        .unwrap();
        let texture = memory::pointer(&host, out).unwrap();
        ready(process.invoke(&mut host, &mut backend, texture, 10, &[out])).unwrap();
        assert_eq!(&host.memory[128..172], desc.as_flattened());

        let set =
            |process: &mut Process, host: &mut Guest, backend: &mut Backend, ctx, lod: f32| {
                let stack = frame(host, 256, &[ctx, texture, lod.to_bits().into()], Some(2));
                ready(process.invoke_frame(
                    host,
                    backend,
                    ContextMethod::SetResourceMinLOD as u32,
                    stack,
                ))
            };
        let get = |process: &mut Process, host: &mut Guest, backend: &mut Backend, ctx| {
            let stack = frame(host, 256, &[ctx, texture], None);
            ready(process.invoke_frame(
                host,
                backend,
                ContextMethod::GetResourceMinLOD as u32,
                stack,
            ))
            .unwrap()
            .value
        };
        let first = set(&mut process, &mut host, &mut backend, immediate, 0.25).unwrap();
        assert_eq!(first.value, ReturnValue::Void);
        assert_eq!(
            first.x86_stack_argument_bytes,
            if width == PointerWidth::Bits32 { 12 } else { 0 }
        );
        assert_eq!(
            set(&mut process, &mut host, &mut backend, immediate, f32::NAN),
            Err(Error::INVALID_ARGUMENT)
        );
        set(&mut process, &mut host, &mut backend, deferred, 1.5).unwrap();
        assert_eq!(
            get(&mut process, &mut host, &mut backend, immediate),
            ReturnValue::Float(0.25)
        );
        assert_eq!(
            get(&mut process, &mut host, &mut backend, deferred),
            ReturnValue::Float(1.5)
        );
        ready(process.invoke(
            &mut host,
            &mut backend,
            deferred,
            ContextMethod::FinishCommandList as u32,
            &[0, out],
        ))
        .unwrap();
        let list = memory::pointer(&host, out).unwrap();
        ready(process.invoke(
            &mut host,
            &mut backend,
            immediate,
            ContextMethod::ExecuteCommandList as u32,
            &[list, 1],
        ))
        .unwrap();
        assert_eq!(
            get(&mut process, &mut host, &mut backend, immediate),
            ReturnValue::Float(1.5)
        );
        let Object::Texture2D(texture) = process.get(&host, texture, Interface::Texture2D).unwrap()
        else {
            unreachable!()
        };
        let view = device.create_shader_resource_view(&texture, 1, 2).unwrap();
        assert_eq!(view.1.texture_view().resource_min_lod, 0.5);
    }
}

#[test]
fn native_frames_decode_stdcall_cleanup_x64_home_slots_and_float_registers() {
    #[derive(Default)]
    struct Capture(Option<(Option<f32>, Option<u8>)>);
    impl Renderer for Capture {
        fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
        fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
        fn clear_depth_stencil(
            &mut self,
            _: &crate::graphics::Image,
            depth: Option<f32>,
            stencil: Option<u8>,
        ) -> std::result::Result<(), RenderError> {
            self.0 = Some((depth, stencil));
            Ok(())
        }
    }

    use crate::direct3d11::{Texture2DDesc, TextureBind, TextureUsage};
    use crate::graphics::PixelFormat;
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let factory = factory();
        let mut renderer = Capture::default();
        let mut process = Process::new(factory.clone());
        let device = Device::new(factory.enum_adapter(0).unwrap(), &renderer);
        let depth = device
            .create_texture_2d(
                Texture2DDesc {
                    width: 2,
                    height: 2,
                    mip_levels: 1,
                    format: PixelFormat::Z24S8,
                    bind: TextureBind::DEPTH_STENCIL,
                    usage: TextureUsage::Default,
                },
                None,
            )
            .unwrap();
        let depth = device.create_depth_stencil_view(&depth, 0).unwrap();
        let out = host.base + 24;
        process
            .output(
                &mut host,
                out,
                Object::DepthStencil(depth),
                Interface::DepthStencilView,
            )
            .unwrap();
        let depth = memory::pointer(&host, out).unwrap();
        process
            .output(&mut host, out, Object::Device(device), Interface::Device)
            .unwrap();
        let device = memory::pointer(&host, out).unwrap();
        let call = frame(&mut host, 448, &[device, out], None);
        let result = ready(process.invoke_frame(&mut host, &mut renderer, 40, call)).unwrap();
        assert_eq!(result.value, ReturnValue::Void);
        assert_eq!(
            result.x86_stack_argument_bytes,
            u32::from(width == PointerWidth::Bits32) * 8
        );
        let context = memory::pointer(&host, out).unwrap();
        let call = frame(
            &mut host,
            448,
            &[context, depth, 3, 0.375f32.to_bits().into(), 73],
            Some(3),
        );
        let result = ready(process.invoke_frame(&mut host, &mut renderer, 53, call)).unwrap();
        assert_eq!(result.value, ReturnValue::Void);
        assert_eq!(
            result.x86_stack_argument_bytes,
            u32::from(width == PointerWidth::Bits32) * 20
        );
        assert_eq!(renderer.0, Some((Some(0.375), Some(73))));

        let call = frame(&mut host, 448, &[0, 1, 0, 0, 0, 0, 6, out, 0, 0], None);
        let result =
            ready(process.invoke_export(&mut host, &mut renderer, Export::D3D11CreateDevice, call))
                .unwrap();
        assert_eq!(
            result.value,
            ReturnValue::HResult(Error::INVALID_ARGUMENT.0)
        );
        assert_eq!(
            result.x86_stack_argument_bytes,
            u32::from(width == PointerWidth::Bits32) * 40
        );
    }
    for &interface in Interface::ALL {
        for slot in 0..interface.slots() {
            assert!(
                interface.signature(slot).is_some(),
                "{interface:?} slot {slot}"
            );
        }
        assert!(
            interface.signature(interface.slots()).is_none(),
            "{interface:?}"
        );
    }
}

#[test]
fn guest_typed_uav_views_bind_and_reject_duplicate_subresources_atomically() {
    use crate::graphics::{PixelFormat, TypedFormat, modern::TextureSupport};

    #[derive(Default)]
    struct TypedBackend {
        clears: Vec<u32>,
    }
    impl Renderer for TypedBackend {
        fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }

        fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }

        fn modern_texture_support(&self, format: PixelFormat) -> TextureSupport {
            if format == PixelFormat::Typed(TypedFormat::R32Uint) {
                TextureSupport {
                    texture_2d: true,
                    texture_3d: true,
                    typed_uav_load: true,
                    typed_uav_store: true,
                    ..Default::default()
                }
            } else {
                TextureSupport::default()
            }
        }

        fn clear_modern_texture_pattern(
            &mut self,
            images: &[crate::graphics::Image],
            pattern: &[u32],
            _: Option<&crate::graphics::modern::Predicate>,
        ) -> std::result::Result<(), RenderError> {
            assert_eq!(images.len(), 1);
            assert_eq!(images[0].format(), PixelFormat::Typed(TypedFormat::R32Uint));
            self.clears.extend_from_slice(pattern);
            Ok(())
        }
    }

    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let mut process = Process::new(factory());
        let mut backend = TypedBackend::default();
        let native = Device::new(factory().enum_adapter(0).unwrap(), &backend);
        let out = host.base + 32;
        process
            .output(&mut host, out, Object::Device(native), Interface::Device)
            .unwrap();
        let device = memory::pointer(&host, out).unwrap();
        ready(process.invoke(
            &mut host,
            &mut backend,
            device,
            DeviceMethod::GetImmediateContext as u32,
            &[out],
        ))
        .unwrap();
        let context = memory::pointer(&host, out).unwrap();
        let desc = host.store(
            64,
            &[2u32, 2, 2, 1, 42, 1, 0, 0, 0x80, 0, 0]
                .map(u32::to_le_bytes)
                .concat(),
        );
        ready(process.invoke(
            &mut host,
            &mut backend,
            device,
            DeviceMethod::CreateTexture2D as u32,
            &[desc, 0, out],
        ))
        .unwrap();
        let resource = memory::pointer(&host, out).unwrap();
        let words = [42u32, 4, 1, 0, 0].map(u32::to_le_bytes).concat();
        let desc = host.store(64, &words);
        ready(process.invoke(
            &mut host,
            &mut backend,
            device,
            DeviceMethod::CreateUnorderedAccessView as u32,
            &[resource, desc, out],
        ))
        .unwrap();
        let uav = memory::pointer(&host, out).unwrap();
        ready(process.invoke(&mut host, &mut backend, uav, 7, &[out])).unwrap();
        assert_eq!(memory::pointer(&host, out).unwrap(), resource);
        let descriptor = host.base + 96;
        ready(process.invoke(&mut host, &mut backend, uav, 8, &[descriptor])).unwrap();
        assert_eq!(
            memory::read::<20>(&host, descriptor).unwrap().as_slice(),
            words
        );
        let clear = host.store(
            128,
            &[0xfedc_9876u32, 2, 3, 4].map(u32::to_le_bytes).concat(),
        );
        ready(process.invoke(
            &mut host,
            &mut backend,
            context,
            ContextMethod::ClearUnorderedAccessViewUint as u32,
            &[uav, clear],
        ))
        .unwrap();
        assert_eq!(backend.clears, [0xfedc_9876]);
        assert_eq!(
            ready(process.invoke(
                &mut host,
                &mut backend,
                context,
                ContextMethod::ClearUnorderedAccessViewFloat as u32,
                &[uav, clear],
            )),
            Err(Error::INVALID_ARGUMENT)
        );
        assert_eq!(backend.clears, [0xfedc_9876]);
        let size = memory::pointer_bytes(&host);
        let pointer = &uav.to_le_bytes()[..size];
        let binding = host.store(160, pointer);
        ready(process.invoke(
            &mut host,
            &mut backend,
            context,
            ContextMethod::CSSetUnorderedAccessViews as u32,
            &[2, 1, binding, 0],
        ))
        .unwrap();

        let duplicate = host.store(160, &[pointer, pointer].concat());
        ready(process.invoke(
            &mut host,
            &mut backend,
            context,
            ContextMethod::CSSetUnorderedAccessViews as u32,
            &[0, 2, duplicate, 0],
        ))
        .unwrap();
        ready(process.invoke(
            &mut host,
            &mut backend,
            context,
            ContextMethod::CSGetUnorderedAccessViews as u32,
            &[0, 3, out],
        ))
        .unwrap();
        assert_eq!(memory::pointer(&host, out).unwrap(), 0);
        assert_eq!(memory::pointer(&host, out + size as u64).unwrap(), 0);
        assert_eq!(memory::pointer(&host, out + 2 * size as u64).unwrap(), uav);

        let desc = host.store(
            64,
            &[1u32, 1, 2, 1, 42, 0, 0x80, 0, 0]
                .map(u32::to_le_bytes)
                .concat(),
        );
        ready(process.invoke(
            &mut host,
            &mut backend,
            device,
            DeviceMethod::CreateTexture3D as u32,
            &[desc, 0, out],
        ))
        .unwrap();
        let volume = memory::pointer(&host, out).unwrap();
        let mut slices = [0u64; 2];
        for (slice, address) in slices.iter_mut().enumerate() {
            let words = [42, 8, 0, slice as u32, 1].map(u32::to_le_bytes).concat();
            let desc = host.store(64, &words);
            ready(process.invoke(
                &mut host,
                &mut backend,
                device,
                DeviceMethod::CreateUnorderedAccessView as u32,
                &[volume, desc, out],
            ))
            .unwrap();
            *address = memory::pointer(&host, out).unwrap();
            ready(process.invoke(&mut host, &mut backend, *address, 8, &[descriptor])).unwrap();
            assert_eq!(
                memory::read::<20>(&host, descriptor).unwrap().as_slice(),
                words
            );
        }
        let bindings = slices.map(u64::to_le_bytes);
        let duplicate = host.store(160, &[&bindings[0][..size], &bindings[1][..size]].concat());
        ready(process.invoke(
            &mut host,
            &mut backend,
            context,
            ContextMethod::CSSetUnorderedAccessViews as u32,
            &[0, 2, duplicate, 0],
        ))
        .unwrap();
        ready(process.invoke(
            &mut host,
            &mut backend,
            context,
            ContextMethod::CSGetUnorderedAccessViews as u32,
            &[0, 2, out],
        ))
        .unwrap();
        assert_eq!(memory::pointer(&host, out).unwrap(), 0);
        assert_eq!(memory::pointer(&host, out + size as u64).unwrap(), 0);
        for (slot, binding) in bindings.iter().enumerate() {
            let address = host.store(160, &binding[..size]);
            ready(process.invoke(
                &mut host,
                &mut backend,
                context,
                ContextMethod::CSSetUnorderedAccessViews as u32,
                &[slot as u64, 1, address, 0],
            ))
            .unwrap();
        }
        ready(process.invoke(
            &mut host,
            &mut backend,
            context,
            ContextMethod::CSGetUnorderedAccessViews as u32,
            &[0, 2, out],
        ))
        .unwrap();
        assert_eq!(memory::pointer(&host, out).unwrap(), 0);
        assert_eq!(
            memory::pointer(&host, out + size as u64).unwrap(),
            slices[1]
        );
    }
}

#[path = "tests_om.rs"]
mod output_merger;

#[test]
fn guest_deferred_disjoint_query_replays_and_defers_observation() {
    use crate::graphics::GpuTimestamp;

    #[derive(Default)]
    struct Clock(Vec<GpuTimestamp>);
    impl Renderer for Clock {
        fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
        fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
        fn timestamp_frequency(&self) -> Option<u64> {
            Some(1_000_000)
        }
        fn timestamp(&mut self) -> std::result::Result<GpuTimestamp, RenderError> {
            let marker = GpuTimestamp::default();
            self.0.push(marker.clone());
            Ok(marker)
        }
    }

    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let mut process = Process::new(factory());
        let mut backend = Clock::default();
        let native = Device::new(factory().enum_adapter(0).unwrap(), &backend);
        let out = host.base + 64;
        let desc = host.store(0, &[3, 0, 0, 0, 0, 0, 0, 0]);
        process
            .output(&mut host, out, Object::Device(native), Interface::Device)
            .unwrap();
        let device = memory::pointer(&host, out).unwrap();

        macro_rules! call {
            ($object:expr, $method:expr, $args:expr) => {
                ready(process.invoke(&mut host, &mut backend, $object, $method as u32, $args))
            };
        }

        assert_eq!(
            call!(device, DeviceMethod::CreateQuery, &[desc, out]),
            Ok(0)
        );
        let query = memory::pointer(&host, out).unwrap();
        call!(device, DeviceMethod::GetImmediateContext, &[out]).unwrap();
        let immediate = memory::pointer(&host, out).unwrap();
        call!(device, DeviceMethod::CreateDeferredContext, &[0, out]).unwrap();
        let deferred = memory::pointer(&host, out).unwrap();
        assert_eq!(
            call!(deferred, ContextMethod::End, &[query]),
            Err(Error::INVALID_CALL)
        );

        for explicit_end in [true, false] {
            let before = backend.0.len();
            assert_eq!(call!(deferred, ContextMethod::Begin, &[query]), Ok(0));
            assert_eq!(
                call!(deferred, ContextMethod::Begin, &[query]),
                Err(Error::INVALID_CALL)
            );
            if explicit_end {
                call!(deferred, ContextMethod::End, &[query]).unwrap();
            }
            call!(deferred, ContextMethod::FinishCommandList, &[0, out]).unwrap();
            let commands = memory::pointer(&host, out).unwrap();
            assert_eq!(backend.0.len(), before);
            if explicit_end {
                call!(immediate, ContextMethod::Begin, &[query]).unwrap();
                assert_eq!(
                    call!(immediate, ContextMethod::ExecuteCommandList, &[commands, 0]),
                    Err(Error::INVALID_CALL)
                );
                assert_eq!(backend.0.len(), before + 1);
                call!(immediate, ContextMethod::End, &[query]).unwrap();
                backend.0[before].finish(Ok(5));
                backend.0[before + 1].finish(Ok(7));
            }

            let before = backend.0.len();
            call!(immediate, ContextMethod::ExecuteCommandList, &[commands, 0]).unwrap();
            assert_eq!(backend.0.len(), before + 2);
            assert_eq!(
                call!(immediate, ContextMethod::GetData, &[query, 0, 0, 1]),
                Ok(1)
            );
            assert_eq!(
                call!(immediate, ContextMethod::GetData, &[query, out, 16, 1]),
                Ok(1)
            );
            backend.0[before].finish(Ok(10));
            backend.0[before + 1].finish(Ok(20));
            assert_eq!(
                call!(immediate, ContextMethod::GetData, &[query, out, 16, 1]),
                Ok(0)
            );
            assert_eq!(
                memory::read::<8>(&host, out).unwrap(),
                1_000_000u64.to_le_bytes()
            );
            assert_eq!(memory::read::<8>(&host, out + 8).unwrap(), [0; 8]);
        }
    }
}

#[test]
fn guest_pipeline_and_stream_output_query_slots_preserve_sizes_and_results() {
    use crate::graphics::{
        GpuPipelineStatistics, GpuPredicate, GpuStreamOutputStatistics, PipelineStatistics,
        StreamOutputStatistics, modern::BufferMemory,
    };
    const VALUE_BASE: u64 = 0x1234_5678_0000_0000;

    struct Queries;
    impl Renderer for Queries {
        fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
        fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
        fn supports_occlusion_predicates(&self) -> bool {
            true
        }
        fn supports_pipeline_statistics(&self) -> bool {
            true
        }
        fn finish_pipeline_statistics(
            &mut self,
            scope: &BufferMemory,
        ) -> std::result::Result<GpuPipelineStatistics, RenderError> {
            assert_eq!(scope.size(), 88);
            let marker = GpuPipelineStatistics::default();
            marker.finish(Ok(PipelineStatistics {
                ia_vertices: VALUE_BASE + 1,
                ia_primitives: VALUE_BASE + 2,
                vs_invocations: VALUE_BASE + 3,
                gs_invocations: VALUE_BASE + 4,
                gs_primitives: VALUE_BASE + 5,
                clipping_invocations: VALUE_BASE + 6,
                clipping_primitives: VALUE_BASE + 7,
                ps_invocations: VALUE_BASE + 8,
                hs_invocations: VALUE_BASE + 9,
                ds_invocations: VALUE_BASE + 10,
                cs_invocations: VALUE_BASE + 11,
            }));
            Ok(marker)
        }
        fn finish_occlusion(
            &mut self,
            scope: &BufferMemory,
        ) -> std::result::Result<GpuPredicate, RenderError> {
            assert_eq!(scope.size(), 4);
            let marker = GpuPredicate::default();
            marker.finish(Ok(true));
            Ok(marker)
        }
        fn finish_stream_output_statistics(
            &mut self,
            scope: &BufferMemory,
        ) -> std::result::Result<GpuStreamOutputStatistics, RenderError> {
            assert_eq!(scope.size(), 16);
            let marker = GpuStreamOutputStatistics::default();
            marker.finish(Ok(StreamOutputStatistics {
                primitives_written: 0x0000_0010_0000_0021,
                primitives_storage_needed: 0x0000_0020_0000_0082,
            }));
            Ok(marker)
        }
    }

    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let mut process = Process::new(factory());
        let mut backend = Queries;
        let out = host.base + 64;
        let native = Device::new(factory().enum_adapter(0).unwrap(), &backend);
        process
            .output(&mut host, out, Object::Device(native), Interface::Device)
            .unwrap();
        let device = memory::pointer(&host, out).unwrap();
        ready(process.invoke(
            &mut host,
            &mut backend,
            device,
            DeviceMethod::GetImmediateContext as u32,
            &[out],
        ))
        .unwrap();
        let context = memory::pointer(&host, out).unwrap();
        for kind in std::iter::once(4).chain(6u32..=15) {
            let overflow = !kind.is_multiple_of(2);
            let size = if kind == 4 {
                88
            } else if overflow {
                4
            } else {
                16
            };
            let desc = [kind.to_le_bytes(), [0; 4]].concat();
            let input = host.store(0, &desc);
            let method = if overflow {
                DeviceMethod::CreatePredicate
            } else {
                DeviceMethod::CreateQuery
            };
            assert_eq!(
                ready(process.invoke(&mut host, &mut backend, device, method as u32, &[input, 0])),
                Ok(1)
            );
            ready(process.invoke(
                &mut host,
                &mut backend,
                device,
                method as u32,
                &[input, out],
            ))
            .unwrap();
            let query = memory::pointer(&host, out).unwrap();
            assert_eq!(
                host.interface(query).unwrap().interface(),
                if overflow {
                    Interface::Predicate
                } else {
                    Interface::Query
                }
            );
            assert_eq!(
                ready(process.invoke(&mut host, &mut backend, query, 7, &[])),
                Ok(size)
            );
            ready(process.invoke(&mut host, &mut backend, query, 8, &[out])).unwrap();
            assert_eq!(memory::read::<8>(&host, out).unwrap().as_slice(), desc);
            ready(process.invoke(
                &mut host,
                &mut backend,
                context,
                ContextMethod::Begin as u32,
                &[query],
            ))
            .unwrap();
            assert_eq!(
                ready(process.invoke(
                    &mut host,
                    &mut backend,
                    context,
                    ContextMethod::GetData as u32,
                    &[query, 0, 0, 1]
                )),
                Ok(1)
            );
            ready(process.invoke(
                &mut host,
                &mut backend,
                context,
                ContextMethod::End as u32,
                &[query],
            ))
            .unwrap();
            ready(process.invoke(
                &mut host,
                &mut backend,
                context,
                ContextMethod::GetData as u32,
                &[query, out, size, 1],
            ))
            .unwrap();
            if overflow {
                assert_eq!(memory::read::<4>(&host, out).unwrap(), 1u32.to_le_bytes());
                ready(process.invoke(
                    &mut host,
                    &mut backend,
                    context,
                    ContextMethod::SetPredication as u32,
                    &[query, 0],
                ))
                .unwrap();
                ready(process.invoke(
                    &mut host,
                    &mut backend,
                    context,
                    ContextMethod::GetPredication as u32,
                    &[out, 0],
                ))
                .unwrap();
                assert_eq!(memory::pointer(&host, out).unwrap(), query);
                ready(process.invoke(
                    &mut host,
                    &mut backend,
                    context,
                    ContextMethod::SetPredication as u32,
                    &[0, 0],
                ))
                .unwrap();
            } else if kind == 4 {
                let expected: Vec<u8> = (1..=11)
                    .flat_map(|i| (VALUE_BASE + i).to_le_bytes())
                    .collect();
                assert_eq!(memory::read::<88>(&host, out).unwrap().as_slice(), expected);
            } else {
                assert_eq!(
                    memory::read::<16>(&host, out).unwrap().as_slice(),
                    [
                        0x0000_0010_0000_0021u64.to_le_bytes(),
                        0x0000_0020_0000_0082u64.to_le_bytes()
                    ]
                    .concat()
                );
            }
        }
    }
}

#[test]
fn guest_geometry_stream_declarations_select_the_native_output_and_raster_streams() {
    let bytecode = crate::direct3d11::test_dxbc::geometry_multi_stream_shader();
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        host.memory.resize(4096, 0);
        let mut process = Process::new(factory());
        let mut backend = Backend;
        let out = host.base + 64;
        let native = Device::new(factory().enum_adapter(0).unwrap(), &backend);
        process
            .output(&mut host, out, Object::Device(native), Interface::Device)
            .unwrap();
        let device = memory::pointer(&host, out).unwrap();
        let code = host.store(512, &bytecode);
        let slot = DeviceMethod::CreateGeometryShaderWithStreamOutput as u32;
        let bytes = memory::pointer_bytes(&host);
        let record_size = if bytes == 4 { 16 } else { 24 };
        let mut elements = vec![0; record_size * 2];
        for (idx, (stream, semantic, out_slot)) in
            [(3u32, b"VALUE3\0".as_slice(), 0u8), (1, b"COLOR\0", 1)]
                .into_iter()
                .enumerate()
        {
            let name = host.store(352 + idx * 16, semantic);
            let record = &mut elements[idx * record_size..(idx + 1) * record_size];
            record[..4].copy_from_slice(&stream.to_le_bytes());
            record[bytes..bytes * 2].copy_from_slice(&name.to_le_bytes()[..bytes]);
            record[bytes * 2 + 4..bytes * 2 + 7].copy_from_slice(&[3, 1, out_slot]);
        }
        let declarations = host.store(128, &elements);
        let mut args = [
            code,
            bytecode.len() as u64,
            declarations,
            2,
            0,
            0,
            1,
            0,
            out,
        ];
        ready(process.invoke(&mut host, &mut backend, device, slot, &args)).unwrap();
        let reference = host
            .interface(memory::pointer(&host, out).unwrap())
            .unwrap();
        let Object::Shader(super::shaders::Shader::Geometry(shader)) =
            process.object(reference).unwrap()
        else {
            panic!("guest did not create a geometry shader");
        };
        let output = shader.1.program.stream_output.as_ref().unwrap();
        assert_eq!(output.rasterized_stream, Some(1));
        assert_eq!(output.slots[0].as_ref().unwrap().stream, 3);
        assert_eq!(output.slots[1].as_ref().unwrap().stream, 1);
        assert_eq!(output.slots[1].as_ref().unwrap().stride, 4);
        assert_eq!(output.slots[1].as_ref().unwrap().components, [[7, 0]]);

        args[8] = 0;
        args[6] = 4;
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, device, slot, &args)),
            Err(Error::INVALID_ARGUMENT)
        );
        args[6] = u32::MAX.into();
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, device, slot, &args)),
            Ok(1)
        );
        elements[record_size + bytes * 2 + 6] = 0;
        host.store(128, &elements);
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, device, slot, &args)),
            Err(Error::INVALID_ARGUMENT)
        );
    }
}

#[test]
fn guest_typed_buffer_descriptors_keep_format_range_and_identity() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let mut process = Process::new(factory());
        let mut backend = Backend;
        let native = Device::new(factory().enum_adapter(0).unwrap(), &backend);
        let out = host.base + 32;
        process
            .output(&mut host, out, Object::Device(native), Interface::Device)
            .unwrap();
        let device = memory::pointer(&host, out).unwrap();
        let words = |values: &[u32]| -> Vec<u8> {
            values.iter().flat_map(|word| word.to_le_bytes()).collect()
        };
        let desc = host.store(64, &words(&[32, 0, 0x88, 0, 0, 0]));
        ready(process.invoke(
            &mut host,
            &mut backend,
            device,
            DeviceMethod::CreateBuffer as u32,
            &[desc, 0, out],
        ))
        .unwrap();
        let resource = memory::pointer(&host, out).unwrap();

        for (method, format, length, first, count) in [
            (DeviceMethod::CreateShaderResourceView, 43, 24, 1, 3),
            (DeviceMethod::CreateUnorderedAccessView, 42, 20, 1, 3),
            (DeviceMethod::CreateShaderResourceView, 8, 24, 0, 2),
            (DeviceMethod::CreateUnorderedAccessView, 3, 20, 1, 1),
            (DeviceMethod::CreateShaderResourceView, 64, 24, 3, 6),
            (DeviceMethod::CreateShaderResourceView, 54, 24, 1, 2),
            (DeviceMethod::CreateShaderResourceView, 88, 24, 1, 3),
            (DeviceMethod::CreateUnorderedAccessView, 64, 20, 3, 6),
            (DeviceMethod::CreateUnorderedAccessView, 54, 20, 1, 2),
            (DeviceMethod::CreateUnorderedAccessView, 26, 20, 1, 2),
        ] {
            let bytes = words(&[format, 1, first, count, 0, 0]);
            let descriptor = host.store(96, &bytes[..length]);
            ready(process.invoke(
                &mut host,
                &mut backend,
                device,
                method as u32,
                &[resource, descriptor, out],
            ))
            .unwrap();
            let view = memory::pointer(&host, out).unwrap();
            ready(process.invoke(&mut host, &mut backend, view, 7, &[out])).unwrap();
            assert_eq!(memory::pointer(&host, out).unwrap(), resource);
            let decoded = host.store(128, &[0xff; 24]);
            ready(process.invoke(&mut host, &mut backend, view, 8, &[decoded])).unwrap();
            assert_eq!(
                memory::read_vec(&host, decoded, length).unwrap(),
                bytes[..length]
            );
            let invalid = host.store(160, &words(&[format, 1, 32, 2, 0, 0]));
            assert_eq!(
                ready(process.invoke(
                    &mut host,
                    &mut backend,
                    device,
                    method as u32,
                    &[resource, invalid, out],
                )),
                Err(Error::INVALID_ARGUMENT)
            );
        }
    }
}

#[test]
fn device_creation_rejects_partially_overlapping_guest_outputs() {
    use crate::direct3d11::creation::*;
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let mut process = Process::new(factory());
        let renderer = Backend;
        let out = host.store(64, &[0xac; 16]);
        let pointer_overlap = out + memory::pointer_bytes(&host) as u64 - 1;
        for (level, context) in [(pointer_overlap, 0), (0, pointer_overlap)] {
            assert_eq!(
                process.d3d11_create_device(
                    &mut host,
                    &renderer,
                    [
                        0,
                        DRIVER_HARDWARE.into(),
                        0,
                        0,
                        0,
                        0,
                        SDK_VERSION.into(),
                        out,
                        level,
                        context
                    ],
                ),
                Err(Error::INVALID_ARGUMENT)
            );
            assert_eq!(memory::read::<16>(&host, out).unwrap(), [0xac; 16]);
            assert!(host.interfaces.is_empty());
        }
    }
}

#[test]
fn guest_buffer_render_view_preserves_offset_and_resource_identity() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let mut process = Process::new(factory());
        let mut backend = Backend;
        let native = Device::new(factory().enum_adapter(0).unwrap(), &backend);
        let out = host.base + 32;
        process
            .output(&mut host, out, Object::Device(native), Interface::Device)
            .unwrap();
        let device = memory::pointer(&host, out).unwrap();
        let desc = host.store(
            64,
            &[32u32, 0, 0x20, 0, 0, 0].map(u32::to_le_bytes).concat(),
        );
        ready(process.invoke(
            &mut host,
            &mut backend,
            device,
            DeviceMethod::CreateBuffer as u32,
            &[desc, 0, out],
        ))
        .unwrap();
        let buffer = memory::pointer(&host, out).unwrap();
        assert_eq!(
            ready(process.invoke(
                &mut host,
                &mut backend,
                device,
                DeviceMethod::CreateRenderTargetView as u32,
                &[buffer, 0, out],
            )),
            Err(Error::INVALID_ARGUMENT)
        );
        let expected = [28u32, 1, 3, 2, 0].map(u32::to_le_bytes).concat();
        let desc = host.store(128, &expected[..16]);
        ready(process.invoke(
            &mut host,
            &mut backend,
            device,
            DeviceMethod::CreateRenderTargetView as u32,
            &[buffer, desc, out],
        ))
        .unwrap();
        let view = memory::pointer(&host, out).unwrap();
        ready(process.invoke(&mut host, &mut backend, view, 7, &[out])).unwrap();
        assert_eq!(memory::pointer(&host, out).unwrap(), buffer);
        let got = host.store(176, &[0xff; 20]);
        ready(process.invoke(&mut host, &mut backend, view, 8, &[got])).unwrap();
        assert_eq!(memory::read::<20>(&host, got).unwrap().as_slice(), expected);
        let Object::RenderTarget(view) = process
            .get(&host, view, Interface::RenderTargetView)
            .unwrap()
        else {
            unreachable!()
        };
        assert_eq!(view.dimensions(), (2, 1));
        assert_eq!(view.1.buffer().unwrap().bytes(), 12..20);
    }
}

#[test]
fn guest_indirect_calls_use_the_ordered_renderer_entry_for_immediate_and_deferred_draws() {
    use crate::{
        direct3d11::{
            BufferBind, BufferDesc, BufferUsage, InputElement, Texture2DDesc, TextureBind,
            TextureUsage, test_dxbc,
        },
        graphics::{
            PixelFormat,
            modern::{self, VertexFormat, Viewport},
            programmable::{Assembly, IndexWidth},
        },
    };

    #[derive(Default)]
    struct Receiver(Vec<(u32, bool)>);

    impl Renderer for Receiver {
        fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }

        fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }

        fn draw_modern_indirect(
            &mut self,
            draw: &modern::Draw<'_>,
            _: &modern::BufferMemory,
            offset: u32,
            _: &[modern::BufferMemory],
        ) -> std::result::Result<(), RenderError> {
            self.0.push((offset, draw.indices.is_some()));
            Ok(())
        }

        fn draw_modern_indirect_with_readback(
            &mut self,
            _: &modern::Draw<'_>,
            _: &modern::BufferMemory,
            _: u32,
            _: &[modern::BufferMemory],
        ) -> impl Future<Output = std::result::Result<(), RenderError>> {
            std::future::ready(Err(RenderError::Unsupported))
        }
    }

    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let mut process = Process::new(factory());
        let mut backend = Receiver::default();
        let device = Device::new(factory().enum_adapter(0).unwrap(), &backend);
        let immediate = device.immediate_context();
        let deferred = device.create_deferred_context().unwrap();
        let target = device
            .create_render_target_view(
                &device
                    .create_texture_2d(
                        Texture2DDesc {
                            width: 2,
                            height: 2,
                            mip_levels: 1,
                            format: PixelFormat::Abgr8888,
                            bind: TextureBind::RENDER_TARGET,
                            usage: TextureUsage::Default,
                        },
                        None,
                    )
                    .unwrap(),
            )
            .unwrap();
        let vertex = device
            .create_vertex_shader(&test_dxbc::vertex_shader())
            .unwrap();
        let pixel = device
            .create_pixel_shader(&test_dxbc::pixel_shader())
            .unwrap();
        let element = InputElement {
            semantic: "POSITION",
            semantic_index: 0,
            slot: 0,
            offset: 0,
            format: VertexFormat::Float4,
            per_instance: false,
        };
        let layout = device
            .create_input_layout(
                &[
                    element,
                    InputElement {
                        semantic: "COLOR",
                        offset: 16,
                        ..element
                    },
                ],
                &vertex,
            )
            .unwrap();
        let indices = device
            .create_buffer(
                BufferDesc {
                    byte_width: 4,
                    bind: BufferBind::INDEX,
                    usage: BufferUsage::Default,
                },
                None,
            )
            .unwrap();
        for context in [&immediate, deferred.state_context()] {
            context.set_render_target(Some(&target)).unwrap();
            context
                .set_viewport(Some(Viewport {
                    x: 0.,
                    y: 0.,
                    width: 2.,
                    height: 2.,
                    near: 0.,
                    far: 1.,
                }))
                .unwrap();
            context.set_topology(Some(Assembly::Triangles)).unwrap();
            context.set_vertex_shader(Some(&vertex)).unwrap();
            context.set_pixel_shader(Some(&pixel)).unwrap();
            context.set_input_layout(Some(&layout)).unwrap();
            context
                .set_index_buffer(Some(&indices), IndexWidth::U16, 0)
                .unwrap();
        }

        let arguments = device
            .create_indirect_buffer(
                BufferDesc {
                    byte_width: 40,
                    bind: BufferBind(0),
                    usage: BufferUsage::Default,
                },
                None,
                None,
            )
            .unwrap();
        let out = host.base + 32;
        let mut publish = |object, interface| {
            process.output(&mut host, out, object, interface).unwrap();
            memory::pointer(&host, out).unwrap()
        };
        let immediate = publish(Object::Immediate(immediate), Interface::DeviceContext);
        let deferred = publish(
            Object::Deferred(Rc::new(RefCell::new(deferred))),
            Interface::DeviceContext,
        );
        let arguments = publish(Object::Buffer(arguments), Interface::Buffer);

        ready(process.invoke(
            &mut host,
            &mut backend,
            immediate,
            ContextMethod::DrawInstancedIndirect as u32,
            &[arguments, 4],
        ))
        .unwrap();
        assert_eq!(backend.0, [(4, false)]);
        ready(process.invoke(
            &mut host,
            &mut backend,
            deferred,
            ContextMethod::DrawIndexedInstancedIndirect as u32,
            &[arguments, 20],
        ))
        .unwrap();
        assert_eq!(backend.0, [(4, false)]);
        ready(process.invoke(
            &mut host,
            &mut backend,
            deferred,
            ContextMethod::FinishCommandList as u32,
            &[0, out],
        ))
        .unwrap();
        let list = memory::pointer(&host, out).unwrap();
        ready(process.invoke(
            &mut host,
            &mut backend,
            immediate,
            ContextMethod::ExecuteCommandList as u32,
            &[list, 1],
        ))
        .unwrap();
        assert_eq!(backend.0, [(4, false), (20, true)]);
    }
}

#[derive(Default)]
struct ExclusiveOutput {
    claim: std::cell::Cell<Option<u64>>,
    released: std::cell::Cell<u32>,
    pending: std::cell::Cell<bool>,
    disjoint: std::cell::Cell<bool>,
    timing_unavailable: std::cell::Cell<bool>,
    display_mode: std::cell::Cell<Option<dxgi::DisplayMode>>,
}

struct TestFullscreen(Rc<ExclusiveOutput>, u64);

impl dxgi::FullscreenLease for TestFullscreen {
    fn is_active(&self) -> bool {
        self.0.claim.get() == Some(self.1)
    }

    fn leave(&mut self) -> dxgi::Result<dxgi::ModeChange<()>> {
        if self.0.pending.get() {
            return Ok(dxgi::ModeChange::InProgress);
        }
        self.0.claim.set(None);
        Ok(dxgi::ModeChange::Complete(()))
    }

    fn resize_target(
        &mut self,
        mode: dxgi::DisplayMode,
    ) -> dxgi::Result<dxgi::ModeChange<[u32; 2]>> {
        self.0.display_mode.set(Some(mode));
        Ok(dxgi::ModeChange::Complete(mode.extent))
    }

    fn frame_statistics(&self) -> dxgi::Result<dxgi::FrameStatistics> {
        if self.0.timing_unavailable.get() {
            return Err(dxgi::Error::UNSUPPORTED);
        }
        if self.0.disjoint.replace(false) {
            return Err(dxgi::Error::FRAME_STATISTICS_DISJOINT);
        }
        Ok(dxgi::FrameStatistics {
            present_count: 3,
            present_refresh_count: 7,
            sync_refresh_count: 29,
            sync_qpc_time: 0x1234_5678_9abc_i64,
            sync_gpu_time: 0,
        })
    }
}

impl Drop for TestFullscreen {
    fn drop(&mut self) {
        if dxgi::FullscreenLease::is_active(self) {
            self.0.claim.set(None);
            self.0.released.set(self.0.released.get() + 1);
        }
    }
}

#[derive(Default)]
struct WindowBackend {
    allocation_failure: bool,
    evict_mip: bool,
    media_refresh: u32,
    presented_rotation: Option<u32>,
    captured_rotation: Option<u32>,
}

impl WindowBackend {
    fn record_refresh(&mut self, statistics: &crate::graphics::FlipStatistics, interval: u8) {
        self.media_refresh += u32::from(interval.max(1));
        statistics.record(
            self.media_refresh,
            500_000_000_000 + u64::from(self.media_refresh) * 20_000_000,
        );
    }
}

impl Renderer for WindowBackend {
    async fn prepare_images(
        &mut self,
        _: &[crate::graphics::Image],
    ) -> std::result::Result<(), RenderError> {
        if std::mem::take(&mut self.allocation_failure) {
            Err(RenderError::OutOfMemory)
        } else {
            Ok(())
        }
    }
    fn image_resident(&self, image: &crate::graphics::Image) -> bool {
        !self.evict_mip || image.width() != 2
    }
    fn modern_buffer_resident(&self, _: &crate::graphics::modern::BufferMemory) -> bool {
        true
    }

    fn modern_texture_support(
        &self,
        format: crate::graphics::PixelFormat,
    ) -> crate::graphics::modern::TextureSupport {
        crate::graphics::modern::TextureSupport {
            display: matches!(format, crate::graphics::PixelFormat::Typed(format) if format.displayable()),
            ..Default::default()
        }
    }

    fn preload(&mut self, _: &crate::graphics::Image) -> std::result::Result<(), RenderError> {
        Ok(())
    }

    fn with_present_window<T>(
        &mut self,
        _: u64,
        _: u64,
        operation: impl FnOnce(&mut Self) -> std::result::Result<T, RenderError>,
    ) -> std::result::Result<T, RenderError> {
        operation(self)
    }

    fn copy_rect(
        &mut self,
        source: &crate::graphics::Image,
        region: crate::graphics::Rect,
        destination: &crate::graphics::Image,
        x: u32,
        y: u32,
    ) -> std::result::Result<(), RenderError> {
        assert_eq!((region, x, y), (source.bounds(), 0, 0));
        assert_eq!(source.bounds(), destination.bounds());
        Ok(())
    }

    fn present_flip_image(
        &mut self,
        image: &crate::graphics::Image,
        frame: crate::graphics::FlipPresentation<'_>,
    ) -> std::result::Result<Option<crate::graphics::BlitCompletion>, RenderError> {
        self.present_display_image(image, frame.rotation, frame.gamma)?;
        if let Some(statistics) = frame.statistics {
            self.record_refresh(statistics, frame.interval);
        }
        self.blit_completion()
    }

    fn supports_decode_presentation(&self, ten_bit: bool) -> bool {
        !ten_bit
    }

    fn present_decode_image(
        &mut self,
        frame: crate::graphics::VideoPresentation<'_>,
    ) -> std::result::Result<Option<crate::graphics::BlitCompletion>, RenderError> {
        self.record_refresh(frame.statistics, frame.interval);
        self.blit_completion()
    }

    fn present_display_image(
        &mut self,
        _: &crate::graphics::Image,
        rotation: u32,
        _: Option<&Rc<[[u16; 256]; 3]>>,
    ) -> std::result::Result<(), RenderError> {
        self.presented_rotation = Some(rotation);
        Ok(())
    }

    fn copy_display_image(
        &mut self,
        _: &crate::graphics::Image,
        _: &crate::graphics::Image,
        rotation: u32,
    ) -> std::result::Result<(), RenderError> {
        self.captured_rotation = Some(rotation);
        Ok(())
    }

    fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }

    fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }
}

#[test]
fn guest_factory_creates_swap_chains_and_reports_live_descriptions() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let factory =
            dxgi::Factory::new(vec![dxgi::AdapterDesc::new(1), dxgi::AdapterDesc::new(2)]).unwrap();
        let mut process = Process::new(factory.clone());
        let mut backend = WindowBackend::default();
        let device = Device::new(factory.enum_adapter(0).unwrap(), &backend);
        let out_device = host.base + 16;
        let out_factory = host.base + 24;
        process
            .output(
                &mut host,
                out_device,
                Object::Device(device),
                Interface::DxgiDevice,
            )
            .unwrap();
        process
            .output(
                &mut host,
                out_factory,
                Object::Factory(factory),
                Interface::DxgiFactory,
            )
            .unwrap();
        let device = memory::pointer(&host, out_device).unwrap();
        let factory = memory::pointer(&host, out_factory).unwrap();
        let (window_offset, size) = creation::swap_chain_layout(&host);
        let pointer_size = memory::pointer_bytes(&host);
        let hwnd = host.base + 128;
        let window_end = window_offset + pointer_size;
        let mut desc = [0; 72];
        let words = [0u32, 0, 60000, 1001, 24, 2, 1, 1, 0, 0x70, 2];
        for (bytes, word) in desc.chunks_exact_mut(4).zip(words) {
            bytes.copy_from_slice(&word.to_le_bytes());
        }
        desc[window_offset..window_end].copy_from_slice(&hwnd.to_le_bytes()[..pointer_size]);
        desc[window_end] = 1;
        desc[window_end + 4] = 1;
        let input = host.store(64, &desc[..size]);
        let out_chain = host.base + 32;
        let owned = process.entries.len();
        for usage in [0x21u32, 0x22, 0x23, 0x2f, 0xa0, 0x120, 0x220, 0x8000_0020] {
            host.store(64 + 36, &usage.to_le_bytes());
            assert_eq!(
                ready(process.invoke(
                    &mut host,
                    &mut backend,
                    factory,
                    10,
                    &[device, input, out_chain]
                )),
                Err(Error::INVALID_CALL),
                "usage {usage:#x}"
            );
        }
        for usage in [0u32, 0x40, 0x420] {
            host.store(64 + 36, &usage.to_le_bytes());
            assert_eq!(
                ready(process.invoke(
                    &mut host,
                    &mut backend,
                    factory,
                    10,
                    &[device, input, out_chain]
                )),
                Err(Error::UNSUPPORTED),
                "usage {usage:#x}"
            );
        }
        assert_eq!(process.entries.len(), owned);
        assert_eq!(memory::pointer(&host, out_chain).unwrap(), 0);
        host.store(64 + 36, &desc[36..40]);
        let invalid = host.base + 1024;
        assert_eq!(
            ready(process.invoke(
                &mut host,
                &mut backend,
                factory,
                10,
                &[device, input, invalid]
            )),
            Err(POINTER)
        );
        assert_eq!(process.entries.len(), owned);
        assert_eq!(
            ready(process.invoke(
                &mut host,
                &mut backend,
                factory,
                10,
                &[device, input, out_chain]
            )),
            Ok(0)
        );
        let chain = memory::pointer(&host, out_chain).unwrap();
        assert_eq!(
            host.interface(chain).unwrap().interface(),
            Interface::DxgiSwapChain
        );
        let out_desc = host.store(160, &[0x73; 72]);
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, chain, 12, &[out_desc])),
            Ok(0)
        );
        desc[..4].copy_from_slice(&640u32.to_le_bytes());
        desc[4..8].copy_from_slice(&480u32.to_le_bytes());
        assert_eq!(&host.memory[160..160 + size], &desc[..size]);
        host.store(64 + 36, &0x10u32.to_le_bytes());
        assert_eq!(
            ready(process.invoke(
                &mut host,
                &mut backend,
                factory,
                10,
                &[device, input, out_chain]
            )),
            Ok(0)
        );
        let shader_chain = memory::pointer(&host, out_chain).unwrap();
        let iid = host.store(296, &Interface::Texture2D.iid());
        let buffer_out = host.base + 48;
        assert_eq!(
            ready(process.invoke(
                &mut host,
                &mut backend,
                shader_chain,
                9,
                &[0, iid, buffer_out]
            )),
            Ok(0)
        );
        let buffer = memory::pointer(&host, buffer_out).unwrap();
        let Object::Texture2D(texture) = process.get(&host, buffer, Interface::Texture2D).unwrap()
        else {
            panic!("swap buffer texture")
        };
        assert_eq!(
            texture.desc().bind,
            super::super::TextureBind::SHADER_RESOURCE
        );
        assert!(
            texture
                .device()
                .create_shader_resource_view(&texture, 0, 1)
                .is_ok()
        );
        assert!(matches!(
            texture.device().create_render_target_view(&texture),
            Err(Error::INVALID_ARGUMENT)
        ));
        drop(texture);
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, buffer, 2, &[])),
            Ok(0)
        );
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, shader_chain, 2, &[])),
            Ok(0)
        );
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, chain, 13, &[0, 12, 8, 89, 0])),
            Ok(0)
        );
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, chain, 12, &[out_desc])),
            Ok(0)
        );
        desc[..4].copy_from_slice(&12u32.to_le_bytes());
        desc[4..8].copy_from_slice(&8u32.to_le_bytes());
        desc[16..20].copy_from_slice(&89u32.to_le_bytes());
        assert_eq!(&host.memory[160..160 + size], &desc[..size]);
        assert_eq!(
            ready(process.invoke(
                &mut host,
                &mut backend,
                chain,
                8,
                &[0, dxgi::PRESENT_TEST.into()]
            )),
            Ok(0)
        );
        let mode_words = [32u32, 24, 0, 0, 0, 0, 0].map(u32::to_le_bytes);
        let mode = host.store(264, mode_words.as_flattened());
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, chain, 10, &[0, 0])),
            Ok(0)
        );
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, chain, 10, &[1, 0])),
            Err(dxgi::Error::NOT_CURRENTLY_AVAILABLE.into())
        );
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, chain, 14, &[mode])),
            Err(dxgi::Error::NOT_CURRENTLY_AVAILABLE.into())
        );
        assert_eq!(host.window_extent(hwnd), Ok([640, 480]));
        host.resizable_window = Some([640, 480]);
        let iid = host.store(280 + 16, &Interface::Texture2D.iid());
        let buffer_out = host.base + 48;
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, chain, 9, &[0, iid, buffer_out])),
            Ok(0)
        );
        let buffer = memory::pointer(&host, buffer_out).unwrap();
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, chain, 14, &[mode])),
            Ok(0)
        );
        assert_eq!(host.window_extent(hwnd), Ok([32, 24]));
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, chain, 12, &[out_desc])),
            Ok(0)
        );
        assert_eq!(&host.memory[160..160 + size], &desc[..size]);
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, chain, 13, &[0, 0, 0, 0, 0])),
            Err(Error::INVALID_CALL)
        );
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, buffer, 2, &[])),
            Ok(0)
        );
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, chain, 13, &[0, 0, 0, 0, 0])),
            Ok(0)
        );
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, chain, 12, &[out_desc])),
            Ok(0)
        );
        assert_eq!(memory::at_u32(&host.memory, 160), 32);
        assert_eq!(memory::at_u32(&host.memory, 164), 24);
        let associated = host.base + 40;
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, factory, 9, &[associated])),
            Ok(0)
        );
        assert_eq!(memory::pointer(&host, associated).unwrap(), 0);
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, factory, 8, &[hwnd, 0])),
            Err(dxgi::Error::NOT_CURRENTLY_AVAILABLE.into())
        );
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, factory, 8, &[hwnd, 1])),
            Ok(0)
        );
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, factory, 9, &[associated])),
            Ok(0)
        );
        assert_eq!(memory::pointer(&host, associated).unwrap(), hwnd);
        host.window_monitoring = Some(None);
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, factory, 8, &[hwnd, 2])),
            Ok(0)
        );
        assert_eq!(host.window_monitoring, Some(Some((hwnd, 2))));
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, factory, 8, &[0, 0])),
            Ok(0)
        );
        assert_eq!(host.window_monitoring, Some(None));
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, factory, 9, &[associated])),
            Ok(0)
        );
        assert_eq!(memory::pointer(&host, associated).unwrap(), 0);
        let stats = host.store(336, &[0x91; 36]);
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, chain, 16, &[stats])),
            Ok(0)
        );
        assert_eq!(
            &host.memory[336..372],
            &[&[0; 32][..], &[0x91; 4][..]].concat()
        );
        let output_ptr = host.base + 56;
        let adapter_ptr = host.base + 400;
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, device, 7, &[adapter_ptr])),
            Ok(0)
        );
        let adapter = memory::pointer(&host, adapter_ptr).unwrap();
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, chain, 15, &[output_ptr])),
            Err(Error::UNSUPPORTED)
        );
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, adapter, 7, &[0, output_ptr])),
            Err(dxgi::Error::NOT_FOUND.into())
        );
        let mut device_name = [0u16; 32];
        device_name[..4].copy_from_slice(&[b'V'.into(), b'I'.into(), b'R'.into(), b'T'.into()]);
        let desc_monitor = dxgi::MonitorDesc {
            adapter_luid: 2,
            handle: host.base + 456,
            device_name,
            desktop_rect: [-1920, -12, 0, 1080],
            attached_to_desktop: true,
            rotation: 2,
        };
        host.dxgi_monitor = Some((hwnd, desc_monitor));
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, chain, 15, &[output_ptr])),
            Ok(0)
        );
        let monitor = memory::pointer(&host, output_ptr).unwrap();
        assert_eq!(
            host.interface(monitor).unwrap().interface(),
            Interface::DxgiOutput
        );
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, adapter, 7, &[0, output_ptr])),
            Err(dxgi::Error::NOT_FOUND.into())
        );
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, factory, 7, &[1, adapter_ptr])),
            Ok(0)
        );
        let output_owner = memory::pointer(&host, adapter_ptr).unwrap();
        assert_ne!(output_owner, adapter);
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, output_owner, 7, &[0, output_ptr])),
            Ok(0)
        );
        assert_eq!(memory::pointer(&host, output_ptr).unwrap(), monitor);
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, monitor, 2, &[])),
            Ok(1)
        );
        let monitor_desc = host.store(512, &[0xa5; 100]);
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, monitor, 7, &[monitor_desc])),
            Ok(0)
        );
        assert_eq!(
            &host.memory[512..520],
            &[b'V', 0, b'I', 0, b'R', 0, b'T', 0]
        );
        assert_eq!(memory::at_u32(&host.memory, 512 + 64) as i32, -1920);
        assert_eq!(memory::at_u32(&host.memory, 512 + 84), 2);
        assert_eq!(
            memory::pointer(&host, monitor_desc + 88).unwrap(),
            desc_monitor.handle
        );
        assert_eq!(host.memory[512 + 88 + pointer_size], 0xa5);
        host.dxgi_monitor.as_mut().unwrap().1.desktop_rect[0] = -2000;
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, monitor, 7, &[monitor_desc])),
            Ok(0)
        );
        assert_eq!(memory::at_u32(&host.memory, 512 + 64) as i32, -2000);
        let iadapter = host.store(464, &Interface::DxgiAdapter.iid());
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, monitor, 6, &[iadapter, output_ptr])),
            Ok(0)
        );
        assert_eq!(memory::pointer(&host, output_ptr).unwrap(), output_owner);
        // A registered output is insufficient to claim exclusive ownership.
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, chain, 10, &[1, monitor])),
            Err(dxgi::Error::NOT_CURRENTLY_AVAILABLE.into())
        );
        host.exclusive_error = Some(Error::DRIVER_INTERNAL_ERROR);
        let fullscreen_frame = frame(&mut host, 768, &[chain, 1, monitor], None);
        assert_eq!(
            ready(process.invoke_frame(&mut host, &mut backend, 10, fullscreen_frame)),
            Ok(Completion {
                value: ReturnValue::HResult(Error::DRIVER_INTERNAL_ERROR.0),
                x86_stack_argument_bytes: if width == PointerWidth::Bits32 { 12 } else { 0 },
            })
        );
        host.exclusive_error = None;
        let state = Rc::new(ExclusiveOutput::default());
        host.exclusive = Some(state.clone());
        let fullscreen = host.base + 384;
        state.pending.set(true);
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, chain, 10, &[1, 0])),
            Ok(0x087a0008)
        );
        assert_eq!(
            ready(process.invoke(
                &mut host,
                &mut backend,
                chain,
                11,
                &[fullscreen, output_ptr]
            )),
            Ok(0)
        );
        assert_eq!(memory::at_u32(&host.memory, 384), 0);
        assert_eq!(memory::pointer(&host, output_ptr).unwrap(), 0);
        state.pending.set(false);
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, chain, 10, &[1, monitor])),
            Ok(0)
        );
        assert_eq!(state.claim.get(), Some(desc_monitor.handle));
        // The chain retains the monitor even after the last guest reference.
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, monitor, 2, &[])),
            Ok(0)
        );
        assert_eq!(
            ready(process.invoke(
                &mut host,
                &mut backend,
                chain,
                11,
                &[fullscreen, output_ptr]
            )),
            Ok(0)
        );
        assert_eq!(memory::at_u32(&host.memory, 384), 1);
        assert_eq!(memory::pointer(&host, output_ptr).unwrap(), monitor);
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, chain, 15, &[output_ptr])),
            Ok(0)
        );
        assert_eq!(memory::pointer(&host, output_ptr).unwrap(), monitor);
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, monitor, 2, &[])),
            Ok(1)
        );
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, chain, 12, &[out_desc])),
            Ok(0)
        );
        assert_eq!(memory::at_u32(&host.memory, 160 + window_end), 0);

        let stats = host.store(336, &[0x91; 36]);
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, chain, 16, &[stats])),
            Err(dxgi::Error::FRAME_STATISTICS_DISJOINT.into())
        );
        assert_eq!(host.memory[336..372], [0x91; 36]);
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, chain, 16, &[stats])),
            Ok(0)
        );

        let invalid_mode = host.store(264, &[0; 28]);
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, chain, 14, &[invalid_mode])),
            Err(Error::INVALID_CALL)
        );
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, chain, 16, &[stats])),
            Ok(0)
        );
        let mode_words = [800u32, 600, 120, 1, 89, 1, 2].map(u32::to_le_bytes);
        let mode = host.store(264, mode_words.as_flattened());
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, chain, 14, &[mode])),
            Ok(0)
        );
        assert_eq!(
            state.display_mode.get(),
            Some(dxgi::DisplayMode {
                extent: [800, 600],
                refresh: [120, 1],
                format: Some(crate::graphics::PixelFormat::Typed(
                    crate::graphics::TypedFormat::Rgb10A2XrBias
                )),
                scanline_ordering: 1,
                scaling: 2,
            })
        );
        host.store(336, &[0x91; 36]);
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, chain, 16, &[stats])),
            Err(dxgi::Error::FRAME_STATISTICS_DISJOINT.into())
        );
        assert_eq!(host.memory[336..372], [0x91; 36]);
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, chain, 16, &[stats])),
            Ok(0)
        );
        assert_eq!(memory::at_u32(&host.memory, 336), 3);
        assert_eq!(memory::at_u32(&host.memory, 340), 7);
        assert_eq!(memory::at_u32(&host.memory, 344), 29);
        assert_eq!(host.memory[348..352], [0; 4]);
        assert_eq!(host.memory[352..360], 0x1234_5678_9abc_i64.to_le_bytes());
        assert_eq!(host.memory[360..368], [0; 8]);
        assert_eq!(host.memory[368..372], [0x91; 4]);

        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, chain, 13, &[0, 4, 2, 0, 0])),
            Ok(0)
        );
        host.store(336, &[0x91; 36]);
        state.disjoint.set(true);
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, chain, 16, &[stats])),
            Err(dxgi::Error::FRAME_STATISTICS_DISJOINT.into())
        );
        assert_eq!(host.memory[336..372], [0x91; 36]);
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, chain, 16, &[stats])),
            Ok(0)
        );
        state.timing_unavailable.set(true);
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, chain, 16, &[stats])),
            Err(dxgi::Error::FRAME_STATISTICS_DISJOINT.into())
        );
        state.timing_unavailable.set(false);
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, chain, 16, &[stats])),
            Err(dxgi::Error::FRAME_STATISTICS_DISJOINT.into())
        );
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, chain, 16, &[stats])),
            Ok(0)
        );
        state.pending.set(true);
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, chain, 10, &[0, 0])),
            Ok(0x087a0008)
        );
        assert_eq!(state.claim.get(), Some(desc_monitor.handle));
        state.pending.set(false);
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, chain, 10, &[0, 0])),
            Ok(0)
        );
        assert_eq!(state.claim.get(), None);
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, chain, 10, &[1, 0])),
            Ok(0)
        );
        // System revocation changes reported state before any explicit exit.
        state.claim.set(None);
        assert_eq!(
            ready(process.invoke(
                &mut host,
                &mut backend,
                chain,
                11,
                &[fullscreen, output_ptr]
            )),
            Ok(0)
        );
        assert_eq!(memory::at_u32(&host.memory, 384), 0);
        assert_eq!(memory::pointer(&host, output_ptr).unwrap(), 0);
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, chain, 10, &[1, 0])),
            Ok(0)
        );
        let iid = host.store(240, &Interface::DxgiDevice.iid());
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, chain, 7, &[iid, out_chain])),
            Ok(0)
        );
        assert_eq!(memory::pointer(&host, out_chain).unwrap(), device);
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, chain, 2, &[])),
            Ok(0)
        );
        assert_eq!(state.claim.get(), None);
        assert_eq!(state.released.get(), 1);
        desc[window_end..window_end + 4].fill(0);
        let in_desc = host.store(80, &desc[..size]);
        host.exclusive = None;
        assert_eq!(
            ready(process.invoke(
                &mut host,
                &mut backend,
                factory,
                10,
                &[device, in_desc, out_chain]
            )),
            Ok(0x087a0001)
        );
        let new_chain = memory::pointer(&host, out_chain).unwrap();
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, new_chain, 12, &[out_desc])),
            Ok(0)
        );
        assert_eq!(memory::at_u32(&host.memory, 160 + window_end), 1);
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, new_chain, 2, &[])),
            Ok(0)
        );
        host.exclusive = Some(state.clone());
        assert_eq!(
            ready(process.invoke(
                &mut host,
                &mut backend,
                factory,
                10,
                &[device, in_desc, out_chain]
            )),
            Ok(0)
        );
        let new_chain = memory::pointer(&host, out_chain).unwrap();
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, new_chain, 12, &[out_desc])),
            Ok(0)
        );
        assert_eq!(memory::at_u32(&host.memory, 160 + window_end), 0);
        assert_eq!(state.claim.get(), Some(desc_monitor.handle));
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, new_chain, 2, &[])),
            Ok(0)
        );
        assert_eq!(state.claim.get(), None);
        assert_eq!(state.released.get(), 2);
    }
}

#[test]
fn dxgi_adapter_revisions_snapshot_and_write_native_width_descriptors() {
    use crate::dxgi::{AdapterClass, AdapterMetadata, AdapterRegistry, AdapterSnapshot};

    let mut metadata = AdapterMetadata::default().with_description("GPU");
    metadata.class = AdapterClass::Software;
    metadata.hardware_ids = [19, 39, 57, 81];
    metadata.memory_bytes = [0x1_2345_6789, 128, 256];
    metadata.supports_d3d10_1 = true;
    let luid = 0x7654_3210_1234_5678;
    let entry =
        AdapterSnapshot::new(dxgi::AdapterDesc::new(luid), Vec::new()).with_metadata(metadata);
    for (width, base_size, desc1_size) in [
        (PointerWidth::Bits32, 292, 296),
        (PointerWidth::Bits64, 304, 312),
    ] {
        let registry = AdapterRegistry::new(vec![entry.clone()]).unwrap();
        let mut host = Guest::new(width);
        let mut process = Process::new(registry.create_factory());
        let mut backend = Backend;
        let out = host.base + 32;
        let iid = host.store(0, &Interface::DxgiFactory1.iid());
        process.create_dxgi_factory(&mut host, iid, out).unwrap();
        let factory = memory::pointer(&host, out).unwrap();
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, factory, 13, &[])),
            Ok(1)
        );
        ready(process.invoke(&mut host, &mut backend, factory, 12, &[0, out])).unwrap();
        let adapter = memory::pointer(&host, out).unwrap();
        assert_eq!(
            host.interface(adapter).unwrap().interface(),
            Interface::DxgiAdapter1
        );
        let address = host.store(128, &[0x91; 320]);
        ready(process.invoke(&mut host, &mut backend, adapter, 8, &[address])).unwrap();
        assert_eq!(&host.memory[128..134], &[b'G', 0, b'P', 0, b'U', 0]);
        assert_eq!(
            &host.memory[128 + 256..128 + 272],
            [19u32, 39, 57, 81].map(u32::to_le_bytes).as_flattened()
        );
        assert_eq!(
            &host.memory[128 + base_size - 8..128 + base_size],
            &luid.to_le_bytes()
        );
        assert_eq!(host.memory[128 + base_size], 0x91);
        ready(process.invoke(&mut host, &mut backend, adapter, 10, &[address])).unwrap();
        assert_eq!(memory::at_u32(&host.memory, 128 + base_size), 2);
        assert_eq!(host.memory[128 + desc1_size], 0x91);
        if width == PointerWidth::Bits64 {
            assert_eq!(
                &host.memory[128 + 272..128 + 280],
                &0x1_2345_6789u64.to_le_bytes()
            );
            assert_eq!(&host.memory[128 + 308..128 + 312], &[0; 4]);
        } else {
            assert_eq!(memory::at_u32(&host.memory, 128 + 272), u32::MAX);
        }
        let native_device10 = host.store(
            64,
            &[
                0x0f, 0x4c, 0x7e, 0x9b, 0x2c, 0x34, 0x06, 0x41, 0xa1, 0x9f, 0x4f, 0x27, 0x04, 0xf6,
                0x89, 0xf0,
            ],
        );
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, adapter, 9, &[native_device10, 0])),
            Ok(0)
        );
        let version = host.store(80, &[0x91; 8]);
        assert_eq!(
            ready(process.invoke(
                &mut host,
                &mut backend,
                adapter,
                9,
                &[native_device10, version]
            )),
            Ok(0)
        );
        assert_eq!(&host.memory[80..88], &[0; 8]);
        let native_device11 = host.store(64, &Interface::Device.iid());
        assert_eq!(
            ready(process.invoke(
                &mut host,
                &mut backend,
                adapter,
                9,
                &[native_device11, version]
            )),
            Err(dxgi::Error::UNSUPPORTED.into())
        );
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, adapter, 9, &[native_device11, 0])),
            Err(dxgi::Error::UNSUPPORTED.into())
        );
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, factory, 7, &[0, 0])),
            Err(dxgi::Error::INVALID_CALL.into())
        );
        registry.publish(Vec::new()).unwrap();
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, factory, 13, &[])),
            Ok(0)
        );
        process.create_dxgi_factory(&mut host, iid, out).unwrap();
        let current = memory::pointer(&host, out).unwrap();
        assert_ne!(factory, current);
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, current, 13, &[])),
            Ok(1)
        );
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, current, 12, &[0, out])),
            Err(dxgi::Error::NOT_FOUND.into())
        );
        assert_eq!(memory::pointer(&host, out).unwrap(), 0);
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, factory, 7, &[0, out])),
            Ok(0)
        );
        assert_eq!(memory::pointer(&host, out).unwrap(), adapter);
    }
}

#[test]
fn dxgi_fullscreen_retains_explicit_output_generation_and_resolves_live_windows() {
    use crate::dxgi::{AdapterDesc, AdapterRegistry, AdapterSnapshot, MonitorDesc};

    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let window = host.base + 640;
        let mut desc = MonitorDesc {
            adapter_luid: 17,
            handle: host.base + 680,
            device_name: [0; 32],
            desktop_rect: [0, 0, 64, 64],
            attached_to_desktop: true,
            rotation: 1,
        };
        let adapter_desc = AdapterDesc::new(desc.adapter_luid);
        let registry =
            AdapterRegistry::new(vec![AdapterSnapshot::new(adapter_desc, vec![desc])]).unwrap();
        let factory = registry.create_factory();
        let adapter = factory.enum_adapter(0).unwrap();
        let old_monitor = adapter.enum_output(0).unwrap();
        let mut backend = WindowBackend::default();
        let device = Device::new(adapter, &backend);
        let chain = ready(crate::direct3d11::creation::CreatedSwapChain::create(
            &factory,
            &mut backend,
            device,
            dxgi::SwapChainDesc {
                width: 16,
                height: 16,
                format: crate::graphics::PixelFormat::Abgr8888,
                buffer_count: 1,
                effect: dxgi::SwapEffect::Discard,
                output: dxgi::Output::Window {
                    handle: window,
                    extent: [16, 16],
                },
            },
            dxgi::SwapChainDetails::default(),
        ))
        .unwrap();
        let mut process = Process::new(factory);
        let out = host.base + 32;
        process
            .output(
                &mut host,
                out,
                Object::SwapChain(Rc::new(RefCell::new(swap_chain::Chain::Immediate(chain)))),
                Interface::DxgiSwapChain,
            )
            .unwrap();
        let chain = memory::pointer(&host, out).unwrap();
        process
            .output(
                &mut host,
                out,
                Object::Monitor(old_monitor),
                Interface::DxgiOutput,
            )
            .unwrap();
        let old = memory::pointer(&host, out).unwrap();

        registry
            .publish(vec![AdapterSnapshot::new(adapter_desc, vec![])])
            .unwrap();
        desc.desktop_rect[2] = 128;
        registry
            .publish(vec![AdapterSnapshot::new(adapter_desc, vec![desc])])
            .unwrap();
        host.dxgi_monitor = Some((window, desc));
        let exclusive = Rc::new(ExclusiveOutput::default());
        host.exclusive = Some(exclusive.clone());
        let unavailable = Err(dxgi::Error::NOT_CURRENTLY_AVAILABLE.into());
        let containing = SwapChainMethod::GetContainingOutput as u32;
        let set = SwapChainMethod::SetFullscreenState as u32;
        let get = SwapChainMethod::GetFullscreenState as u32;

        ready(process.invoke(&mut host, &mut backend, chain, containing, &[out])).unwrap();
        let live = memory::pointer(&host, out).unwrap();
        assert_ne!(live, old);
        ready(process.invoke(&mut host, &mut backend, chain, containing, &[out])).unwrap();
        assert_eq!(memory::pointer(&host, out).unwrap(), live);
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, chain, set, &[1, old])),
            unavailable
        );
        assert_eq!(exclusive.claim.get(), None);

        let monitor = registry
            .create_factory()
            .enum_adapter(0)
            .unwrap()
            .enum_output(0)
            .unwrap();
        process
            .output(
                &mut host,
                out,
                Object::Monitor(monitor.clone()),
                Interface::DxgiOutput,
            )
            .unwrap();
        let explicit = memory::pointer(&host, out).unwrap();
        assert_ne!(explicit, live);
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, chain, set, &[1, explicit])),
            Ok(0)
        );
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, chain, set, &[1, live])),
            Ok(0)
        );
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, chain, set, &[1, old])),
            unavailable
        );
        ready(process.invoke(&mut host, &mut backend, chain, get, &[0, out])).unwrap();
        assert_eq!(memory::pointer(&host, out).unwrap(), explicit);

        let mut other = Process::new(registry.create_factory());
        let mut other_host = Guest::new(width);
        let other_out = other_host.base + 32;
        other
            .output(
                &mut other_host,
                other_out,
                Object::Monitor(monitor),
                Interface::DxgiOutput,
            )
            .unwrap();
        let other_monitor = memory::pointer(&other_host, other_out).unwrap();
        let mut ramp = [0; dxgi::GAMMA_BYTES];
        ramp[..4].copy_from_slice(&1.0f32.to_le_bytes());
        ramp[12..16].copy_from_slice(&0.25f32.to_le_bytes());
        host.memory.resize(1024 + ramp.len(), 0);
        let gamma = host.store(1024, &ramp);
        ready(process.invoke(&mut host, &mut backend, explicit, 14, &[gamma])).unwrap();

        ramp[12..16].copy_from_slice(&0.75f32.to_le_bytes());
        other_host.memory.resize(1024 + ramp.len(), 0);
        let other_gamma = other_host.store(1024, &ramp);
        for slot in [14, 15] {
            assert_eq!(
                ready(other.invoke(
                    &mut other_host,
                    &mut backend,
                    other_monitor,
                    slot,
                    &[other_gamma]
                )),
                Err(Error::INVALID_CALL)
            );
        }
        ready(process.invoke(&mut host, &mut backend, explicit, 15, &[gamma])).unwrap();
        assert_eq!(&host.memory[1036..1040], &0.25f32.to_le_bytes());

        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, chain, set, &[0, 0])),
            Ok(0)
        );
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, explicit, 15, &[gamma])),
            Err(Error::INVALID_CALL)
        );
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, chain, set, &[1, 0])),
            Ok(0)
        );
        ready(process.invoke(&mut host, &mut backend, chain, get, &[0, out])).unwrap();
        assert_eq!(memory::pointer(&host, out).unwrap(), live);
        ready(process.invoke(&mut host, &mut backend, live, 15, &[gamma])).unwrap();
        assert_eq!(&host.memory[1036..1040], &0.0f32.to_le_bytes());
    }
}

#[test]
fn dxgi_output_wait_cancels_on_detach_and_mode_query_requires_its_session() {
    use crate::dxgi::{AdapterDesc, AdapterRegistry, AdapterSnapshot, MonitorDesc};
    use crate::graphics::BlitCompletion;
    use std::sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    };

    #[derive(Default)]
    struct WakeCount(AtomicU32);
    impl std::task::Wake for WakeCount {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let mut monitor_desc = MonitorDesc {
            adapter_luid: 9,
            handle: host.base + 480,
            device_name: [0; 32],
            desktop_rect: [0, 0, 64, 64],
            attached_to_desktop: true,
            rotation: 1,
        };
        host.dxgi_monitor = Some((host.base + 512, monitor_desc));
        let adapter_desc = AdapterDesc::new(monitor_desc.adapter_luid);
        let snapshot = AdapterSnapshot::new(adapter_desc, vec![monitor_desc]);
        let registry = AdapterRegistry::new(vec![snapshot]).unwrap();
        let factory = registry.create_factory();
        let adapter = factory.enum_adapter(0).unwrap();
        let monitor = adapter.enum_output(0).unwrap();
        let foreign =
            AdapterRegistry::new(vec![AdapterSnapshot::new(adapter_desc, Vec::new())]).unwrap();
        let foreign_adapter = foreign.create_factory().enum_adapter(0).unwrap();
        let mut process = Process::new(factory);
        let mut backend = WindowBackend::default();
        let out = host.base + 16;
        process
            .output(
                &mut host,
                out,
                Object::Monitor(monitor.clone()),
                Interface::DxgiOutput,
            )
            .unwrap();
        let output = memory::pointer(&host, out).unwrap();
        process
            .output(
                &mut host,
                out,
                Object::Device(Device::new(adapter, &backend)),
                Interface::DxgiDevice,
            )
            .unwrap();
        let device = memory::pointer(&host, out).unwrap();
        process
            .output(
                &mut host,
                out,
                Object::Device(Device::new(foreign_adapter, &backend)),
                Interface::DxgiDevice,
            )
            .unwrap();
        let foreign_device = memory::pointer(&host, out).unwrap();
        let mode = host.store(
            64,
            [64u32, 64, 60, 1, 24, 0, 0]
                .map(u32::to_le_bytes)
                .as_flattened(),
        );
        let matched = host.store(112, &[0x7b; 28]);
        assert_eq!(
            ready(process.invoke(
                &mut host,
                &mut backend,
                output,
                9,
                &[mode, matched, foreign_device]
            )),
            Err(Error::INVALID_CALL)
        );
        assert_eq!(&host.memory[112..140], &[0x7b; 28]);
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, output, 9, &[mode, matched, device])),
            Ok(0)
        );
        assert_eq!(memory::at_u32(&host.memory, 112), 64);

        let first_tick = BlitCompletion::default();
        first_tick.complete();
        host.vblank = Some(first_tick);
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, output, 10, &[])),
            Ok(0)
        );

        let tick = BlitCompletion::default();
        host.vblank = Some(tick.clone());
        let calls = Arc::new(WakeCount::default());
        let waker = Waker::from(calls.clone());
        let mut cx = Context::from_waker(&waker);
        let unavailable = Err(dxgi::Error::NOT_CURRENTLY_AVAILABLE.into());
        ready(process.invoke(&mut host, &mut backend, output, 11, &[device, 0])).unwrap();
        let process_id = process.process_id;
        {
            let mut wait = std::pin::pin!(process.invoke(&mut host, &mut backend, output, 10, &[]));
            assert_eq!(wait.as_mut().poll(&mut cx), Poll::Pending);
            monitor.release_ownership(process_id);
            monitor_desc.desktop_rect[2] = 128;
            registry
                .publish(vec![AdapterSnapshot::new(adapter_desc, vec![monitor_desc])])
                .unwrap();
            assert_eq!(calls.0.load(Ordering::Relaxed), 0);
            assert_eq!(wait.as_mut().poll(&mut cx), Poll::Pending);
            registry
                .publish(vec![AdapterSnapshot::new(adapter_desc, vec![])])
                .unwrap();
            assert_eq!(calls.0.load(Ordering::Relaxed), 1);
            assert_eq!(wait.as_mut().poll(&mut cx), Poll::Ready(unavailable));
        }
        tick.complete();
        assert_eq!(calls.0.load(Ordering::Relaxed), 1);
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, output, 10, &[])),
            unavailable
        );
    }
}

#[test]
fn dxgi_capture_applies_the_rotation_selected_for_scanout() {
    use crate::{
        direct3d11::{CpuAccess, Texture2DDesc, TextureBind, TextureUsage},
        graphics::PixelFormat,
    };

    for (flags, expected_rotation) in [(0, 2), (1, 0)] {
        let mut host = Guest::new(PointerWidth::Bits64);
        let window = host.base + 640;
        let factory = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(8)]).unwrap();
        let output = dxgi::MonitorDesc {
            adapter_luid: 8,
            handle: host.base + 680,
            device_name: [0; 32],
            desktop_rect: [0, 0, 16, 16],
            attached_to_desktop: true,
            rotation: 2,
        };
        host.dxgi_monitor = Some((window, output));
        host.exclusive = Some(Rc::new(ExclusiveOutput::default()));
        let mut backend = WindowBackend::default();
        let device = Device::new(factory.enum_adapter(0).unwrap(), &backend);
        let target = device
            .create_texture_2d(
                Texture2DDesc {
                    width: 16,
                    height: 16,
                    format: PixelFormat::Abgr8888,
                    mip_levels: 1,
                    usage: TextureUsage::Staging(CpuAccess::Write),
                    bind: TextureBind(0),
                },
                None,
            )
            .unwrap();
        let chain = ready(crate::direct3d11::creation::CreatedSwapChain::create(
            &factory,
            &mut backend,
            device,
            dxgi::SwapChainDesc {
                width: 16,
                height: 16,
                format: PixelFormat::Abgr8888,
                buffer_count: 1,
                effect: dxgi::SwapEffect::Discard,
                output: dxgi::Output::Window {
                    handle: window,
                    extent: [16, 16],
                },
            },
            dxgi::SwapChainDetails {
                flags,
                ..Default::default()
            },
        ))
        .unwrap();
        let mut process = Process::new(factory);
        let out = host.base + 32;
        process
            .output(
                &mut host,
                out,
                Object::Texture2D(target),
                Interface::DxgiSurface,
            )
            .unwrap();
        let target = memory::pointer(&host, out).unwrap();
        process
            .output(
                &mut host,
                out,
                Object::SwapChain(Rc::new(RefCell::new(swap_chain::Chain::Immediate(chain)))),
                Interface::DxgiSwapChain,
            )
            .unwrap();
        let chain = memory::pointer(&host, out).unwrap();
        ready(process.invoke(
            &mut host,
            &mut backend,
            chain,
            SwapChainMethod::SetFullscreenState as u32,
            &[1, 0],
        ))
        .unwrap();
        ready(process.invoke(
            &mut host,
            &mut backend,
            chain,
            SwapChainMethod::GetFullscreenState as u32,
            &[0, out],
        ))
        .unwrap();
        let monitor = memory::pointer(&host, out).unwrap();
        ready(process.invoke(
            &mut host,
            &mut backend,
            chain,
            SwapChainMethod::Present as u32,
            &[0, 0],
        ))
        .unwrap();
        assert_eq!(backend.presented_rotation, Some(expected_rotation));
        ready(process.invoke(&mut host, &mut backend, monitor, 17, &[target])).unwrap();
        assert_eq!(backend.captured_rotation, Some(expected_rotation));

        backend.captured_rotation = None;
        let iid = host.store(48, &Interface::DxgiSurface.iid());
        ready(process.invoke(
            &mut host,
            &mut backend,
            chain,
            SwapChainMethod::GetBuffer as u32,
            &[0, iid, out],
        ))
        .unwrap();
        let scanout = memory::pointer(&host, out).unwrap();
        ready(process.invoke(&mut host, &mut backend, monitor, 16, &[scanout])).unwrap();
        ready(process.invoke(&mut host, &mut backend, monitor, 17, &[target])).unwrap();
        assert_eq!(backend.captured_rotation, Some(expected_rotation));
    }
}

#[test]
fn present1_decodes_native_width_guest_parameters_before_mutating_the_chain() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let mut renderer = Backend;
        let factory = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(1)]).unwrap();
        let device = Device::new(factory.enum_adapter(0).unwrap(), &renderer);
        let mut swap = ready(CreatedSwapChain::create(
            &factory,
            &mut renderer,
            device,
            dxgi::SwapChainDesc {
                width: 4,
                height: 2,
                format: crate::graphics::PixelFormat::Abgr8888,
                buffer_count: 3,
                effect: dxgi::SwapEffect::FlipSequential,
                output: dxgi::Output::Headless,
            },
            dxgi::SwapChainDetails::default(),
        ))
        .unwrap();
        swap.dxgi_mut()
            .set_restriction(Some(factory.enum_adapter(0).unwrap().monitor(87)));
        let shared = Rc::new(RefCell::new(swap_chain::Chain::Immediate(swap)));
        let mut process = Process::new(factory);
        let out = host.base + 16;
        process
            .output(
                &mut host,
                out,
                Object::SwapChain(shared.clone()),
                Interface::DxgiSwapChain1,
            )
            .unwrap();
        drop(shared);
        let swap = memory::pointer(&host, out).unwrap();
        let word_bytes = |values: [u32; 4]| values.map(u32::to_le_bytes);
        let dirty = host.store(96, word_bytes([2, 0, 3, 1]).as_flattened());
        let scroll = host.store(128, word_bytes([1, 0, 4, 2]).as_flattened());
        let offset = host.store(160, &[1, 0, 0, 0, 0, 0, 0, 0]);
        let pointer = memory::pointer_bytes(&host);
        let mut params = [0xa5; 32];
        params[..4].copy_from_slice(&1u32.to_le_bytes());
        for (field, pointer_value) in [dirty, scroll, offset].into_iter().enumerate() {
            let start = (field + 1) * pointer;
            params[start..start + pointer].copy_from_slice(&pointer_value.to_le_bytes()[..pointer]);
        }
        let parameters = host.store(32, &params[..4 * pointer]);
        let invoke = |process: &mut Process, host: &mut Guest, renderer: &mut Backend| {
            ready(process.invoke(
                host,
                renderer,
                swap,
                22,
                &[0, u64::from(dxgi::PRESENT_TEST), parameters],
            ))
        };
        assert_eq!(invoke(&mut process, &mut host, &mut renderer), Ok(0));
        // Use ABI literals to distinguish RESTRICT_TO_OUTPUT from STEREO_TEMPORARY_MONO.
        assert_eq!(
            ready(process.invoke(&mut host, &mut renderer, swap, 22, &[0, 0x11, parameters])),
            Ok(0)
        );
        assert_eq!(
            ready(process.invoke(&mut host, &mut renderer, swap, 22, &[0, 0x41, parameters])),
            Err(Error::INVALID_CALL)
        );
        host.store(32 + 3 * pointer, &[0; 8][..pointer]);
        assert_eq!(
            invoke(&mut process, &mut host, &mut renderer),
            Err(Error::INVALID_CALL)
        );
        let count = host.base + 192;
        assert_eq!(
            ready(process.invoke(&mut host, &mut renderer, swap, 17, &[count])),
            Ok(0)
        );
        assert_eq!(memory::read::<4>(&host, count).unwrap(), [0; 4]);
    }
}
