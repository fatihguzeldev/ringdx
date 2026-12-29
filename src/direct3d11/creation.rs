use super::{
    Device, Error, FeatureLevel, ImmediateContext, Result,
    features::{counted_query_support, qualify_with_formats},
    queries::FormatSupport,
    threading::ThreadState,
};
use crate::{dxgi, graphics::Renderer};
use std::{cell::Cell, rc::Rc};

pub const SDK_VERSION: u32 = 7;

pub const DRIVER_UNKNOWN: u32 = 0;
pub const DRIVER_HARDWARE: u32 = 1;
pub const DRIVER_REFERENCE: u32 = 2;
pub const DRIVER_NULL: u32 = 3;
pub const DRIVER_SOFTWARE: u32 = 4;
pub const DRIVER_WARP: u32 = 5;

pub const CREATE_DEVICE_SINGLETHREADED: u32 = 0x1;
pub const CREATE_DEVICE_DEBUG: u32 = 0x2;
pub const CREATE_DEVICE_SWITCH_TO_REF: u32 = 0x4;
pub const CREATE_DEVICE_PREVENT_INTERNAL_THREADING_OPTIMIZATIONS: u32 = 0x8;
pub const CREATE_DEVICE_BGRA_SUPPORT: u32 = 0x20;
pub const CREATE_DEVICE_DEBUGGABLE: u32 = 0x40;
pub const CREATE_DEVICE_PREVENT_ALTERING_LAYER_SETTINGS_FROM_REGISTRY: u32 = 0x80;
pub const CREATE_DEVICE_DISABLE_GPU_TIMEOUT: u32 = 0x100;
pub const CREATE_DEVICE_VIDEO_SUPPORT: u32 = 0x800;

const DEBUG_FLAGS: u32 = CREATE_DEVICE_DEBUG | CREATE_DEVICE_DEBUGGABLE;
const UNAVAILABLE_FLAGS: u32 = CREATE_DEVICE_SWITCH_TO_REF | CREATE_DEVICE_DISABLE_GPU_TIMEOUT;
const KNOWN_FLAGS: u32 = DEBUG_FLAGS
    | CREATE_DEVICE_VIDEO_SUPPORT
    | UNAVAILABLE_FLAGS
    | CREATE_DEVICE_SINGLETHREADED
    | CREATE_DEVICE_PREVENT_INTERNAL_THREADING_OPTIMIZATIONS
    | CREATE_DEVICE_BGRA_SUPPORT
    | CREATE_DEVICE_PREVENT_ALTERING_LAYER_SETTINGS_FROM_REGISTRY;

#[derive(Clone, Copy)]
pub struct DeviceRequest<'a> {
    pub adapter: Option<&'a dxgi::Adapter>,
    pub driver_type: u32,
    pub software: u64,
    pub flags: u32,
    pub feature_levels: Option<&'a [u32]>,
    pub sdk_version: u32,
}

impl Default for DeviceRequest<'_> {
    fn default() -> Self {
        Self {
            adapter: None,
            driver_type: DRIVER_HARDWARE,
            software: 0,
            flags: 0,
            feature_levels: None,
            sdk_version: SDK_VERSION,
        }
    }
}

#[derive(Clone, Copy, Default)]
pub struct DeviceOutputs {
    pub device: bool,
    pub immediate_context: bool,
}

pub struct CreatedDevice {
    pub feature_level: FeatureLevel,
    pub device: Option<Device>,
    pub immediate_context: Option<ImmediateContext>,
}

pub struct CreatedSwapChain {
    device: Device,
    chain: dxgi::SwapChain,
}

impl CreatedSwapChain {
    pub(super) async fn create(
        factory: &dxgi::Factory,
        renderer: &mut impl Renderer,
        device: Device,
        desc: dxgi::SwapChainDesc,
        details: dxgi::SwapChainDetails,
    ) -> Result<Self> {
        let chain = factory
            .create_swap_chain_with_details(device.dxgi_device(), renderer, desc, details)
            .await?;
        Ok(Self { device, chain })
    }

