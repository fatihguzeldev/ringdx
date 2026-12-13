use super::*;

impl Process {
    fn brush_bitmap(&self, host: &impl Host, address: u64) -> Result<Option<Bitmap>> {
        if address == 0 {
            return Ok(None);
        }
        let object = self.canvas_value(host, address, I::D2dBitmap)?;
        Ok(Some(object.drawable_bitmap()?.clone()))
    }

    pub(super) fn create_bitmap_brush(
        &mut self,
        host: &mut impl Host,
        target: &Target,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        let bitmap = self.brush_bitmap(host, a[0])?;
        let [x, y, mode] = if a[1] == 0 {
            [0, 0, 1]
        } else {
            words(host, a[1])?
        };
        if slot == 7 {
            interpolation(mode)?;
        }
        let brush = target
            .context
            .device()
            .create_bitmap_brush(bitmap.as_ref(), [x, y], mode)?;
        brush_properties(host, a[2], &brush)?;
        self.canvas_output(
            host,
            a[3],
            Canvas::Brush {
                factory: target.device.factory()?.clone(),
                brush,
            },
        )
    }

    pub(super) fn bitmap_brush_call(
        &mut self,
        host: &mut impl Host,
        factory: &Rc<Canvas>,
        brush: &Brush,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        let mut props = brush.image_properties().ok_or(Error::INVALID_ARGUMENT)?;
        match slot {
            8 | 9 => props.extend[(slot - 8) as usize] = a.u32(0),
            10 | 16 => {
                if slot == 10 {
                    interpolation(a.u32(0))?;
                }
                props.interpolation = a.u32(0);
            }
            11 => {
                let input = self
                    .brush_bitmap(host, a[0])?
                    .map(d2::effects::Input::Bitmap);
                brush.set_image(input)?;
                return Ok(0);
            }
            12 | 13 => return Ok(props.extend[(slot - 12) as usize].into()),
            14 => return Ok(props.interpolation.min(1).into()),
            15 => {
                let image = match brush.image() {
                    Some(d2::effects::Input::Bitmap(bitmap)) => {
                        Some(Object::Canvas(Rc::new(Canvas::Bitmap {
                            factory: factory.clone(),
                            bitmap,
                        })))
                    }
                    _ => None,
                };
                return self.output_optional(host, a[0], image, I::D2dBitmap);
            }
            17 => return Ok(props.interpolation.into()),
            _ => return Err(NOT_IMPLEMENTED),
        }
        brush.set_image_properties(props)?;
        Ok(0)
    }
}
