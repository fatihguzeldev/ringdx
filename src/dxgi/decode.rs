use super::{Device, Error, Factory, PresentStatus, Result};
use crate::graphics::{
    BlitCompletion, FlipStatistics, FlipTiming, Image, PixelFormat, PresentOutputRestriction, Rect,
    Renderer, SignedRect, TypedFormat, VideoPresentation,
};
use std::{cell::RefCell, collections::VecDeque, rc::Rc};

#[derive(Clone)]
pub struct DecodedFrame {
    pub luma: Image,
    pub chroma: Image,
    /// MPEG-style 4:2:0 chroma positions in luma pixels.
    pub chroma_siting: [f32; 2],
}

#[derive(Clone)]
pub struct DecodeBuffers(Rc<BufferArray>);

struct BufferArray {
    device: Device,
    extent: [u32; 2],
    ten_bit: bool,
    frames: Vec<DecodedFrame>,
    pending: RefCell<Vec<(usize, BlitCompletion)>>,
}

impl DecodeBuffers {
    /// Register same-queue decoder outputs. The producer must submit its writes before publishing
    /// a buffer and only overwrite a slice when its presentation leases have retired.
    pub fn new(device: Device, frames: Vec<DecodedFrame>) -> Result<Self> {
        device.check_live()?;
        let first = frames.first().ok_or(Error::INVALID_ARGUMENT)?;
        let extent = [first.luma.width(), first.luma.height()];
        let ten_bit = first.luma.format() == PixelFormat::Typed(TypedFormat::R16Unorm);
        let (luma, chroma) = if ten_bit {
            (
                PixelFormat::Typed(TypedFormat::R16Unorm),
                PixelFormat::Typed(TypedFormat::Rg16Unorm),
            )
        } else {
            (PixelFormat::R8Unorm, PixelFormat::Rg8Unorm)
        };
        let uv_size = extent.map(|dimension| dimension.div_ceil(2));
        if frames.iter().any(|frame| {
            frame.luma.format() != luma
                || frame.chroma.format() != chroma
                || [frame.luma.width(), frame.luma.height()] != extent
                || [frame.chroma.width(), frame.chroma.height()] != uv_size
                || frame.luma.sample_count() != 1
                || frame.chroma.sample_count() != 1
                || frame
                    .chroma_siting
                    .iter()
                    .any(|value| ![0.0, 0.5, 1.0].contains(value))
        }) {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(Self(Rc::new(BufferArray {
            device,
            extent,
            ten_bit,
            frames,
            pending: RefCell::default(),
        })))
    }

    pub fn frame_reusable(&self, index: u32) -> Result<bool> {
        let index = index as usize;
        if index >= self.0.frames.len() {
            return Err(Error::INVALID_ARGUMENT);
        }
        let mut pending = self.0.pending.borrow_mut();
        pending.retain(|(_, receipt)| !receipt.is_complete());
        let frame = &self.0.frames[index];
        Ok(!pending.iter().any(|(other, _)| {
            let other = &self.0.frames[*other];
            // Imported slices can alias either plane.
            frame.luma.id() == other.luma.id() || frame.chroma.id() == other.chroma.id()
        }))
    }
}

pub struct DecodeSwapChain {
    device: Device,
    buffers: DecodeBuffers,
    target_lease: Rc<CompositionTarget>,
    restricted_output: Option<PresentOutputRestriction>,
    source: SignedRect,
    target: SignedRect,
    extent: [u32; 2],
    limit: u32,
    color_flags: u32,
    statistics: FlipStatistics,
    statistics_disjoint: std::cell::Cell<bool>,
    pending: VecDeque<BlitCompletion>,
}

struct CompositionTarget {
    lease: Box<dyn super::CoreWindowLease>,
    _reservation: Rc<()>,
}

impl DecodeSwapChain {
    pub fn new(
        factory: &Factory,
        device: Device,
        renderer: &mut impl Renderer,
        buffers: DecodeBuffers,
        lease: Box<dyn super::CoreWindowLease>,
        restricted_output: Option<u64>,
        flags: u32,
    ) -> Result<Self> {
        let restricted_output = restricted_output
            .map(|handle| {
                factory
                    .adapter_with_luid(device.adapter().desc().luid)?
                    .monitor(handle)
                    .presentation_restriction()
                    .ok_or(Error::INVALID_CALL)
            })
            .transpose()?;
        Self::new_with_restriction(
            factory,
            device,
            renderer,
            buffers,
            lease,
            restricted_output,
            flags,
        )
    }

