use super::{Device, Error, Image, Renderer, Result};
use crate::graphics::{BlitCompletion, PixelFormat};
use std::collections::VecDeque;

/// A completed presentation to a headless output. The sealed backing remains
/// valid for as long as the host retains this frame.
#[derive(Clone)]
pub struct OffscreenFrame {
    device: Device,
    serial: u64,
    image: Image,
}

impl OffscreenFrame {
    pub fn serial(&self) -> u64 {
        self.serial
    }

    pub fn extent(&self) -> [u32; 2] {
        [self.image.width(), self.image.height()]
    }

    pub fn format(&self) -> PixelFormat {
        self.image.format()
    }

    pub fn copy_to(&self, renderer: &mut impl Renderer, destination: &Image) -> Result<()> {
        self.device.check_renderer(renderer)?;
        renderer
            .copy_rect(&self.image, self.image.bounds(), destination, 0, 0)
            .map_err(|error| self.device.render_error(error))
    }
}

#[derive(Default)]
pub(super) struct FrameSnapshots {
    spare: Vec<Image>,
    pub(super) scroll_scratch: Option<Image>,
    inflight: VecDeque<(OffscreenFrame, Option<BlitCompletion>)>,
    completed: Option<OffscreenFrame>,
}

impl FrameSnapshots {
    fn retire(&mut self) {
        while self
            .inflight
            .front()
            .is_some_and(|(_, fence)| fence.as_ref().is_none_or(BlitCompletion::is_complete))
        {
            self.completed = self.inflight.pop_front().map(|(frame, _)| frame);
        }
    }

    pub(super) fn completed(&mut self) -> Option<OffscreenFrame> {
        self.retire();
        self.completed.clone()
    }

    pub(super) fn can_update_history(&self, image: &Image) -> bool {
        image.storage_references() == 2 && self.spare.iter().any(|spare| spare.id() == image.id())
    }

    pub(super) async fn prepare_scroll_scratch(
        &mut self,
        device: &Device,
        renderer: &mut impl Renderer,
        region: crate::graphics::Rect,
        format: PixelFormat,
    ) -> Result<()> {
        let mut extent = [region.right - region.left, region.bottom - region.top];
        if let Some(scratch) = &self.scroll_scratch
            && scratch.format() == format
        {
            if extent[0] <= scratch.width() && extent[1] <= scratch.height() {
                return Ok(());
            }
            let grown = [
                extent[0].max(scratch.width()),
                extent[1].max(scratch.height()),
            ];
            let area = |[width, height]: [u32; 2]| u64::from(width) * u64::from(height);
            // Orthogonal narrow scrolls should never grow scratch to the whole frame.
            if area(grown) <= area(extent).saturating_add(area([scratch.width(), scratch.height()]))
            {
                extent = grown;
            }
        }
        let scratch = Self::prepare(device, renderer, extent, format).await?;
        self.scroll_scratch = Some(scratch);
        Ok(())
    }

    async fn prepare(
        device: &Device,
        renderer: &mut impl Renderer,
        extent: [u32; 2],
        format: PixelFormat,
    ) -> Result<Image> {
        let image = Image::gpu_surface(extent[0], extent[1], format)?;
        device
            .loss()
            .while_live(renderer.prepare_images(std::slice::from_ref(&image)))
            .await?
            .map_err(|error| device.render_error(error))?;
        Ok(image)
    }

    pub(super) async fn allocate(
        &mut self,
        device: &Device,
        renderer: &mut impl Renderer,
        source: &Image,
        offscreen: bool,
    ) -> Result<Image> {
        if offscreen {
            self.retire();
            self.inflight
                .try_reserve(1)
                .map_err(|_| Error::OUT_OF_MEMORY)?;
        }
        let mut selected = None;
        self.spare.retain(|image| {
            if image.bounds() != source.bounds() || image.format() != source.format() {
                return false;
            }
            if image.has_storage_aliases() {
                return true;
            }
            if selected.is_some() {
                return false;
            }
            selected = Some(image.clone());
            true
        });
        if let Some(selected) = selected {
            return Ok(selected);
        }
        self.spare
            .try_reserve(1)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        let image = Self::prepare(
            device,
            renderer,
            [source.width(), source.height()],
            source.format(),
        )
        .await?;
        self.spare.push(image.clone());
        Ok(image)
    }

    pub(super) fn publish(
        &mut self,
        device: &Device,
        serial: u64,
        image: Image,
        retirement: Option<BlitCompletion>,
    ) {
        let frame = OffscreenFrame {
            device: device.clone(),
            serial,
            image,
        };
        self.inflight.push_back((frame, retirement));
        self.retire();
    }
}
