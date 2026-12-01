use super::{abi::pixel_format, mono::MonoSurface, *};
use crate::graphics::{Rect, Renderer};

#[derive(Clone, Copy, Debug)]
pub struct SurfaceFormatEx {
    pub width: u32,
    pub height: u32,
    pub format: u32,
    pub usage: Usage,
}
pub enum Surface9 {
    Image(Surface),
    Mono(MonoSurface),
}
impl Device {
    pub fn create_offscreen_plain_surface_ex(
        &mut self,
        registry: &mut SharedResources,
        d: SurfaceFormatEx,
        pool: Pool,
        handle: Option<&mut u64>,
    ) -> Result<Surface9> {
        if d.format == 118 {
            if d.usage.0 & !Usage::TEXT_API != 0 {
                return Err(Error::INVALID_CALL);
            }
            return self
                .create_mono_with_handle(
                    registry,
                    d.width,
                    d.height,
                    pool,
                    d.usage.contains(Usage::TEXT_API),
                    false,
                    true,
                    handle,
                )
                .map(Surface9::Mono);
        }
        self.create_surface_with_handle(
            registry,
            d.options(SurfaceKind::Plain, pool, 0, 0, true, false)?,
            true,
            handle,
        )
        .map(Surface9::Image)
    }
    pub fn create_render_target_ex(
        &mut self,
        registry: &mut SharedResources,
        d: SurfaceFormatEx,
        samples: u32,
        quality: u32,
        lockable: bool,
        handle: Option<&mut u64>,
    ) -> Result<Surface> {
        self.create_surface_with_handle(
            registry,
            d.options(
                SurfaceKind::RenderTarget,
                Pool::Default,
                samples,
                quality,
                lockable,
                false,
            )?,
            true,
            handle,
        )
    }
    pub fn create_depth_stencil_surface_ex(
        &mut self,
        registry: &mut SharedResources,
        d: SurfaceFormatEx,
        samples: u32,
        quality: u32,
        discard: bool,
        handle: Option<&mut u64>,
    ) -> Result<Surface> {
        self.create_surface_with_handle(
            registry,
            d.options(
                SurfaceKind::Depth,
                Pool::Default,
                samples,
                quality,
                false,
                discard,
            )?,
            true,
            handle,
        )
    }
    pub async fn lock_surface(
        &self,
        renderer: &mut impl Renderer,
        surface: &Surface,
        rect: Option<Rect>,
        flags: LockFlags,
    ) -> Result<resources::SurfaceLock> {
        self.validate(surface.life())?;
        match surface.lock(rect, flags) {
            Err(Error::WAS_STILL_DRAWING)
                if flags.0 & LockFlags::DO_NOT_WAIT == 0
                    && !surface.image.cpu_is_current()
                    && !surface.image.leased() => {}
            other => return other,
        }
        let revision = surface.image.revision();
        renderer.synchronize_image(&surface.image).await?;
        self.validate(surface.life())?;
        if surface.image.revision() != revision {
            return Err(Error::WAS_STILL_DRAWING);
        }
        surface.lock(rect, flags)
    }
}
impl SurfaceFormatEx {
    fn options(
        self,
        kind: SurfaceKind,
        pool: Pool,
        samples: u32,
        quality: u32,
        lockable: bool,
        discard: bool,
    ) -> Result<SurfaceCreate> {
        Ok(SurfaceCreate {
            width: self.width,
            height: self.height,
            format: pixel_format(self.format).ok_or(Error::NOT_AVAILABLE)?,
            kind,
            pool,
            samples,
            quality,
            lockable,
            discard,
            usage: self.usage,
        })
    }
}
