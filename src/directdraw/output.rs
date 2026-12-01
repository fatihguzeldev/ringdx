use super::{Error, Surface};
use crate::graphics::{Image, PixelFormat, Renderer as _};
use crate::webgpu::Renderer;

impl Surface {
    /// Present the primary with palette, overlays and gamma as captured for this frame.
    pub async fn present(&self, renderer: &mut Renderer) -> Result<(), Error> {
        if !self.requires_composition()? {
            let primary = self.idle_image()?;
            let pixels = if primary.format() == PixelFormat::Index8 {
                renderer
                    .resolve_indexed(&primary, self.palette()?.image())
                    .map_err(Error::from)?
            } else {
                primary
            };
            return renderer.present(&pixels).map_err(Error::from);
        }
        let frame = self.display_frame()?;
        fn layer(value: &super::DisplayLayer) -> crate::webgpu::Layer<'_> {
            let rect = |r: super::Rect| [r.left, r.top, r.right, r.bottom];
            crate::webgpu::Layer {
                image: &value.image,
                palette: value.palette_image.as_ref(),
                source: rect(value.source),
                destination: rect(value.destination),
                source_key: value.source_key,
                destination_key: value.destination_key,
            }
        }
        let overlays = frame.overlays.iter().map(layer).collect::<Vec<_>>();
        if renderer
            .composite(
                &layer(&frame.primary),
                &overlays,
                &frame.gamma,
                &frame.color_matrix,
            )
            .map_err(Error::from)?
        {
            return Ok(());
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