    pub(super) async fn present(
        &mut self,
        renderer: &mut impl Renderer,
        interval: u32,
        flags: u32,
    ) -> Result<dxgi::PresentStatus> {
        let status = self.chain.present(renderer, interval, flags).await?;
        self.release_flip_bindings(status, flags);
        Ok(status)
    }

    pub(super) async fn present1(
        &mut self,
        renderer: &mut impl Renderer,
        interval: u32,
        flags: u32,
        parameters: dxgi::PresentParameters<'_>,
    ) -> Result<dxgi::PresentStatus> {
        let status = self
            .chain
            .present1(renderer, interval, flags, parameters)
            .await?;
        self.release_flip_bindings(status, flags);
        Ok(status)
    }

    fn release_flip_bindings(&self, status: dxgi::PresentStatus, flags: u32) {
        if status == dxgi::PresentStatus::Presented
            && flags & dxgi::PRESENT_DO_NOT_SEQUENCE == 0
            && self.chain.desc().effect.is_flip()
            && let Ok(back_buffer) = self.chain.get_buffer(0)
        {
            self.device
                .context_state()
                .unbind_shared_image(back_buffer.image());
        }
    }

    pub fn device(&self) -> &Device {
        &self.device
    }

    pub fn dxgi(&self) -> &dxgi::SwapChain {
        &self.chain
    }

    pub fn dxgi_mut(&mut self) -> &mut dxgi::SwapChain {
        &mut self.chain
    }
}

pub(super) struct D3d10Profile {
    pub(super) revision1: bool,
    pub(super) stream_output_offsets: Cell<[u32; 4]>,
}

#[derive(Default)]
pub(super) struct Profile {
    pub(super) on12: Option<super::on12::Bridge>,
    pub(super) thread_state: Rc<ThreadState>,
    pub(super) removal: super::removal::RemovalEvents,
    pub(super) level: Option<FeatureLevel>,
    pub(super) resource_level: std::cell::Cell<Option<FeatureLevel>>,
    flags: u32,
    exception_mode: std::cell::Cell<u32>,
    pub(super) formats: super::queries::FormatSupport,
    pub(super) output_logic: bool,
    pub(super) forced_sampling: bool,
    pub(super) raster_capabilities: crate::graphics::modern::RasterCapabilities,
    pub(super) versioned_transfers: bool,
    pub(super) default_resource_mapping: bool,
    pub(super) extended_resource_sharing: bool,
    pub(super) tiled_resources_tier: u32,
    pub(super) min_max_filtering: bool,
    pub(super) video: crate::graphics::VideoSupport,
    pub(super) queue_completion: bool,
    pub(super) timestamp_frequency: Option<u64>,
    pub(super) occlusion_predicates: bool,
    pub(super) counted_occlusion: bool,
    pub(super) pipeline_statistics: bool,
    pub(super) d3d10: Option<D3d10Profile>,
}

impl Profile {
    pub(super) fn for_renderer(
        renderer: &impl Renderer,
        formats: FormatSupport,
        level: Option<FeatureLevel>,
    ) -> Self {
        let (counted_occlusion, pipeline_statistics) = counted_query_support(renderer, level);
        Self {
            level,
            resource_level: std::cell::Cell::new(level),
            formats,
            output_logic: renderer.supports_output_logic(),
            forced_sampling: renderer.supports_forced_sampling(),
            raster_capabilities: renderer.d3d11_3_raster_capabilities(),
            versioned_transfers: renderer.supports_versioned_transfers(),
            default_resource_mapping: renderer.supports_default_resource_mapping(),
            extended_resource_sharing: formats.extended_resource_sharing(),
            tiled_resources_tier: renderer.tiled_resources_tier(),
            min_max_filtering: renderer.supports_min_max_filtering(),
            video: renderer.video_support(),
            queue_completion: renderer.supports_queue_completion(),
            timestamp_frequency: renderer.timestamp_frequency().filter(|hz| *hz != 0),
            occlusion_predicates: renderer.supports_occlusion_predicates(),
            counted_occlusion,
            pipeline_statistics,
            ..Self::default()
        }
    }
}

impl Device {
    pub fn feature_level(&self) -> Option<FeatureLevel> {
        self.2.resource_level.get()
    }

