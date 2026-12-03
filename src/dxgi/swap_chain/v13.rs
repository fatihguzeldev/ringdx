use super::{
    Device, Error, FRAME_LATENCY_WAITABLE_OBJECT, Factory, Result, SwapChain, SwapChainDesc,
    SwapChainDetails, SwapChainTarget, SwapEffect,
};
use crate::{
    dxgi::FrameLatencyEvent,
    graphics::{BlitCompletion, FlipStatistics, PresentationTransform, Renderer},
};

#[derive(Default)]
pub(super) struct Version13 {
    event: Option<FrameLatencyEvent>,
    transform: PresentationTransform,
    statistics: Option<FlipStatistics>,
    statistics_disjoint: std::cell::Cell<bool>,
}

impl Version13 {
    pub(super) fn new(device: &Device, desc: SwapChainDesc, flags: u32) -> Self {
        Self {
            event: (flags & FRAME_LATENCY_WAITABLE_OBJECT != 0)
                .then(|| FrameLatencyEvent::new(desc.buffer_count - 1, device.loss().clone())),
            transform: PresentationTransform::default(),
            statistics: (desc.effect == SwapEffect::FlipSequential).then(FlipStatistics::default),
            statistics_disjoint: std::cell::Cell::new(true),
        }
    }

    pub(super) fn resized(&mut self, slots: u32, generation: u64) {
        self.transform.source_extent = [0; 2];
        self.statistics = self.statistics.as_ref().map(FlipStatistics::replacement);
        self.statistics_disjoint.set(true);
        if let Some(event) = &self.event {
            event.resized(slots - 1, generation);
        }
    }
}

impl Drop for Version13 {
    fn drop(&mut self) {
        if let Some(event) = &self.event {
            event.close();
        }
    }
}

impl Factory {
    pub async fn create_waitable_swap_chain(
        &self,
        device: &Device,
        renderer: &mut impl Renderer,
        desc: SwapChainDesc,
    ) -> Result<SwapChain> {
        self.create_swap_chain_with_details(
            device,
            renderer,
            desc,
            SwapChainDetails {
                flags: FRAME_LATENCY_WAITABLE_OBJECT,
                ..Default::default()
            },
        )
        .await
    }
}

impl SwapChain {
    pub fn set_source_size(&mut self, extent: [u32; 2]) -> Result<()> {
        self.device.check_live()?;
        if self.desc.effect != SwapEffect::FlipSequential {
            return Err(Error::INVALID_CALL);
        }
        if extent.contains(&0) || extent[0] > self.desc.width || extent[1] > self.desc.height {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.version13.transform.source_extent = if extent == [self.desc.width, self.desc.height] {
            [0; 2]
        } else {
            extent
        };
        Ok(())
    }

    pub fn source_size(&self) -> Result<[u32; 2]> {
        self.device.check_live()?;
        if self.desc.effect != SwapEffect::FlipSequential {
            return Err(Error::INVALID_CALL);
        }
        let extent = self.version13.transform.source_extent;
        Ok(if extent == [0; 2] {
            [self.desc.width, self.desc.height]
        } else {
            extent
        })
    }

    pub fn set_matrix_transform(&mut self, matrix: [f32; 6]) -> Result<()> {
        self.device.check_live()?;
        if self.target() != SwapChainTarget::Composition {
            return Err(Error::INVALID_CALL);
        }
        if matrix.iter().any(|value| !value.is_finite()) || matrix[1] != 0.0 || matrix[2] != 0.0 {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.version13.transform.scale = [matrix[0], matrix[3]];
        self.version13.transform.offset = [matrix[4], matrix[5]];
        Ok(())
    }

    pub fn matrix_transform(&self) -> Result<[f32; 6]> {
        self.device.check_live()?;
        if self.target() != SwapChainTarget::Composition {
            return Err(Error::INVALID_CALL);
        }
        let transform = self.version13.transform;
        Ok([
            transform.scale[0],
            0.0,
            0.0,
            transform.scale[1],
            transform.offset[0],
            transform.offset[1],
        ])
    }

    pub fn frame_latency_event(&self) -> Option<&FrameLatencyEvent> {
        self.version13.event.as_ref()
    }

    pub fn maximum_frame_latency(&self) -> Result<u32> {
        self.device.check_live()?;
        self.frame_latency_event()
            .map(FrameLatencyEvent::limit)
            .ok_or(Error::INVALID_CALL)
    }

    pub fn set_maximum_frame_latency(&self, limit: u32) -> Result<()> {
        self.device.check_live()?;
        let event = self.frame_latency_event().ok_or(Error::INVALID_CALL)?;
        if event.set_limit(limit)? {
            let change = self.device.presents().take_admission_change();
            if let Some(change) = change {
                change.complete();
            }
        }
        Ok(())
    }

    pub(super) fn flip_present_limit(&self) -> usize {
        self.frame_latency_event().map_or(
            self.device.maximum_frame_latency() as usize,
            FrameLatencyEvent::effective_limit,
        )
    }

    pub(super) fn publish_flip_latency(&self, completion: Option<&BlitCompletion>) {
        if let Some(event) = self.frame_latency_event() {
            event.accepted(completion);
        }
    }

    pub(super) fn presentation_transform(&self) -> PresentationTransform {
        self.version13.transform
    }

    pub(super) fn presentation_statistics(&self) -> Option<&FlipStatistics> {
        self.version13.statistics.as_ref()
    }

    pub(crate) fn latest_flip_timing(&self) -> Result<crate::graphics::FlipTiming> {
        self.device.check_live()?;
        if self.version13.statistics_disjoint.replace(false) {
            return Err(Error::FRAME_STATISTICS_DISJOINT);
        }
        self.version13
            .statistics
            .as_ref()
            .and_then(FlipStatistics::latest)
            .ok_or(Error::FRAME_STATISTICS_DISJOINT)
    }
}
