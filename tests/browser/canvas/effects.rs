use super::checks::near;
use super::*;
use d2::effects::{CACHED, Effect, Input, Kind, PRECISION, Value};

fn graph(d: &d2::Device, kind: Kind, input: Input) -> Result<Effect, JsValue> {
    let effect = d.create_effect(kind);
    effect.set_input(0, Some(&input)).map_err(js)?;
    Ok(effect)
}
async fn draw(
    r: &mut Renderer,
    d: &d2::Device,
    e: &Effect,
    crop: bool,
) -> Result<(Vec<u8>, u64), JsValue> {
    let output = bitmap(d, [16; 2]).map_err(js)?;
    let mut t = d.create_render_target(&output).map_err(js)?;
    let passes = r.statistics().render_passes;
    t.begin_draw();
    t.clear([0.; 4]);
    if crop {
        t.push_axis_aligned_clip([5., 6., 10., 11.], d2::Antialias::Aliased);
    }
    t.draw_effect(e, [0.; 2], None, NEAREST);
    if crop {
        t.pop_axis_aligned_clip();
    }
    t.end_draw(r).map_err(js)?;
    let pixels = output.read_pixels(r).await.map_err(js)?;
    Ok((pixels, r.statistics().render_passes - passes))
}
fn solid(d: &d2::Device, value: [u8; 4]) -> Result<Input, JsValue> {
    d.create_bitmap([1; 2], FORMAT, ALPHA, [96.; 2], Some((&value, 4)))
        .map(Input::Bitmap)
        .map_err(js)
}
async fn filters(r: &mut Renderer, d: &d2::Device) -> Result<Vec<f64>, JsValue> {
    let mut values = vec![0; 16 * 16 * 4];
    values[528..532].copy_from_slice(&[240, 128, 64, 255]);
    let source = d
        .create_bitmap([16; 2], FORMAT, ALPHA, [96.; 2], Some((&values, 64)))
        .map_err(js)?;
    let kernel = graph(d, Kind::ConvolveMatrix, Input::Bitmap(source.clone()))?;
    kernel
        .set_value(
            4,
            Value::Blob(Rc::from([0., 0., 0., 0.25, 0.5, 0.25, 0., 0., 0.])),
        )
        .map_err(js)?;
    let blur = graph(d, Kind::GaussianBlur, Input::Effect(kernel.clone()))?;
    blur.set_value(0, Value::Float(1.)).map_err(js)?;
    let saturation = graph(d, Kind::Saturation, Input::Bitmap(source))?;
    saturation.set_value(0, Value::Float(0.4)).map_err(js)?;
    let opacity = graph(d, Kind::Opacity, Input::Effect(saturation.clone()))?;
    opacity.set_value(0, Value::Float(0.75)).map_err(js)?;
    let icc = moxcms::ColorProfile::new_srgb().encode().map_err(js)?;
    let convert = graph(d, Kind::ColorManagement, solid(d, [64, 32, 96, 128])?)?;
    let srgb = d
        .create_color_context(d2::ColorSpace::Custom, &icc)
        .map_err(js)?;
    let linear = d
        .create_color_context(d2::ColorSpace::ScRgb, &[])
        .map_err(js)?;
    for (index, ctx) in [(0, srgb), (2, linear)] {
        convert
            .set_value(index, Value::ColorContext(Some(ctx)))
            .map_err(js)?;
    }
    let mut summary = Vec::new();
    for precision in [0, 1, 4] {
        for e in [&kernel, &blur, &opacity, &convert] {
            e.set_value(PRECISION, Value::Enum(precision)).map_err(js)?;
        }
        let (line, _) = draw(r, d, &kernel, false).await?;
        near(
            &line[524..536],
            &[60, 32, 16, 64, 120, 64, 32, 128, 60, 32, 16, 64],
            1,
            "three-tap",
        )?;
        let (full, _) = draw(r, d, &blur, false).await?;
        let (clipped, _) = draw(r, d, &blur, true).await?;
        if clipped[532] == 0 {
            return Err(js("halo vanished"));
        }
        for i in 0..256 {
            let p = i * 4;
            let inside = (5..10).contains(&(i % 16)) && (6..11).contains(&(i / 16));
            near(
                &clipped[p..p + 4],
                if inside { &full[p..p + 4] } else { &[0; 4] },
                0,
                "blur halo",
            )?;
        }
        saturation
            .set_value(CACHED, Value::Bool(false))
            .map_err(js)?;
        let (fused, a) = draw(r, d, &opacity, false).await?;
        saturation
            .set_value(CACHED, Value::Bool(true))
            .map_err(js)?;
        let (separate, b) = draw(r, d, &opacity, false).await?;
        if a >= b || fused[531] != 191 {
            return Err(js(("fusion", a, b, &fused[528..532])));
        }
        near(&fused, &separate, 1, "fusion")?;
        for quality in 0..3 {
            convert.set_value(5, Value::Enum(quality)).map_err(js)?;
            let (pixels, _) = draw(r, d, &convert, false).await?;
            // Half-transparent straight sRGB (1/2, 1/4, 3/4) linearized,
            // then premultiplied by the original alpha.
            near(&pixels[..4], &[27, 7, 67, 128], 1, "ICC linear")?;
        }
        summary.extend([precision as f64, a as f64, b as f64, clipped[532] as f64]);
    }
    Ok(summary)
}
async fn contexts(r: &mut Renderer, d: &d2::Device) -> Result<Vec<f64>, JsValue> {
    let input = solid(d, [48, 48, 48, 128])?;
    let effect = graph(d, Kind::ColorManagement, input)?;
    effect.set_value(5, Value::Enum(2)).map_err(js)?;
    let mut result = Vec::new();
    for code in 0..=25 {
        let ctx = d.create_dxgi_color_context(code);
        if !matches!(code, 0 | 1 | 2 | 3 | 12 | 14 | 17 | 20 | 21 | 25) {
            if !matches!(ctx, Err(d2::Error::INVALID_ARGUMENT)) {
                return Err(js(("unexpected context", code)));
            }
            continue;
        }
        let ctx = ctx.map_err(js)?;
        for index in [0, 2] {
            effect
                .set_value(index, Value::ColorContext(Some(ctx.clone())))
                .map_err(js)?;
        }
        for alpha in [1, 2] {
            effect.set_value(4, Value::Enum(alpha)).map_err(js)?;
            let (pixel, _) = draw(r, d, &effect, false).await?;
            near(&pixel[..4], &[48, 48, 48, 128], 1, "DXGI roundtrip")?;
            result.push(pixel[0] as f64);
        }
    }
    Ok(result)
}
async fn table(r: &mut Renderer, d: &d2::Device) -> Result<Vec<f64>, JsValue> {
    let mut samples = Vec::new();
    // D2D1 LookupTable3D stores B in adjacent entries.
    for red in 0..=1 {
        for g in 0..=1 {
            for b in 0..=1 {
                samples.extend([red * g * 255, g * b * 255, b * red * 255, 255]);
            }
        }
    }
    let lut = d
        .create_lookup_table_3d(1, [2; 3], &samples, [8, 16])
        .map_err(js)?;
    let effect = graph(d, Kind::LookupTable3D, solid(d, [64, 128, 96, 255])?)?;
    effect
        .set_value(0, Value::LookupTable3D(Some(lut)))
        .map_err(js)?;
    let (pixels, _) = draw(r, d, &effect, false).await?;
    // The trilinear interpolant of each product equals the product itself.
    near(&pixels[..4], &[32, 48, 24, 255], 1, "trilinear LUT")?;
    Ok(pixels[..4].iter().copied().map(f64::from).collect())
}

#[wasm_bindgen]
impl Probe {
    pub async fn verify_effects(&mut self) -> Result<Vec<f64>, JsValue> {
        let r = &mut self.renderer;
        let mut result = filters(r, &self.d).await?;
        result.extend(contexts(r, &self.d).await?);
        result.extend(table(r, &self.d).await?);
        Ok(result)
    }
}
