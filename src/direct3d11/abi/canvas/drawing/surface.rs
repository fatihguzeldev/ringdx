use super::*;
use crate::{
    direct3d11::{
        CpuAccess, SharedResourceAccess, Texture2D, TextureBind, TextureStorage, TextureUsage,
        abi::dxgi_resource12::{SubresourceSurface, surface_image},
    },
    dxgi,
    graphics::Image,
};

pub(super) enum Surface {
    Texture(Texture2D),
    Subresource(Rc<SubresourceSurface>),
}

impl Surface {
    pub(super) fn texture(&self) -> &Texture2D {
        match self {
            Self::Texture(texture) => texture,
            Self::Subresource(view) => &view.texture,
        }
    }
    fn object(&self) -> Object {
        match self {
            Self::Texture(texture) => Object::Texture2D(texture.clone()),
            Self::Subresource(view) => Object::SubresourceSurface(view.clone()),
        }
    }
}
impl d2::BitmapSurface for Surface {
    fn device(&self) -> &dxgi::Device {
        self.texture().device.dxgi_device()
    }
    fn accessible(&self, writing: bool) -> bool {
        // Ordinary 11-on-12 textures acquire a lease only at first checkout.
        self.texture().check_keyed_access(writing).is_ok()
    }
    fn cpu_readable(&self) -> bool {
        matches!(
            self.texture().desc().usage,
            TextureUsage::Staging(CpuAccess::Read | CpuAccess::ReadWrite)
        )
    }
    fn image(&self) -> &Image {
        match self {
            Self::Texture(texture) => texture.image(),
            Self::Subresource(view) => {
                surface_image(&view.texture, view.index)
                    .expect("validated immutable subresource")
                    .0
            }
        }
    }
}

impl Canvas {
    pub(super) fn bitmap_view(&self, bitmap: Bitmap) -> Result<Self> {
        let Self::DrawingDevice { factory, d3d, .. } = self else {
            return Err(Error::INVALID_ARGUMENT);
        };
        let options = bitmap.options();
        let mut bind = TextureBind(0);
        if options & Bitmap::TARGET != 0 {
            bind = bind | TextureBind::RENDER_TARGET;
        }
        if options & Bitmap::CANNOT_DRAW == 0 {
            bind = bind | TextureBind::SHADER_RESOURCE;
        }
        let usage = if options & Bitmap::CPU_READ != 0 {
            TextureUsage::Staging(CpuAccess::Read)
        } else {
            TextureUsage::Default
        };
        Ok(Self::Bitmap {
            factory: factory.clone(),
            bitmap: bitmap.with_surface(|image| {
                Box::new(Surface::Texture(d3d.texture_from_image(
                    image,
                    bind,
                    usage,
                    SharedResourceAccess::READ_WRITE,
                )))
            })?,
        })
    }
}

impl Process {
    pub(super) fn bitmap_surface(&self, host: &impl Host, source: u64) -> Result<Surface> {
        match self.get(host, source, I::DxgiSurface)? {
            Object::Texture2D(texture) => Ok(Surface::Texture(texture)),
            Object::SubresourceSurface(view) => Ok(Surface::Subresource(view)),
            _ => Err(Error::INVALID_ARGUMENT),
        }
    }
    pub(super) fn surface_bitmap(
        &self,
        host: &impl Host,
        surface: u64,
        device: &Rc<Canvas>,
        properties: [u32; 4],
        options: Option<(u32, Option<d2::ColorContext>)>,
    ) -> Result<Rc<Canvas>> {
        let surface = self.bitmap_surface(host, surface)?;
        let texture = surface.texture();
        let readback = d2::BitmapSurface::cpu_readable(&surface);
        let [fmt, mode, x, y] = properties;
        if fmt != 0 && format(fmt)? != texture.format() {
            return Err(d2::Error::UNSUPPORTED_PIXEL_FORMAT.into());
        }
        match &texture.storage {
            TextureStorage::BackBuffer(buffer)
                if buffer.direct_queue().is_none() && buffer.is_writable() => {}
            TextureStorage::Owned(storage)
                if storage.shared.is_none()
                    && texture.image().tiled_resource().is_none()
                    && !texture.is_shared_read_only()
                    && storage.typeless_color.is_none()
                    && (storage.desc.usage == TextureUsage::Default || readback) => {}
            _ => return Err(Error::UNSUPPORTED),
        }
        let bind = texture.desc().bind;
        let target = bind.contains(TextureBind::RENDER_TARGET);
        let sample = bind.contains(TextureBind::SHADER_RESOURCE);
        let mut inferred = if target { Bitmap::TARGET } else { 0 };
        if !sample {
            inferred |= Bitmap::CANNOT_DRAW;
        }
        if readback {
            inferred |= Bitmap::CPU_READ;
        }
        let (options, color) = options.unwrap_or((inferred, None));
        if options & Bitmap::TARGET != 0 && !target || options & Bitmap::CANNOT_DRAW == 0 && !sample
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let bitmap = device.device()?.import_surface(
            Box::new(surface),
            alpha(mode)?,
            dpi([x, y], [96.; 2]),
        )?;
        Ok(Rc::new(Canvas::Bitmap {
            factory: device.factory()?.clone(),
            bitmap: bitmap.with_properties(options, color)?,
        }))
    }

