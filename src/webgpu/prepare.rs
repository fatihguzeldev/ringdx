use super::{Renderer, Resident, Result, browser_errors::ScopeDevice, image};
use crate::graphics::{DeviceLossReason, Image, RenderError};
use std::{cell::Cell, rc::Rc};
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;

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

        // Inspect browser errors here so GPUInternalError never enters wgpu's error conversion.
        let device = self.device.as_webgpu().ok_or(RenderError::Unsupported)?;
        let scoped = device.unchecked_ref::<ScopeDevice>();
        scoped.push_error_scope("validation");
        scoped.push_error_scope("out-of-memory");
        scoped.push_error_scope("internal");
        let allocation: Result<()> = images.iter().try_for_each(|image| {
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
                    srgb_view: None,
                    reservation,
                    owner: image.downgrade(),
                    gpu,
                    multisampled_color: None,
                    revision: Cell::new(image.revision()),
                }),
            ));
            Ok(())
        });

        // Pop this operation's scopes before yielding to other guest work.
        let internal = JsFuture::from(scoped.pop_error_scope());
        let memory = JsFuture::from(scoped.pop_error_scope());
        let validation = JsFuture::from(scoped.pop_error_scope());
        allocation?;
        let internal = internal.await.map_err(|_| RenderError::Unsupported)?;
        let memory = memory.await.map_err(|_| RenderError::Unsupported)?;
        let validation = validation.await.map_err(|_| RenderError::Unsupported)?;
        if internal.into_option().is_some() {
            self.fault.store(3, std::sync::atomic::Ordering::Release);
            self.device_loss
                .report_reason(DeviceLossReason::DriverInternal);
        }
        self.live()?;
        if memory.into_option().is_some() {
            return Err(RenderError::OutOfMemory);
        }
        if validation.into_option().is_some() {
            return Err(RenderError::Unsupported);
        }
        self.images.extend(prepared);
        Ok(())
    }
}
