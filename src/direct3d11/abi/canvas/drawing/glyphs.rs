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
    pub(super) fn paint_run(
        &self,
        host: &impl Host,
        ctx: &mut d2::RenderTarget,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        let rich = slot == 122;
        let palette = if rich { 5 } else { 3 };
        if a.u32(palette + 1) > 2 || rich && a.u32(7) > 1 {
            ctx.fail(d2::Error::INVALID_ARGUMENT);
            return Ok(0);
        }
        let (run, _) = self.glyph_run(host, a[1])?;
        if !rich
            && run.face.paint_feature_level(dw::paint::COLR_PAINT_TREE)
                == dw::paint::FeatureLevel::None
        {
            return Ok(0);
        }
        let fill = a[if rich { 3 } else { 2 }];
        let brush = if fill == 0 {
            ctx.device().create_solid_color_brush([0.; 4])
        } else {
            self.brush(host, fill)?
        };
        let style = if rich && a[4] != 0 {
            Some(self.svg_style(host, ctx.device(), a[4])?)
        } else {
            None
        };
        ctx.draw_styled_color_glyph_run(
            point(a[0]),
            &run,
            &brush,
            a.u32(palette),
            style.as_ref(),
            rich && a.u32(7) == 0,
        );
        Ok(0)
    }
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

    pub(super) fn svg_style(
        &self,
        host: &impl Host,
        device: &d2::Device,
        address: u64,
    ) -> Result<d2::SvgGlyphStyle> {
        if address == 0 {
            return Ok(device.create_svg_glyph_style());
        }
        let value = self.canvas_value(host, address, I::D2dSvgGlyphStyle)?;
        let Canvas::SvgStyle { style, .. } = value.as_ref() else {
            return Err(Error::INVALID_ARGUMENT);
        };
        let style = style.borrow();
        if !device.same_object(style.device()) {
            return Err(d2::Error::WRONG_RESOURCE_DOMAIN.into());
        }
        Ok(style.clone())
    }

    fn resolved_style(
        &self,
        host: &impl Host,
        device: &d2::Device,
        fill: u64,
        address: u64,
    ) -> Result<d2::SvgGlyphStyle> {
        let mut style = self.svg_style(host, device, address)?;
        if fill != 0 && style.fill().is_none() {
            style.set_fill(Some(&self.brush(host, fill)?))?;
        }
        Ok(style)
    }

    pub(super) fn draw_svg_run(
        &self,
        host: &impl Host,
        ctx: &mut d2::RenderTarget,
        a: Arguments<'_>,
    ) -> Result<u64> {
        if a.u32(5) > 2 {
            ctx.fail(d2::Error::INVALID_ARGUMENT);
            return Ok(0);
        }
        let (run, _) = self.glyph_run(host, a[1])?;
        let style = self.resolved_style(host, ctx.device(), a[2], a[3])?;
        ctx.draw_svg_glyph_run(point(a[0]), &run, &style, a.u32(4));
        Ok(0)
    }

    pub(super) fn glyph_image(
        &mut self,
        host: &mut impl Host,
        target: &Target,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        memory::validate_output_pair(host, (a[9], 24), (a[10], memory::pointer_bytes(host)))?;
        let i = usize::from(slot == 113);
        let (face, _) = self.font_face(host, a[i + 1])?;
        let em = f32::from_bits(a.u32(i + 2));
        let glyph = a.u32(i + 3) as u16;
        let world = if a[i + 5] == 0 {
            Matrix::IDENTITY
        } else {
            Matrix(floats(host, a[i + 5])?)
        };
        let orientation = if a.u32(i + 4) != 0 {
            Matrix([0., -1., 1., 0., 0., 0.])
        } else {
            Matrix::IDENTITY
        };
        let placement = orientation
            .then(Matrix::translation(point(a[i])))
            .then(world);
        let factory = target.device.factory()?.clone();
        let (image, transform) = if slot == 113 {
            let (bitmap, transform) = target.context.color_bitmap_glyph_image(
                &face,
                glyph,
                em,
                placement,
                [f32::from_bits(a.u32(7)), f32::from_bits(a.u32(8))],
                format(a.u32(0))?,
            )?;
            (Canvas::Bitmap { factory, bitmap }, transform)
        } else {
            let style = self.resolved_style(host, target.context.device(), a[6], a[7])?;
            let (list, transform) = target
                .context
                .styled_svg_glyph_image(&face, glyph, em, placement, &style, a.u32(8))?
                .ok_or(dw::Error::NO_COLOR)?;
            (Canvas::Commands { factory, list }, transform)
        };
        let interface = image.primary();
        let reference = self.export(Object::Canvas(Rc::new(image)), interface)?;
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

impl Process {
    pub(super) fn draw_text(
        &self,
        host: &impl Host,
        ctx: &mut d2::RenderTarget,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        let existing = matches!(slot, 28 | 110);
        let rich = matches!(slot, 109 | 110);
        let brush_index = if existing { 2 } else { 4 };
        let options = brush_index + if rich { 3 } else { 1 };
        let flags = a.u32(options);
        if flags & !15 != 0 || !existing && a.u32(options + 1) > 2 {
            ctx.fail(d2::Error::INVALID_ARGUMENT);
            return Ok(0);
        }
        let brush = if rich && a[brush_index] == 0 {
            ctx.device().create_solid_color_brush([0.; 4])
        } else {
            self.brush(host, a[brush_index])?
        };
        let style = rich
            .then(|| self.svg_style(host, ctx.device(), a[brush_index + 1]))
            .transpose()?;
        let palette = (flags & 4 != 0).then(|| if rich { a.u32(brush_index + 2) } else { 0 });
        let (origin, layout, source) = if existing {
            let object = self.canvas_value(host, a[1], I::WriteTextLayout)?;
            object.refresh_layout()?;
            let Canvas::Layout(layout, _) = object.as_ref() else {
                return Err(Error::INVALID_ARGUMENT);
            };
            (point(a[0]), layout.borrow().clone(), object.clone())
        } else {
            let text = layout::utf16(host, a[0], a.u32(1))?;
            let source = self.canvas_value(host, a[2], I::WriteTextFormat)?;
            let mut format = source.format()?;
            let [l, t, r, b] = floats(host, a[3])?;
            let factory = self
                .canvas
                .fonts
                .create_factory(dw::FactoryType::Shared, &dw::FACTORY_IID)?;
            let transform = ctx.state().transform.0[..4].try_into().unwrap();
            let pixels_per_dip = if ctx.state().units == d2::UnitMode::Pixels {
                1.
            } else {
                ctx.dpi()[1] / 96.
            };
            format.measuring_mode = match a.u32(options + 1) {
                1 => dw::MeasuringMode::GdiClassic {
                    transform,
                    pixels_per_dip,
                },
                2 => dw::MeasuringMode::GdiNatural {
                    transform,
                    pixels_per_dip,
                },
                _ => dw::MeasuringMode::Natural,
            };
            let layout = factory.text_layout(&text, &format, r - l, b - t)?;
            ([l, t], Rc::new(layout), source)
        };
        if flags & 2 != 0 {
            let [x, y] = origin;
            let [w, h] = layout.bounds();
            ctx.push_axis_aligned_clip([x, y, x + w, y + h], Antialias::Aliased);
        }
        ctx.draw_text_layout_with(
            origin,
            &layout,
            &brush,
            &mut layout::Paint {
                process: self,
                objects: &source.objects().borrow(),
                default: &brush,
                palette,
                style,
                flags,
            },
        );
        if flags & 2 != 0 {
            ctx.pop_axis_aligned_clip();
        }
        Ok(0)
    }
}