    pub(super) fn get_bitmap_surface(
        &mut self,
        host: &mut impl Host,
        bitmap: &Bitmap,
        out: u64,
    ) -> Result<u64> {
        let source = bitmap
            .surface()
            .and_then(|surface| surface.downcast_ref::<Surface>());
        self.output_optional(host, out, source.map(Surface::object), I::DxgiSurface)
    }
}

// A native planar allocation owns the bytes. A normalized reinterpretation
// shares the physical plane's ID, revision and overlay reader lease.
struct Plane {
    texture: Texture2D,
    image: Image,
}

impl d2::BitmapSurface for Plane {
    fn video_format(&self) -> Option<crate::graphics::VideoFormat> {
        match self.texture.format() {
            PixelFormat::Video(format) => Some(format),
            _ => None,
        }
    }
    fn device(&self) -> &dxgi::Device {
        self.texture.device.dxgi_device()
    }
    fn accessible(&self, writing: bool) -> bool {
        !writing && self.texture.check_keyed_access(false).is_ok()
    }
    fn image(&self) -> &Image {
        &self.image
    }
}

impl Surface {
    pub(super) fn video_planes(
        &self,
        device: &d2::Device,
        single: bool,
        planes: &mut Vec<Bitmap>,
    ) -> Result<()> {
        use crate::graphics::{TypedFormat, VideoFormat};
        let texture = self.texture();
        let TextureStorage::Owned(storage) = &texture.storage else {
            return Err(Error::UNSUPPORTED);
        };
        if storage.shared.is_some()
            || texture.image().tiled_resource().is_some()
            || storage.typeless_color.is_some()
            || !matches!(
                storage.desc.usage,
                TextureUsage::Default | TextureUsage::Immutable
            )
            || !storage.desc.bind.contains(TextureBind::SHADER_RESOURCE)
        {
            return Err(Error::UNSUPPORTED);
        }
        let [mip, layer] = match self {
            Self::Texture(_) => [0, 0],
            Self::Subresource(view) => surface_image(texture, view.index)?.1,
        };
        let mut push = |image: Image| -> Result<()> {
            planes.push(device.import_video_plane(Box::new(Plane {
                texture: texture.clone(),
                image,
            }))?);
            Ok(())
        };
        match (single, texture.format()) {
            (true, PixelFormat::Video(VideoFormat::Ayuv | VideoFormat::Yuy2)) => {
                push(
                    d2::BitmapSurface::image(self)
                        .reinterpret_video(PixelFormat::Typed(TypedFormat::Rgba8Unorm))
                        .map_err(d2::Error::from)?,
                )?;
            }
            (true, PixelFormat::Video(VideoFormat::Nv12)) => {
                for (index, format) in [TypedFormat::R8Unorm, TypedFormat::Rg8Unorm]
                    .into_iter()
                    .enumerate()
                {
                    let raw = &storage
                        .video_plane_images(index, mip, layer..layer + 1)
                        .ok_or(Error::INVALID_ARGUMENT)?[0];
                    push(
                        raw.reinterpret_video(PixelFormat::Typed(format))
                            .map_err(d2::Error::from)?,
                    )?;
                }
            }
            (
                false,
                PixelFormat::R8Unorm
                | PixelFormat::Rg8Unorm
                | PixelFormat::Typed(TypedFormat::R8Unorm | TypedFormat::Rg8Unorm),
            ) => {
                // Keep the producer's existing interpretation. Recasting a
                // renderable R8/RG8 surface would force a needless GPU copy.
                push(d2::BitmapSurface::image(self).clone())?;
            }
            _ => return Err(d2::Error::UNSUPPORTED_PIXEL_FORMAT.into()),
        }
        Ok(())
    }
}
