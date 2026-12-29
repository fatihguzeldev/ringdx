use super::{Device, Error, Factory, FullscreenState, Monitor, Result};
use crate::graphics::{Image, PixelFormat, Renderer, modern::SamplePattern};
use std::{cell::Cell, rc::Rc};

pub(super) mod present;
use present::PresentState;
mod frame;
pub use frame::OffscreenFrame;
mod color;
mod queues;
use crate::direct3d::d3d12::CommandQueue;
mod v13;
use v13::Version13;

pub(crate) const NONPREROTATED: u32 = 1;
pub(crate) const ALLOW_MODE_SWITCH: u32 = 2;
pub(crate) const GDI_COMPATIBLE: u32 = 4;
pub(crate) const BASE_SWAP_CHAIN_FLAGS: u32 = NONPREROTATED | ALLOW_MODE_SWITCH | GDI_COMPATIBLE;
pub(crate) const FRAME_LATENCY_WAITABLE_OBJECT: u32 = 0x40;
const RESTRICTED_CONTENT: u32 = 0x08;
const RESTRICT_SHARED_RESOURCE_DRIVER: u32 = 0x10;
const DISPLAY_ONLY: u32 = 0x20;
const FOREGROUND_LAYER: u32 = 0x80;
const FULLSCREEN_VIDEO: u32 = 0x100;
const YUV_VIDEO: u32 = 0x200;
const HW_PROTECTED: u32 = 0x400;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SwapChainTarget {
    #[default]
    Hwnd,
    CoreWindow(u64),
    Composition,
}

/// Host ownership of a CoreWindow resolved to its virtual window.
pub trait CoreWindowLease {
    fn window(&self) -> u64;
}

