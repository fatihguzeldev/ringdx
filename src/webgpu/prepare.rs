use super::{Renderer, Resident, Result, browser_errors::ScopeDevice, image};
use crate::graphics::{DeviceLossReason, Image, RenderError};
use std::{cell::Cell, rc::Rc};
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;

impl Renderer {
    pub(super) async fn prepare_surface_images(&mut self, images: &[Image]) -> Result<()> {
        self.prepare_empty_surfaces(images, false).await
    }

    pub(super) async fn prepare_offered_surfaces(&mut self, images: &[Image]) -> Result<()> {
        let mut needed = Vec::new();
        needed
            .try_reserve_exact(images.len())
            .map_err(|_| RenderError::OutOfMemory)?;
        for image in images {
            if !image.is_offered() {
                return Err(RenderError::InvalidCall);
            }
            if !image.zero_gpu_initialization() {
                image
                    .restore_cpu_storage()
                    .map_err(|_| RenderError::OutOfMemory)?;
            } else if !self.images.contains_key(&image.id())
                && !self.software.surfaces.contains_key(&image.id())
            {
                needed.push(image.clone());
            }
        }
        if needed.is_empty() {
            return Ok(());
        }
        self.prepare_empty_surfaces(&needed, true).await
    }

    async fn prepare_empty_surfaces(&mut self, images: &[Image], reclaiming: bool) -> Result<()> {
        self.live()?;
        let limit = self.limits.max_texture_dimension_2d;
        if images.iter().any(|image| {
            !image.zero_gpu_initialization()
                || if reclaiming {
                    !image.is_offered()
                } else {
                    image.leased()
                }
                || self.images.contains_key(&image.id())
                || self.software.surfaces.contains_key(&image.id())
                || image.width() > limit
                || image.height() > limit
        }) {
            return Err(RenderError::InvalidCall);
        }
        self.prune_images()?;
        let packed = images
            .iter()
            .filter(|image| self.uses_packed_samples(image))
            .count();
        let native = images.len() - packed;
        self.images
            .try_reserve(native)
            .map_err(|_| RenderError::OutOfMemory)?;
        self.software
            .surfaces
            .try_reserve(packed)
            .map_err(|_| RenderError::OutOfMemory)?;
        let mut prepared = Vec::new();
        prepared
            .try_reserve_exact(native)
            .map_err(|_| RenderError::OutOfMemory)?;
        let mut prepared_packed = Vec::new();
        prepared_packed
            .try_reserve_exact(packed)
            .map_err(|_| RenderError::OutOfMemory)?;

        // Inspect browser errors here so GPUInternalError never enters wgpu's error conversion.
        let device = self.device.as_webgpu().ok_or(RenderError::Unsupported)?;
        let scoped = device.unchecked_ref::<ScopeDevice>();
        scoped.push_error_scope("validation");
        scoped.push_error_scope("out-of-memory");
        scoped.push_error_scope("internal");
        let allocation: Result<()> = images.iter().try_for_each(|image| {
            if self.uses_packed_samples(image) {
                prepared_packed.push((image.id(), self.prepare_packed_surface(image)?));
                return Ok(());
            }
            let reservation = image
                .reserve_video_memory()
                .map_err(|_| RenderError::OutOfMemory)?;
            let format = self.resident_image_format(image)?;
            let single = || {
                image::GpuImage::new(
                    &self.device,
                    &self.shaders,
                    image.width(),
                    image.height(),
                    format,
                )
            };
            let (gpu, multisampled_color) = if image.sample_count() == 1 {
                (single(), None)
            } else {
                use wgpu::TextureFormatFeatureFlags as Flags;
                let flags = format
                    .guaranteed_format_features(self.device.features())
                    .flags;
                if !flags.sample_count_supported(image.sample_count()) {
                    return Err(RenderError::Unsupported);
                }
                let multi = image::GpuImage::multisampled(&self.device, image, format);
                if flags.contains(Flags::MULTISAMPLE_RESOLVE) {
                    (single(), Some(multi.view))
                } else {
                    (multi, None)
                }
            };
            prepared.push((
                image.id(),
                Rc::new(Resident {
                    unused: Default::default(),
                    srgb_view: image.format().is_srgb().then(|| gpu.srgb_view()),
                    reservation,
                    owner: image.downgrade(),
                    gpu,
                    multisampled_color,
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
        self.software.surfaces.extend(prepared_packed);
        Ok(())
    }
}
