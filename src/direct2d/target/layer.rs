use super::*;
pub(super) struct Layer {
    pub image: Image,
    pub origin: Point,
    clip: Rect,
    pub depth: usize,
    opacity: f32,
}
impl RenderTarget {
    pub fn push_layer(&mut self, bounds: Rect, opacity: f32) {
        if self.capture(|| Command::PushLayer(bounds, opacity)) || !self.active() {
            return;
        }
        if !opacity.is_finite() {
            return self.fail(Error::INVALID_ARGUMENT);
        }
        let clip = intersection(self.clip, self.transform().bounds(bounds));
        let [l, t, r, b] = clip;
        let origin = [l.floor(), t.floor()];
        let w = (r.ceil() - origin[0]).max(1.) as u32;
        let h = (b.ceil() - origin[1]).max(1.) as u32;
        let image = if let Some(i) = self.pool.iter().position(|i| {
            i.width() == w && i.height() == h && i.format() == self.bound().pixel_format()
        }) {
            self.pool.swap_remove(i)
        } else {
            match Image::gpu_surface(w, h, self.bound().pixel_format()) {
                Ok(i) => i,
                Err(e) => return self.fail(e.into()),
            }
        };
        self.layers.push(Layer {
            image,
            origin,
            clip: self.clip,
            depth: self.clips.len(),
            opacity: opacity.clamp(0., 1.),
        });
        // Clear the entire allocation before reusing its edge pixels.
        self.clip = [
            origin[0],
            origin[1],
            origin[0] + w as f32,
            origin[1] + h as f32,
        ];
        self.emit(
            self.clip,
            [0.; 2],
            Matrix::IDENTITY,
            Ink::solid([0.; 4]),
            PrimitiveBlend::Copy,
        );
        self.clip = clip;
    }
    pub fn pop_layer(&mut self) {
        if self.capture(|| Command::PopLayer) || !self.active() {
            return;
        }
        if self
            .layers
            .last()
            .is_none_or(|layer| layer.depth != self.clips.len())
        {
            return self.fail(Error::PUSH_POP_UNBALANCED);
        }
        let Layer {
            image,
            clip,
            origin: [x, y],
            opacity,
            ..
        } = self.layers.pop().unwrap();
        self.clip = clip;
        let w = image.width() as f32;
        let h = image.height() as f32;
        let ink = Ink {
            source: Some(image.clone()),
            coords: [0., 0., w, h],
            color: [opacity; 4],
            mode: 1,
        };
        self.emit(
            [x, y, x + w, y + h],
            [0.; 2],
            Matrix::IDENTITY,
            ink,
            self.state.blend,
        );
        if self.pool.len() < 4 {
            self.pool.push(image);
        }
    }
}
