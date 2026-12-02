use super::{Renderer, Resident, Result, image};
use crate::graphics::{Image, RenderError};
use std::{cell::Cell, rc::Rc};

impl Renderer {
    pub(super) async fn prepare_surface_images(&mut self, images: &[Image]) -> Result<()> {
        self.live()?;
        let limit = self.limits.max_texture_dimension_2d;
        if images.iter().any(|image| {
            !image.zero_gpu_initialization()
                || image.sample_count() != 1
                || image.leased()
                || self.images.contains_key(&image.id())
                || image.width() > limit
                || image.height() > limit
        }) {
            return Err(RenderError::InvalidCall);
        }
        self.prune_images()?;
        self.images
            .try_reserve(images.len())
            .map_err(|_| RenderError::OutOfMemory)?;
        let mut prepared = Vec::new();
        prepared
            .try_reserve_exact(images.len())
            .map_err(|_| RenderError::OutOfMemory)?;

        let validation = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let memory = self.device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let internal = self.device.push_error_scope(wgpu::ErrorFilter::Internal);
        for image in images {
            let reservation = image
                .reserve_video_memory()
                .map_err(|_| RenderError::OutOfMemory)?;
            let gpu = image::GpuImage::new(
                &self.device,
                &self.shaders,
                image.width(),
                image.height(),
                image::format(image)?,
            );
            prepared.push((
                image.id(),
                Rc::new(Resident {
                    reservation,
                    owner: image.downgrade(),
                    gpu,
                    multisampled_color: None,
                    revision: Cell::new(image.revision()),
                }),
            ));
        }

        // Pop this operation's scopes before yielding to other guest work.
        let internal = internal.pop();
        let memory = memory.pop();
        let validation = validation.pop();
        let internal = internal.await;
        let memory = memory.await;
        let validation = validation.await;
        self.live()?;
        if memory.is_some() {
            return Err(RenderError::OutOfMemory);
        }
        if validation.is_some() || internal.is_some() {
            return Err(RenderError::Unsupported);
        }
        self.images.extend(prepared);
        Ok(())
    }
}
