use super::*;
use dw::GlyphImageFormat as Format;

fn format(value: u32) -> Result<Format> {
    match value {
        16 => Ok(Format::Png),
        32 => Ok(Format::Jpeg),
        64 => Ok(Format::Tiff),
        128 => Ok(Format::PremultipliedBgra),
        _ => Err(Error::INVALID_ARGUMENT),
    }
}

impl Process {
    pub(super) fn draw_bitmap_run(
        &self,
        host: &impl Host,
        ctx: &mut d2::RenderTarget,
        a: Arguments<'_>,
    ) -> Result<u64> {
        let Ok(format) = format(a.u32(0)) else {
            ctx.fail(d2::Error::INVALID_ARGUMENT);
            return Ok(0);
        };
        if a.u32(3) > 2 || a.u32(4) > 1 {
            ctx.fail(d2::Error::INVALID_ARGUMENT);
            return Ok(0);
        }
        let (run, _) = self.glyph_run(host, a[2])?;
        ctx.draw_color_bitmap_glyph_run(point(a[1]), &run, format, a.u32(4) == 0);
        Ok(0)
    }

    pub(super) fn glyph_image(
        &mut self,
        host: &mut impl Host,
        target: &Target,
        a: Arguments<'_>,
    ) -> Result<u64> {
        memory::validate_output_pair(host, (a[9], 24), (a[10], memory::pointer_bytes(host)))?;
        let (face, _) = self.font_face(host, a[2])?;
        let world = if a[6] == 0 {
            Matrix::IDENTITY
        } else {
            Matrix(floats(host, a[6])?)
        };
        let orientation = if a.u32(5) != 0 {
            Matrix([0., -1., 1., 0., 0., 0.])
        } else {
            Matrix::IDENTITY
        };
        let placement = orientation
            .then(Matrix::translation(point(a[1])))
            .then(world);
        let (bitmap, transform) = target.context.color_bitmap_glyph_image(
            &face,
            a.u32(4) as u16,
            f32::from_bits(a.u32(3)),
            placement,
            [f32::from_bits(a.u32(7)), f32::from_bits(a.u32(8))],
            format(a.u32(0))?,
        )?;
        let image = Canvas::Bitmap {
            factory: target.device.factory()?.clone(),
            bitmap,
        };
        let reference = self.export(Object::Canvas(Rc::new(image)), I::D2dImage)?;
        self.publish(
            host,
            &[
                Write {
                    address: a[9],
                    value: Value::Bytes(transform.0.map(f32::to_le_bytes).as_flattened()),
                },
                Write {
                    address: a[10],
                    value: Value::Interface(Some(reference)),
                },
            ],
        )?;
        Ok(0)
    }
}
