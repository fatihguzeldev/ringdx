use super::{Renderer, Result};
use crate::graphics::{Image, Rect, RenderError, SignedRect};

impl Renderer {
    pub(super) fn present_copy(
        &mut self,
        image: &Image,
        source: Option<SignedRect>,
        destination: Option<SignedRect>,
        dirty: Option<&[SignedRect]>,
        gamma: Option<&std::rc::Rc<[[u16; 256]; 3]>>,
    ) -> Result<()> {
        use crate::graphics::PixelFormat;
        let canvas = self.outputs.current_mut().ok_or(RenderError::Unsupported)?;
        let (width, height) = (canvas.html.width(), canvas.html.height());
        if width == 0 || height == 0 {
            return Err(RenderError::WouldBlock);
        }
        if width > self.limits.max_texture_dimension_2d
            || height > self.limits.max_texture_dimension_2d
        {
            return Err(RenderError::InvalidCall);
        }
        let src_bounds = SignedRect::full(image);
        let bounds = SignedRect::new(0, 0, width as i32, height as i32);
        let from = source.unwrap_or(src_bounds);
        let to = destination.unwrap_or(bounds);
        if !from.valid() || !to.valid() {
            return Err(RenderError::InvalidCall);
        }
        // Canvas textures expire after composition. COPY needs an independent front because
        // a guest can repaint the entire back buffer between two partial presents.
        if canvas
            .copy_front
            .as_ref()
            .is_none_or(|f| f.width() != width || f.height() != height)
        {
            canvas.copy_front = Some(
                Image::gpu_surface(width, height, PixelFormat::Argb8888)
                    .map_err(|_| RenderError::OutOfMemory)?,
            );
        }
        let front = canvas.copy_front.as_ref().unwrap().clone();
        if dirty.is_none()
            && from == src_bounds
            && to == bounds
            && from == to
            && image.format() == front.format()
        {
            if image.sample_count() == 1 {
                self.copy_rect(image, super::full(image), &front, 0, 0)?;
            } else {
                self.resolve_color(image, &front)?;
            }
        } else if let Some(visible_source) = from.intersection(src_bounds) {
            let dirty = dirty.unwrap_or(std::slice::from_ref(&visible_source));
            let mut clips = Vec::new();
            clips
                .try_reserve_exact(dirty.len())
                .map_err(|_| RenderError::OutOfMemory)?;
            for r in dirty {
                if let Some(c) = r
                    .intersection(visible_source)
                    .and_then(|part| mapped_clip(from, to, part).intersection(bounds))
                {
                    clips.push(Rect {
                        left: c.left as u32,
                        top: c.top as u32,
                        right: c.right as u32,
                        bottom: c.bottom as u32,
                    });
                }
            }
            if let [clip] = clips.as_slice()
                && from.right.abs_diff(from.left) == to.right.abs_diff(to.left)
                && from.bottom.abs_diff(from.top) == to.bottom.abs_diff(to.top)
                && front.format() == image.format()
                && image.sample_count() == 1
            {
                let x = |v| (i64::from(from.left) + i64::from(v) - i64::from(to.left)) as u32;
                let y = |v| (i64::from(from.top) + i64::from(v) - i64::from(to.top)) as u32;
                let region = Rect {
                    left: x(clip.left),
                    top: y(clip.top),
                    right: x(clip.right),
                    bottom: y(clip.bottom),
                };
                self.copy_rect(image, region, &front, clip.left, clip.top)?;
            } else if !clips.is_empty() {
                self.stretch_clips((image, from), (&front, to), &clips, false)?;
            }
        }
        match gamma {
            Some(ramp) => crate::graphics::Renderer::present_gamma_image(self, &front, ramp),
            None => self.present(&front),
        }
    }
}

fn mapped_clip(from: SignedRect, to: SignedRect, part: SignedRect) -> SignedRect {
    // The first covered pixel center samples at or beyond the source region edge.
    let edge = |v: i32, src: i32, end: i32, dst: i32, last: i32| {
        let span = i128::from(end) - i128::from(src);
        let offset = (i128::from(v) - i128::from(src)) * (i128::from(last) - i128::from(dst));
        (i128::from(dst) + (2 * offset + span - 1) / (2 * span)) as i32
    };
    SignedRect::new(
        edge(part.left, from.left, from.right, to.left, to.right),
        edge(part.top, from.top, from.bottom, to.top, to.bottom),
        edge(part.right, from.left, from.right, to.left, to.right),
        edge(part.bottom, from.top, from.bottom, to.top, to.bottom),
    )
}