fn applied_display_rotation(flags: u32, output_rotation: u32) -> u32 {
    if flags & NONPREROTATED == 0 {
        output_rotation
    } else {
        0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwapEffect {
    Discard,
    Sequential,
    FlipSequential,
    FlipDiscard,
}

impl SwapEffect {
    pub(crate) fn is_flip(self) -> bool {
        matches!(self, Self::FlipSequential | Self::FlipDiscard)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Output {
    Headless,
    Window { handle: u64, extent: [u32; 2] },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SwapChainDesc {
    pub width: u32,
    pub height: u32,
    pub format: PixelFormat,
    pub buffer_count: u32,
    pub effect: SwapEffect,
    pub output: Output,
}

#[derive(Clone, Copy)]
pub(crate) struct SwapChainDetails {
    pub refresh: [u32; 2],
    pub scanline_ordering: u32,
    pub scaling: u32,
    pub samples: u32,
    pub sample_pattern: SamplePattern,
    pub usage: u32,
    pub flags: u32,
    pub target: SwapChainTarget,
    pub alpha_mode: u32,
    pub scaling_mode: u32,
    pub versioned: bool,
}

impl Default for SwapChainDetails {
    fn default() -> Self {
        Self {
            refresh: [0; 2],
            scanline_ordering: 0,
            scaling: 0,
            samples: 1,
            sample_pattern: SamplePattern::Default,
            usage: 0x20,
            flags: 0,
            target: SwapChainTarget::Hwnd,
            alpha_mode: 0,
            scaling_mode: 0,
            versioned: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResizeBuffers {
    pub width: u32,
    pub height: u32,
    pub format: Option<PixelFormat>,
    pub buffer_count: u32,
}

#[derive(Clone)]
pub struct BackBuffer {
    // Only guest-visible views clone this lease. The renderer retains Image alone.
    lease: Rc<BufferGeneration>,
    device: Device,
    index: usize,
    usage: u32,
    flags: u32,
    sample_pattern: SamplePattern,
}

impl BackBuffer {
    pub fn device(&self) -> &Device {
        &self.device
    }

    pub(crate) fn image(&self) -> &Image {
        self.lease.image(self.index)
    }

    pub(crate) fn physical_images(&self) -> &[Image] {
        &self.lease.physical
    }

    pub(crate) fn physical_index(&self) -> usize {
        self.lease.physical_index(self.index)
    }

    pub fn extent(&self) -> [u32; 2] {
        [self.image().width(), self.image().height()]
    }

    pub(crate) fn direct_queue(&self) -> Option<&CommandQueue> {
        Some(&self.lease.indexed.as_ref()?[self.index].queue)
    }

    pub(crate) fn d3d12_state(&self) -> Option<&crate::direct3d::d3d12::BackBufferState> {
        Some(&self.lease.indexed.as_ref()?[self.index].state)
    }

    pub fn storage_id(&self) -> u64 {
        self.image().id()
    }

    pub fn is_writable(&self) -> bool {
        self.index == 0 || self.lease.indexed.is_some()
    }

    pub(crate) fn shader_input(&self) -> bool {
        self.usage & 0x10 != 0
    }

    pub(crate) fn render_target(&self) -> bool {
        self.usage & 0x20 != 0
    }

    pub(crate) fn is_gdi_compatible(&self) -> bool {
        self.index == 0 && self.flags & GDI_COMPATIBLE != 0
    }

    pub(crate) fn scanout_rotation(&self, output_rotation: u32) -> u32 {
        applied_display_rotation(self.flags, output_rotation)
    }

    pub(crate) fn sample_pattern(&self) -> SamplePattern {
        self.sample_pattern
    }

    pub fn same_object(&self, other: &Self) -> bool {
        self.index == other.index && Rc::ptr_eq(&self.lease, &other.lease)
    }

    pub(crate) fn native_owner(&self) -> (usize, std::rc::Weak<dyn std::any::Any>) {
        let owner = Rc::downgrade(&self.lease);
        (self.index, owner)
    }
}

struct BufferGeneration {
    physical: Vec<Image>,
    indexed: Option<Vec<queues::Slot>>,
    first: Cell<usize>,
    window_lease: Option<Rc<()>>,
}

impl BufferGeneration {
    fn image(&self, index: usize) -> &Image {
        &self.physical[self.physical_index(index)]
    }

    fn physical_index(&self, index: usize) -> usize {
        if self.indexed.is_some() {
            return index;
        }
        let index = self.first.get() + index;
        let len = self.physical.len();
        if index < len { index } else { index - len }
    }

    fn rotate(&self) {
        let next = self.first.get() + 1;
        self.first
            .set(if next == self.physical.len() { 0 } else { next });
    }
}

pub struct SwapChain {
    device: Device,
    factory: Factory,
    desc: SwapChainDesc,
    details: SwapChainDetails,
    output: Output,
    generation: u64,
    buffers: Rc<BufferGeneration>,
    creation_queue: Option<CommandQueue>,
    presentation: PresentState,
    version13: Version13,
    restriction: Option<Rc<Monitor>>,
    background: [f32; 4],
    rotation: u32,
    fullscreen_resize_required: bool,
    surface_lease: Option<Rc<dyn std::any::Any>>,
    pub(crate) fullscreen: Option<FullscreenState>,
}

impl Factory {
    pub async fn create_swap_chain(
        &self,
        device: &Device,
        renderer: &mut impl Renderer,
        desc: SwapChainDesc,
    ) -> Result<SwapChain> {
        self.create_swap_chain_with_details(device, renderer, desc, SwapChainDetails::default())
            .await
    }

    pub(crate) async fn create_swap_chain_with_details(
        &self,
        device: &Device,
        renderer: &mut impl Renderer,
        desc: SwapChainDesc,
        details: SwapChainDetails,
    ) -> Result<SwapChain> {
        self.create_chain(device, renderer, desc, details, None)
            .await
    }

    async fn create_chain(
        &self,
        device: &Device,
        renderer: &mut impl Renderer,
        desc: SwapChainDesc,
        details: SwapChainDetails,
        queue: Option<&CommandQueue>,
    ) -> Result<SwapChain> {
        if !self.same_object(device.adapter().parent())
            && (!details.versioned && !desc.effect.is_flip()
                || self
                    .adapter_with_luid(device.adapter().desc().luid)
                    .ok()
                    .is_none_or(|adapter| !adapter.same_identity(device.adapter())))
        {
            return Err(Error::INVALID_CALL);
        }
        device.check_renderer(renderer)?;
        let desc = checked_desc(renderer, desc, details)?;
        if let Output::Window { handle, .. } = desc.output {
            renderer
                .with_present_window(handle, 0, |renderer| {
                    if desc.effect.is_flip() {
                        renderer.validate_flip_target(details.alpha_mode)
                    } else {
                        Ok(())
                    }
                })
                .map_err(|error| device.render_error(error))?;
        }
        let window_lease = if desc.effect.is_flip()
            && let Output::Window { handle, .. } = desc.output
        {
            Some(self.reserve_flip_window(handle, device)?)
        } else {
            None
        };
        let indexed = queue
            .map(|q| queues::Slot::prepare(q, desc.buffer_count, None, None))
            .transpose()?;
        let buffers = prepare(
            device,
            renderer,
            desc,
            details.samples,
            window_lease,
            indexed,
        )
        .await?;
        let version13 = Version13::new(device, desc, details.flags);
        Ok(SwapChain {
            device: device.clone(),
            factory: self.clone(),
            desc,
            details,
            output: desc.output,
            generation: 1,
            buffers,
            creation_queue: queue.cloned(),
            presentation: PresentState::default(),
            version13,
            fullscreen: None,
            restriction: None,
            background: [0.0; 4],
            rotation: 1,
            fullscreen_resize_required: false,
            surface_lease: None,
        })
    }
}

impl SwapChain {
    pub(crate) const MAX_BUFFERS: u32 = 16;

    pub fn device(&self) -> &Device {
        &self.device
    }

    pub fn factory(&self) -> &Factory {
        &self.factory
    }

    pub fn desc(&self) -> SwapChainDesc {
        self.desc
    }

    pub(crate) fn details(&self) -> SwapChainDetails {
        self.details
    }

    pub fn target(&self) -> SwapChainTarget {
        self.details.target
    }

    pub fn output(&self) -> Output {
        self.output
    }

    pub(crate) fn set_restriction(&mut self, restriction: Option<Rc<Monitor>>) {
        self.restriction = restriction;
    }

    pub(crate) fn restriction(&self) -> Option<&Rc<Monitor>> {
        self.restriction.as_ref()
    }

    pub(crate) fn retain_core_window(&mut self, lease: Box<dyn CoreWindowLease>) {
        self.surface_lease = Some(Rc::new(lease));
    }

    pub fn associate_composition_output(
        &mut self,
        renderer: &mut impl Renderer,
        output: Output,
    ) -> Result<()> {
        if self.target() != SwapChainTarget::Composition {
            return Err(Error::INVALID_CALL);
        }
        self.device.check_renderer(renderer)?;
        if let Output::Window { handle, .. } = output {
            if handle == 0 {
                return Err(Error::INVALID_CALL);
            }
            renderer
                .with_present_window(handle, 0, |renderer| {
                    renderer.validate_flip_target(self.details.alpha_mode)
                })
                .map_err(|error| self.device.render_error(error))?;
        }
        self.output = output;
        self.desc.output = output;
        Ok(())
    }

    pub(crate) fn background(&self) -> [f32; 4] {
        self.background
    }

    pub(crate) fn set_background(&mut self, color: [f32; 4]) -> Result<()> {
        if !color.iter().all(|value| value.is_finite()) {
            return Err(Error::INVALID_CALL);
        }
        self.background = color;
        Ok(())
    }

    pub(crate) fn rotation(&self) -> u32 {
        self.rotation
    }

    pub(crate) fn set_rotation(&mut self, rotation: u32) -> Result<()> {
        if !(1..=4).contains(&rotation) || !self.desc.effect.is_flip() {
            return Err(Error::INVALID_CALL);
        }
        self.rotation = rotation;
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn set_creation_details(&mut self, details: SwapChainDetails) {
        self.details = details;
    }

    pub(crate) fn fullscreen_mode_changed(&mut self) {
        if self.desc.effect.is_flip() {
            self.fullscreen_resize_required = true;
            self.version13.invalidate_statistics();
        }
    }

    pub(crate) fn active_fullscreen(&self) -> Option<&FullscreenState> {
        self.fullscreen
            .as_ref()
            .filter(|state| state.lease.is_active() && state.claim.is_live())
    }

    pub fn current_back_buffer_index(&self) -> u32 {
        self.buffers.first.get() as u32
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn get_buffer(&self, index: u32) -> Result<BackBuffer> {
        self.device.check_live()?;
        let index = index as usize;
        if index >= self.buffers.physical.len() {
            return Err(Error::INVALID_CALL);
        }
        Ok(BackBuffer {
            lease: self.buffers.clone(),
            device: self.device.clone(),
            index,
            usage: self.details.usage,
            flags: self.details.flags,
            sample_pattern: self.details.sample_pattern,
        })
    }

    pub fn set_window_extent(&mut self, extent: [u32; 2]) -> Result<()> {
        let Output::Window { handle, .. } = self.output else {
            return Err(Error::INVALID_CALL);
        };
        self.output = Output::Window { handle, extent };
        Ok(())
    }

    pub async fn resize_buffers(
        &mut self,
        renderer: &mut impl Renderer,
        request: ResizeBuffers,
    ) -> Result<()> {
        self.resize_buffers_with_flags(renderer, request, self.details.flags)
            .await
    }

    pub(crate) async fn resize_buffers_with_flags(
        &mut self,
        renderer: &mut impl Renderer,
        request: ResizeBuffers,
        flags: u32,
    ) -> Result<()> {
        self.replace_buffers(renderer, request, flags, None, None)
            .await
    }

    async fn replace_buffers(
        &mut self,
        renderer: &mut impl Renderer,
        request: ResizeBuffers,
        flags: u32,
        masks: Option<&[u32]>,
        queues: Option<&[CommandQueue]>,
    ) -> Result<()> {
        self.device.check_renderer(renderer)?;
        self.check_replaceable()?;
        if (flags ^ self.details.flags) & FRAME_LATENCY_WAITABLE_OBJECT != 0 {
            return Err(Error::INVALID_CALL);
        }
        let generation = self.generation.checked_add(1).ok_or(Error::OUT_OF_MEMORY)?;
        let details = SwapChainDetails {
            flags,
            ..self.details
        };
        let desc = checked_desc(
            renderer,
            SwapChainDesc {
                width: request.width,
                height: request.height,
                format: request.format.unwrap_or(self.desc.format),
                buffer_count: if request.buffer_count == 0 {
                    self.desc.buffer_count
                } else {
                    request.buffer_count
                },
                output: self.output,
                ..self.desc
            },
            details,
        )?;
        let indexed = match &self.creation_queue {
            Some(original) => Some(queues::Slot::prepare(
                original,
                desc.buffer_count,
                masks,
                queues,
            )?),
            None if masks.is_some() || queues.is_some() => return Err(Error::INVALID_CALL),
            None => None,
        };
        let buffers = prepare(
            &self.device,
            renderer,
            desc,
            self.details.samples,
            self.buffers.window_lease.clone(),
            indexed,
        )
        .await?;
        self.check_replaceable()?;
        self.buffers = buffers;
        self.desc = desc;
        self.details = details;
        self.generation = generation;
        self.version13.resized(desc.buffer_count, generation);
        self.presentation.reset_buffer_generation();
        self.fullscreen_resize_required = false;
        if let Some(fullscreen) = self.active_fullscreen() {
            fullscreen.invalidate_statistics();
        }
        Ok(())
    }

    fn check_replaceable(&self) -> Result<()> {
        if Rc::strong_count(&self.buffers) > 1 || self.buffers.physical.iter().any(Image::leased) {
            Err(Error::INVALID_CALL)
        } else {
            Ok(())
        }
    }
}

fn checked_desc(
    renderer: &impl Renderer,
    mut desc: SwapChainDesc,
    details: SwapChainDetails,
) -> Result<SwapChainDesc> {
    let flip = desc.effect.is_flip();
    if details.flags & (RESTRICTED_CONTENT | HW_PROTECTED) != 0 {
        return Err(Error(0x887a002a)); // DXGI_ERROR_CANNOT_PROTECT_CONTENT
    }
    if details.flags
        & (RESTRICT_SHARED_RESOURCE_DRIVER
            | DISPLAY_ONLY
            | FOREGROUND_LAYER
            | FULLSCREEN_VIDEO
            | YUV_VIDEO)
        != 0
        || details.flags & !(BASE_SWAP_CHAIN_FLAGS | FRAME_LATENCY_WAITABLE_OBJECT) != 0
    {
        return Err(Error::UNSUPPORTED);
    }
    if !flip
        && (details.flags & FRAME_LATENCY_WAITABLE_OBJECT != 0
            || details.target == SwapChainTarget::Composition)
        || details.alpha_mode > 3
        || details.scaling_mode > 2
        || details.target == SwapChainTarget::Composition && details.scaling_mode != 0
        || details.target == SwapChainTarget::Hwnd
            && (details.scaling_mode == 2 || matches!(details.alpha_mode, 1 | 2))
        || flip
            && (!(2..=SwapChain::MAX_BUFFERS).contains(&desc.buffer_count) || details.samples != 1)
    {
        return Err(Error::INVALID_CALL);
    }
    if details.scanline_ordering > 3
        || details.scaling > 2
        || details.refresh[0] != 0 && details.refresh[1] == 0
    {
        return Err(Error::INVALID_CALL);
    }
    if let Output::Window { handle, extent } = desc.output {
        if handle == 0 {
            return Err(Error::INVALID_CALL);
        }
        if desc.width == 0 {
            desc.width = extent[0];
        }
        if desc.height == 0 {
            desc.height = extent[1];
        }
    }
    if desc.width == 0
        || desc.height == 0
        || !(1..=SwapChain::MAX_BUFFERS).contains(&desc.buffer_count)
    {
        return Err(Error::INVALID_CALL);
    }
    if flip
        && !matches!(
            desc.format,
            PixelFormat::Argb8888
                | PixelFormat::Abgr8888
                | PixelFormat::Typed(
                    crate::graphics::TypedFormat::Rgb10A2Unorm
                        | crate::graphics::TypedFormat::Rgba16Float
                )
        )
    {
        return Err(Error::INVALID_CALL);
    }
    let limit = renderer.device_limits().texture_2d;
    if desc.width > limit
        || desc.height > limit
        || !matches!(
            desc.format,
            PixelFormat::Argb8888
                | PixelFormat::Abgr8888
                | PixelFormat::Argb8888Srgb
                | PixelFormat::Abgr8888Srgb
        ) && !(matches!(desc.format, PixelFormat::Typed(format) if format.displayable())
            && renderer.modern_texture_support(desc.format).display)
    {
        return Err(Error::UNSUPPORTED);
    }
    if details.samples == 0
        || details.samples > 1 && desc.effect != SwapEffect::Discard
        || details.samples == 1 && details.sample_pattern != SamplePattern::Default
    {
        return Err(Error::INVALID_CALL);
    }
    if details.flags & GDI_COMPATIBLE != 0
        && (details.samples != 1
            || details.usage & 0x20 == 0
            || !matches!(
                desc.format,
                PixelFormat::Argb8888 | PixelFormat::Argb8888Srgb
            ))
    {
        return Err(Error::INVALID_CALL);
    }
    if details.samples > 1 {
        let support = renderer.modern_texture_support(desc.format);
        let render_and_resolve = match details.samples {
            4 => support.sample_count_four && support.multisample_resolve,
            8 => support.sample_count_eight,
            _ => false,
        };
        if !render_and_resolve || details.usage & 0x10 != 0 && !support.multisample_load {
            return Err(Error::UNSUPPORTED);
        }
    }
    Ok(desc)
}

async fn prepare(
    device: &Device,
    renderer: &mut impl Renderer,
    desc: SwapChainDesc,
    samples: u32,
    window_lease: Option<Rc<()>>,
    indexed: Option<Vec<queues::Slot>>,
) -> Result<Rc<BufferGeneration>> {
    let count = match desc.effect {
        SwapEffect::Discard => 1,
        SwapEffect::Sequential | SwapEffect::FlipSequential | SwapEffect::FlipDiscard => {
            desc.buffer_count as usize
        }
    };
    let mut images = Vec::new();
    images
        .try_reserve_exact(count)
        .map_err(|_| Error::OUT_OF_MEMORY)?;
    for _ in 0..count {
        images.push(Image::gpu_surface_with_samples(
            desc.width,
            desc.height,
            desc.format,
            samples,
        )?);
    }
    device
        .loss()
        .while_live(renderer.prepare_images(&images))
        .await?
        .map_err(|error| device.render_error(error))?;
    device.charge_images(&images)?;
    Ok(Rc::new(BufferGeneration {
        physical: images,
        indexed,
        first: Cell::new(0),
        window_lease,
    }))
}

#[cfg(test)]
mod tests;