    pub fn creation_flags(&self) -> u32 {
        self.2.flags
    }

    pub fn set_exception_mode(&self, flags: u32) -> Result<()> {
        const RAISE_DRIVER_INTERNAL_ERROR: u32 = 0x1;
        if flags & !RAISE_DRIVER_INTERNAL_ERROR != 0 {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.2.exception_mode.set(flags);
        Ok(())
    }

    pub fn exception_mode(&self) -> u32 {
        self.2.exception_mode.get()
    }
}

pub fn create_device(
    factory: &dxgi::Factory,
    renderer: &impl Renderer,
    request: DeviceRequest<'_>,
    outputs: DeviceOutputs,
) -> Result<CreatedDevice> {
    let prepared = prepare(factory, renderer, request, |levels, formats| {
        qualify_with_formats(renderer, levels, formats)
    })?;
    Ok(prepared.finish(renderer, outputs))
}

pub fn create_device_on12(
    factory: &dxgi::Factory,
    renderer: &impl Renderer,
    device: &crate::direct3d::d3d12::Device,
    flags: u32,
    levels: Option<&[u32]>,
    queues: &[crate::direct3d::d3d12::CommandQueue],
    node_mask: u32,
) -> Result<Device> {
    let bridge = super::on12::Bridge::new(device, renderer, queues, node_mask)?;
    let request = DeviceRequest {
        driver_type: DRIVER_UNKNOWN,
        adapter: Some(device.dxgi_device().adapter()),
        flags,
        feature_levels: levels,
        ..Default::default()
    };
    let mut prepared = prepare(factory, renderer, request, |requested, formats| {
        let level = super::on12::select_level(device.feature_level(), requested)?;
        qualify_with_formats(renderer, Some(&[level]), formats)
    })?;
    prepared.process = device.process();
    let mut wrapper = prepared.make_device(renderer);
    Rc::get_mut(&mut wrapper.2).unwrap().on12 = Some(bridge);
    Ok(wrapper)
}

pub async fn create_device_and_swap_chain(
    factory: &dxgi::Factory,
    renderer: &mut impl Renderer,
    request: DeviceRequest<'_>,
    outputs: DeviceOutputs,
    swap_chain: Option<dxgi::SwapChainDesc>,
) -> Result<(CreatedDevice, Option<CreatedSwapChain>)> {
    create_device_and_swap_chain_with_details(
        factory,
        renderer,
        request,
        outputs,
        swap_chain.map(|desc| (desc, dxgi::SwapChainDetails::default())),
        0,
    )
    .await
}

pub(super) async fn create_device_and_swap_chain_with_details(
    factory: &dxgi::Factory,
    renderer: &mut impl Renderer,
    request: DeviceRequest<'_>,
    outputs: DeviceOutputs,
    swap_chain: Option<(dxgi::SwapChainDesc, dxgi::SwapChainDetails)>,
    process: u64,
) -> Result<(CreatedDevice, Option<CreatedSwapChain>)> {
    let mut prepared = prepare(factory, renderer, request, |levels, formats| {
        qualify_with_formats(renderer, levels, formats)
    })?;
    prepared.process = process;
    prepared
        .finish_with_swap_chain(renderer, outputs, swap_chain)
        .await
}

pub(super) async fn create_d3d10_device(
    factory: &dxgi::Factory,
    renderer: &mut impl Renderer,
    request: DeviceRequest<'_>,
    outputs: DeviceOutputs,
    swap_chain: Option<(dxgi::SwapChainDesc, dxgi::SwapChainDetails)>,
    revision1: bool,
    process: u64,
) -> Result<(CreatedDevice, Option<CreatedSwapChain>)> {
    let flags = request.flags;
    let request = DeviceRequest {
        flags: flags & (0x1 | 0x8 | 0x20 | 0x80),
        ..request
    };
    let mut prepared = prepare(factory, renderer, request, |levels, formats| {
        qualify_with_formats(renderer, levels, formats)
    })?;
    prepared.process = process;
    prepared.flags = flags;
    prepared.d3d10 = Some(D3d10Profile {
        revision1,
        stream_output_offsets: Cell::default(),
    });
    prepared
        .finish_with_swap_chain(renderer, outputs, swap_chain)
        .await
}

struct Prepared {
    process: u64,
    adapter: dxgi::Adapter,
    level: FeatureLevel,
    flags: u32,
    formats: FormatSupport,
    d3d10: Option<D3d10Profile>,
}

fn prepare(
    factory: &dxgi::Factory,
    renderer: &impl Renderer,
    request: DeviceRequest<'_>,
    qualify: impl FnOnce(Option<&[u32]>, &FormatSupport) -> Result<FeatureLevel>,
) -> Result<Prepared> {
    if request.sdk_version != SDK_VERSION
        || request.flags & !KNOWN_FLAGS != 0
        || request.driver_type > DRIVER_WARP
        || (request.adapter.is_some() != (request.driver_type == DRIVER_UNKNOWN))
        || ((request.software != 0) != (request.driver_type == DRIVER_SOFTWARE))
    {
        return Err(Error::INVALID_ARGUMENT);
    }
    if request.flags & DEBUG_FLAGS != 0 {
        return Err(Error::SDK_COMPONENT_MISSING);
    }
    if request.flags & UNAVAILABLE_FLAGS != 0
        || request.flags & CREATE_DEVICE_VIDEO_SUPPORT != 0 && !renderer.video_support().rgb
        || !matches!(request.driver_type, DRIVER_HARDWARE | DRIVER_UNKNOWN)
    {
        return Err(Error::UNSUPPORTED);
    }
    if renderer.device_loss().is_some_and(|loss| loss.is_lost()) {
        return Err(Error::DEVICE_REMOVED);
    }
    let formats = FormatSupport::for_renderer(renderer);
    let level = qualify(request.feature_levels, &formats)?;
    let adapter = match request.adapter {
        Some(adapter) => adapter.clone(),
        None => factory.enum_adapter(0).map_err(|_| Error::UNSUPPORTED)?,
    };
    adapter.check_live()?;
    Ok(Prepared {
        process: 0,
        adapter,
        level,
        flags: request.flags,
        formats,
        d3d10: None,
    })
}

impl Prepared {
    fn make_device(&mut self, renderer: &impl Renderer) -> Device {
        let profile = Profile {
            flags: self.flags,
            d3d10: self.d3d10.take(),
            ..Profile::for_renderer(renderer, self.formats, Some(self.level))
        };
        if profile.d3d10.is_some() && self.flags & CREATE_DEVICE_SINGLETHREADED == 0 {
            profile.thread_state.set_protected(true);
        }
        let device = Device::with_profile(self.adapter.clone(), renderer, profile);
        device.dxgi_device().set_process(self.process);
        device
    }

