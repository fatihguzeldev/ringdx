use super::*;

impl RenderTarget {
    pub fn fill_opacity_mask(
        &mut self,
        mask: &Bitmap,
        brush: &Brush,
        destination: Option<Rect>,
        source: Option<Rect>,
    ) {
        if self.state.antialias != Antialias::Aliased {
            return self.fail(Error::WRONG_STATE);
        }
        if self.capture(|| Command::OpacityMask(mask.clone(), brush.clone(), destination, source))
            || !self.active()
        {
            return;
        }
        if let Err(error) = self.paint_opacity_mask(mask, brush, destination, source) {
            self.fail(error);
        }
    }

    fn paint_opacity_mask(
        &mut self,
        mask: &Bitmap,
        brush: &Brush,
        destination: Option<Rect>,
        source: Option<Rect>,
    ) -> Result<()> {
        self.device().validate(brush.device())?;
        let [w, h] = self.bitmap_size(mask);
        let dst = destination.unwrap_or([0., 0., w, h]);
        let Some((rect, mut alpha)) =
            self.bitmap_ink(mask, dst, source, 1., Interpolation::Linear)?
        else {
            return Ok(());
        };
        let world = self.transform();
        if let Some(color) = brush.color() {
            // A solid tint and a sampled alpha need only one source texture.
            alpha.mode |= 256;
            alpha.color = brush::premultiply(color, brush.opacity());
            self.emit(rect, [0.; 2], world, alpha, self.state.blend);
            return Ok(());
        }
        let ink = if brush.image_properties().is_some() {
            let Some(ink) = self.image_ink(rect, brush)? else {
                return Ok(());
            };
            ink
        } else {
            brush.ink(self.device())?
        };
        // A transformed destination can leave uncovered corners in the
        // isolated layer. COPY and MIN must preserve those destination pixels.
        let geometry = if matches!(self.state.blend, PrimitiveBlend::Copy | PrimitiveBlend::Min) {
            Some(self.device().factory().create_rectangle_geometry(rect)?)
        } else {
            None
        };
        self.push_layer_with(
            &LayerParameters {
                bounds: rect,
                opacity: 1.,
                geometry,
                mask_transform: Matrix::IDENTITY,
                mask_antialias: Antialias::Aliased,
                opacity_brush: None,
            },
            None,
        );
        if self.failure.is_none() {
            self.emit(rect, [0.; 2], world, ink, PrimitiveBlend::SourceOver);
            self.emit(rect, [0.; 2], world, alpha, PrimitiveBlend::DestinationIn);
            self.pop_layer();
        }
        Ok(())
    }
}
