use super::*;
use crate::{
    direct3d11::{
        Texture2D, TextureBind, TextureStorage, TextureUsage,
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
        let [fmt, mode, x, y] = properties;
        if fmt != 0 && format(fmt)? != texture.format() {
            return Err(d2::Error::UNSUPPORTED_PIXEL_FORMAT.into());
        }
        match &texture.storage {
            TextureStorage::BackBuffer(buffer)
                if buffer.direct_queue().is_none() && buffer.is_writable() => {}
            // Wrapped and keyed resources require access checks at every use.
            TextureStorage::Owned(storage)
                if storage.on12.get().is_none()
                    && storage.shared.is_none()
                    && !texture.is_shared_read_only()
                    && storage.typeless_color.is_none()
                    && storage.desc.usage == TextureUsage::Default => {}
            _ => return Err(Error::UNSUPPORTED),
        }
        let bind = texture.desc().bind;
        let target = bind.contains(TextureBind::RENDER_TARGET);
        let sample = bind.contains(TextureBind::SHADER_RESOURCE);
        let inferred =
            if target { Bitmap::TARGET } else { 0 } | if sample { 0 } else { Bitmap::CANNOT_DRAW };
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
