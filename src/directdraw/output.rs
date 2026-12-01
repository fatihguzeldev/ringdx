use super::{Error, Surface};
use crate::graphics::{Image, PixelFormat, Renderer as _};
use crate::webgpu::Renderer;

impl Surface {
    /// Present the primary with palette, overlays and gamma as captured for this frame.
    pub async fn present(&self, renderer: &mut Renderer) -> Result<(), Error> {
        let frame = self.display_frame()?;
        if frame.overlays.is_empty() && self.creator().inner.identity_gamma.get() {
            let primary = &frame.primary.image;
            let pixels = if primary.format() == PixelFormat::Index8 {
                renderer
                    .resolve_indexed(primary, self.palette()?.image())
                    .map_err(Error::from)?
            } else {
                primary.clone()
            };
            return renderer.present(&pixels).map_err(Error::from);
        }
        let inputs: Vec<_> = std::iter::once(&frame.primary)
            .chain(&frame.overlays)
            .map(|layer| (&layer.image, layer.image.revision()))
            .collect();
        for (image, _) in &inputs {
            if !image.cpu_is_current() {
                renderer.readback(image).await.map_err(Error::from)?;
            }
        }
        if inputs
            .iter()
            .any(|(image, revision)| image.revision() != *revision)
        {
            return Err(Error::WasStillDrawing);
        }
        let mut pixels = frame.rgba8()?;
        for pixel in pixels.chunks_exact_mut(4) {
            pixel.swap(0, 2);
        }
        let (w, h) = (frame.primary.image.width(), frame.primary.image.height());
        let pitch = w.checked_mul(4).ok_or(Error::OutOfVideoMemory)?;
        let composite = Image::from_bytes(w, h, PixelFormat::Argb8888, pitch, pixels)
            .map_err(|_| Error::OutOfVideoMemory)?;
        renderer.present(&composite).map_err(Error::from)
    }
}