    pub(crate) fn new_with_restriction(
        factory: &Factory,
        device: Device,
        renderer: &mut impl Renderer,
        buffers: DecodeBuffers,
        lease: Box<dyn super::CoreWindowLease>,
        restricted_output: Option<PresentOutputRestriction>,
        flags: u32,
    ) -> Result<Self> {
        device.check_renderer(renderer)?;
        if !device.same_device(&buffers.0.device)
            || lease.window() == 0
            || !device.adapter().parent().same_object(factory)
                && factory
                    .adapter_with_luid(device.adapter().desc().luid)
                    .ok()
                    .is_none_or(|adapter| !adapter.same_session(device.adapter()))
        {
            return Err(Error::INVALID_CALL);
        }
        if flags & (0x400 | 0x8 | 0x20) != 0 {
            return Err(Error::UNSUPPORTED);
        }
        if flags & !(0x100 | 0x200) != 0 {
            return Err(Error::INVALID_ARGUMENT);
        }
        let extent = buffers.0.extent;
        let limit = renderer.device_limits().texture_2d;
        if extent[0] > limit || extent[1] > limit {
            return Err(Error::UNSUPPORTED);
        }
        renderer
            .with_present_window(lease.window(), 0, |renderer| {
                if renderer.supports_decode_presentation(buffers.0.ten_bit) {
                    Ok(())
                } else {
                    Err(crate::graphics::RenderError::Unsupported)
                }
            })
            .map_err(|error| device.render_error(error))?;
        let reservation = factory.reserve_flip_window(lease.window(), &device)?;
        let rect = SignedRect::new(0, 0, extent[0] as i32, extent[1] as i32);
        Ok(Self {
            device,
            buffers,
            target_lease: Rc::new(CompositionTarget {
                lease,
                _reservation: reservation,
            }),
            restricted_output,
            source: rect,
            target: rect,
            extent,
            limit,
            color_flags: 1 | 2,
            statistics: FlipStatistics::default(),
            statistics_disjoint: std::cell::Cell::new(true),
            pending: VecDeque::new(),
        })
    }

    pub fn source(&self) -> SignedRect {
        self.source
    }

    pub fn target(&self) -> SignedRect {
        self.target
    }

    pub fn extent(&self) -> [u32; 2] {
        self.extent
    }

    pub fn color_space(&self) -> u32 {
        self.color_flags
    }

    pub fn set_source(&mut self, rect: SignedRect) -> Result<()> {
        self.device.check_live()?;
        let [width, height] = self.buffers.0.extent;
        if !rect.valid()
            || rect.left < 0
            || rect.top < 0
            || rect.right > width as i32
            || rect.bottom > height as i32
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.source = rect;
        Ok(())
    }