    fn output(&self, device: Option<Device>, outputs: DeviceOutputs) -> CreatedDevice {
        let immediate_context = device
            .as_ref()
            .filter(|_| outputs.immediate_context)
            .map(Device::immediate_context);
        CreatedDevice {
            feature_level: self.level,
            device: device.filter(|_| outputs.device),
            immediate_context,
        }
    }

    fn finish(mut self, renderer: &impl Renderer, outputs: DeviceOutputs) -> CreatedDevice {
        let device =
            (outputs.device || outputs.immediate_context).then(|| self.make_device(renderer));
        self.output(device, outputs)
    }

    async fn finish_with_swap_chain(
        mut self,
        renderer: &mut impl Renderer,
        outputs: DeviceOutputs,
        swap_chain: Option<(dxgi::SwapChainDesc, dxgi::SwapChainDetails)>,
    ) -> Result<(CreatedDevice, Option<CreatedSwapChain>)> {
        let Some((desc, details)) = swap_chain else {
            return Ok((self.finish(renderer, outputs), None));
        };

        let device = self.make_device(renderer);
        let chain = CreatedSwapChain::create(
            self.adapter.parent(),
            renderer,
            device.clone(),
            desc,
            details,
        )
        .await?;
        let created = self.output(Some(device), outputs);
        Ok((created, Some(chain)))
    }
}

#[cfg(test)]
mod tests;