    pub fn set_target(&mut self, rect: SignedRect) -> Result<()> {
        self.device.check_live()?;
        if !rect.valid() {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.target = rect;
        Ok(())
    }

    pub fn set_extent(&mut self, extent: [u32; 2]) -> Result<()> {
        self.device.check_live()?;
        if extent.contains(&0) || extent.iter().any(|dimension| *dimension > self.limit) {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.extent = extent;
        Ok(())
    }

    pub fn set_color_space(&mut self, flags: u32) -> Result<()> {
        self.device.check_live()?;
        if flags & !7 != 0 {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.color_flags = flags;
        Ok(())
    }

    pub(crate) fn latest_timing(&self) -> Result<FlipTiming> {
        self.device.check_live()?;
        if self.statistics_disjoint.replace(false) {
            return Err(Error::FRAME_STATISTICS_DISJOINT);
        }
        self.statistics
            .latest()
            .ok_or(Error::FRAME_STATISTICS_DISJOINT)
    }

    pub async fn present(
        &mut self,
        renderer: &mut impl Renderer,
        index: u32,
        interval: u32,
        flags: u32,
    ) -> Result<PresentStatus> {
        use super::{
            PRESENT_DO_NOT_WAIT, PRESENT_RESTART, PRESENT_RESTRICT_TO_OUTPUT, PRESENT_TEST,
        };
        if interval > 4
            || flags
                & !(PRESENT_TEST
                    | PRESENT_RESTART
                    | PRESENT_DO_NOT_WAIT
                    | PRESENT_RESTRICT_TO_OUTPUT)
                != 0
            || flags & PRESENT_RESTRICT_TO_OUTPUT != 0
                && self
                    .restricted_output
                    .as_ref()
                    .and_then(PresentOutputRestriction::live_monitor)
                    .is_none()
        {
            return Err(Error::INVALID_CALL);
        }
        self.device.check_renderer(renderer)?;
        let index = index as usize;
        let frame = self
            .buffers
            .0
            .frames
            .get(index)
            .ok_or(Error::INVALID_CALL)?;
        let window = self.target_lease.lease.window();
        let hidden = renderer.output_hidden(window, 0);
        if hidden.as_ref().is_some_and(BlitCompletion::is_complete) {
            return Ok(PresentStatus::Occluded);
        }
        if flags & PRESENT_TEST != 0 {
            return Ok(PresentStatus::Tested);
        }
        loop {
            self.pending.retain(|receipt| !receipt.is_complete());
            if self.pending.len() < self.device.maximum_frame_latency() as usize {
                break;
            }
            if flags & PRESENT_DO_NOT_WAIT != 0 {
                return Err(Error::WAS_STILL_DRAWING);
            }
            let first = self.pending.front().unwrap();
            let ready = async {
                if let Some(hidden) = &hidden {
                    first.wait_or(hidden).await;
                } else {
                    first.wait().await;
                }
            };
            self.device
                .loss()
                .while_live(ready)
                .await
                .map_err(|error| self.device.render_error(error))?;
            if hidden.as_ref().is_some_and(BlitCompletion::is_complete) {
                return Ok(PresentStatus::Occluded);
            }
        }
        self.pending
            .try_reserve(1)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        let mut pinned = self.buffers.0.pending.borrow_mut();
        pinned.retain(|(_, receipt)| !receipt.is_complete());
        pinned.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
        drop(pinned);
        let metadata = VideoPresentation {
            luma: &frame.luma,
            chroma: &frame.chroma,
            source: Rect {
                left: self.source.left as u32,
                top: self.source.top as u32,
                right: self.source.right as u32,
                bottom: self.source.bottom as u32,
            },
            target: self.target,
            extent: self.extent,
            color_flags: self.color_flags,
            ten_bit: self.buffers.0.ten_bit,
            chroma_siting: frame.chroma_siting,
            interval: interval as u8,
            restart: flags & PRESENT_RESTART != 0,
            restricted_output: self
                .restricted_output
                .as_ref()
                .filter(|_| flags & PRESENT_RESTRICT_TO_OUTPUT != 0),
            statistics: &self.statistics,
            surface_lease: self.target_lease.clone(),
        };
        let receipt = renderer
            .with_present_window(window, 0, |renderer| {
                renderer.present_decode_image(metadata)
            })
            .map_err(|error| self.device.render_error(error))?;
        if let Some(receipt) = receipt.filter(|receipt| !receipt.is_complete()) {
            self.pending.push_back(receipt.clone());
            self.buffers.0.pending.borrow_mut().push((index, receipt));
        }
        Ok(PresentStatus::Presented)
    }
}
