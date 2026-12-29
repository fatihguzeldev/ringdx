//! Pixel and lifetime oracles kept outside measured frames.
use super::*;
use d2::{Matrix, PrimitiveBlend};

pub(super) fn near(
    actual: &[u8],
    expected: &[u8],
    tolerance: u8,
    case: &str,
) -> Result<(), JsValue> {
    if actual.len() != expected.len() {
        return Err(js((case, "length", actual.len(), expected.len())));
    }
    if let Some(index) = actual
        .iter()
        .zip(expected)
        .position(|(x, y)| x.abs_diff(*y) > tolerance)
    {
        let p = index & !3;
        return Err(js((
            case,
            p / 4,
            &actual[p..p + 4],
            &expected[p..p + 4],
            tolerance,
        )));
    }
    Ok(())
}

async fn shifted(
    r: &mut Renderer,
    d: &d2::Device,
    clock: &js_sys::Function,
) -> Result<Vec<f64>, JsValue> {
    r.compact().map_err(js)?;
    let cached = r.statistics().resident_images;
    let mut raw = Vec::new();
    for ([x, y], [a, b]) in [([0, 0], [1, 1]), ([1, 1], [0, 0])] {
        let bytes: Vec<u8> = (0..64).flat_map(|i| [i, i * 2, i * 3, 255]).collect();
        let mut expected = bytes.clone();
        for j in 0..7 {
            let src = ((y + j) * 8 + x) as usize * 4;
            let dest = ((b + j) * 8 + a) as usize * 4;
            expected[dest..dest + 28].copy_from_slice(&bytes[src..src + 28]);
        }
        let src = d
            .create_bitmap([8; 2], FORMAT, ALPHA, [96.; 2], Some((&bytes, 32)))
            .map_err(js)?;
        let lease = src.clone();
        let dst = d
            .create_readback_bitmap([8; 2], FORMAT, ALPHA, [96.; 2])
            .map_err(js)?;
        let reads = r.statistics().readbacks;
        src.copy_from_bitmap(r, [a, b], &lease, [x, y, x + 7, y + 7])
            .map_err(js)?;
        drop(src);
        let pending = r.statistics().resident_images;
        if r.statistics().readbacks != reads || pending != cached + 2 {
            return Err(js(("staged copy", cached, pending)));
        }
        r.wait().await.map_err(js)?;
        r.compact().map_err(js)?;
        let retained = r.statistics().resident_images;
        dst.copy_from_bitmap(r, [0, 0], &lease, [0, 0, 8, 8])
            .map_err(js)?;
        drop(lease);
        r.compact().map_err(js)?;
        let after = r.statistics().resident_images;
        if retained != cached + 1 || after != cached + 1 {
            return Err(js(("retirement", cached, pending, retained, after)));
        }
        raw.extend([pending as f64, retained as f64, after as f64]);
        for i in 0..3 {
            let start = time(clock);
            let lock = dst.map_read(r).await.map_err(js)?;
            let elapsed = time(clock) - start;
            lock.read(|actual| near(actual, &expected, 0, "alias snapshot"))
                .map_err(js)??;
            lock.unmap();
            raw.push(elapsed);
            if r.statistics().readbacks != reads + 1 {
                return Err(js(("redundant readback", i)));
            }
        }
        drop(dst);
        r.compact().map_err(js)?;
        if r.statistics().resident_images != cached {
            return Err(js("leaked readback"));
        }
    }
    Ok(raw)
}

async fn compositing(r: &mut Renderer, d: &d2::Device) -> Result<Vec<f64>, JsValue> {
    let output = bitmap(d, [32; 2]).map_err(js)?;
    let mut t = d.create_render_target(&output).map_err(js)?;
    let green = d.create_solid_color_brush([0., 1., 0., 1.]);
    let red = d.create_solid_color_brush([1., 0., 0., 0.5]);
    let blue = d.create_solid_color_brush([0., 0., 1., 0.75]);
    let path = d.factory().create_path_geometry();
    let mut sink = path.open().map_err(js)?;
    sink.set_fill_mode(d2::geometry::FillMode::Winding);
    for _ in 0..2 {
        sink.begin_figure([1.25, 1.125], true);
        for p in [[27.5, 1.125], [27.5, 19.5], [1.25, 19.5]] {
            sink.add_line(p);
        }
        sink.end_figure(true);
    }
    sink.close().map_err(js)?;
    let mut first = Vec::new();
    for split in [false, true] {
        t.begin_draw();
        t.clear([0.; 4]);
        t.fill_geometry(&path, &red);
        if split {
            t.flush(r).map_err(js)?;
        }
        t.push_axis_aligned_clip([3.5, 3.5, 28., 29.], d2::Antialias::PerPrimitive);
        for i in 0..12 {
            let x = 4.125 + i as f32;
            t.fill_rectangle(
                [x, 5.5, x + 9.75, 26.25],
                if i & 1 == 0 { &red } else { &blue },
            );
            if split {
                t.flush(r).map_err(js)?;
            }
        }
        t.pop_axis_aligned_clip();
        t.end_draw(r).map_err(js)?;
        let pixels = output.read_pixels(r).await.map_err(js)?;
        // At (1,1), six columns by seven rows, with both winding contours
        // covering the exact same 42 samples. Apply the 0.5 opacity once.
        near(&pixels[132..136], &[84, 0, 0, 84], 1, "fringe")?;
        if split {
            near(&pixels, &first, 0, "batching")?;
        }
        first = pixels;
    }
    let mut raw = vec![first[132] as f64];
    for (mode, expected) in [
        (PrimitiveBlend::Min, [128, 191, 128, 255]),
        (PrimitiveBlend::Add, [239, 255, 223, 255]),
    ] {
        t.begin_draw();
        t.clear([239. / 255., 191. / 255., 223. / 255., 1.]);
        t.set_primitive_blend(mode);
        t.fill_rectangle([2.5, 1., 6., 5.], &green);
        t.end_draw(r).map_err(js)?;
        let pixel = read_pixel(r, d, &output, [2, 2]).await?;
        near(&pixel, &expected, 1, "partial blend")?;
        raw.extend(pixel.map(f64::from));
    }
    Ok(raw)
}

async fn text(r: &mut Renderer, d: &d2::Device) -> Result<Vec<f64>, JsValue> {
    let white = d.create_solid_color_brush([1.; 4]);
    let mut run = scenes::run(2, 1).map_err(js)?;
    let mut rgb = Vec::new();
    let mut raw = Vec::new();
    for (alpha, geometry, angle) in [
        (d2::AlphaMode::Ignore, 1, 0.),
        (d2::AlphaMode::Ignore, 2, 0.),
        (ALPHA, 1, 0.),
        (d2::AlphaMode::Ignore, 1, 8.),
    ] {
        let output = d
            .create_bitmap([32; 2], FORMAT, alpha, [96.; 2], None)
            .map_err(js)?;
        let mut t = d.create_render_target(&output).map_err(js)?;
        t.begin_draw();
        t.clear([0., 0., 0., 1.]);
        t.set_transform(Matrix::rotate(angle, [12.; 2]));
        t.set_text_rendering_params(Some(dw::RenderingParams {
            pixel_geometry: geometry,
            ..Default::default()
        }));
        t.set_text_antialias_mode(d2::TextAntialias::ClearType);
        t.draw_glyph_run([4.25, 18.], &run, &white);
        t.end_draw(r).map_err(js)?;
        let mut pixels = output.read_pixels(r).await.map_err(js)?;
        let colored = pixels
            .chunks_exact(4)
            .filter(|c| c[0] != c[1] || c[1] != c[2])
            .count();
        if !pixels.chunks_exact(4).any(|c| c[0] != 0)
            || (colored != 0) != (angle == 0. && alpha != ALPHA)
        {
            return Err(js(("subpixel", alpha, geometry, angle, colored)));
        }
        raw.push(colored as f64);
        if geometry == 2 {
            for p in pixels.chunks_exact_mut(4) {
                p.swap(0, 2);
            }
            near(&pixels, &rgb, 0, "BGR")?;
        }
        rgb = pixels;
    }
    run.glyphs.insert(
        0,
        dw::Glyph {
            id: 23,
            advance: 14.,
            ..Default::default()
        },
    );
    let output = bitmap(d, [32; 2]).map_err(js)?;
    let mut t = d.create_render_target(&output).map_err(js)?;
    for (palette, expected) in [(0, [255, 0, 0, 255]), (1, [0, 255, 0, 255])] {
        t.begin_draw();
        t.clear([0.; 4]);
        t.draw_color_glyph_run([0., 13.], &run, &white, palette);
        t.end_draw(r).map_err(js)?;
        let pixels = output.read_pixels(r).await.map_err(js)?;
        near(&pixels[772..776], &expected, 1, "palette")?;
        if !pixels
            .chunks_exact(4)
            .enumerate()
            .any(|(i, c)| i % 32 >= 14 && c == [255; 4])
        {
            return Err(js("missing monochrome fallback"));
        }
    }
    t.begin_draw();
    t.draw_color_glyph_run([0., 13.], &run, &white, 2);
    if !matches!(t.end_draw(r),Err(e) if e.error==d2::Error::from(dw::Error::NO_COLOR)) {
        return Err(js("invalid palette"));
    }
    // The selected face has COLR outlines only. Explicit SVG and strike
    // requests must fail, including PNG, despite the available COLR fallback.
    use dw::GlyphImageFormat as Format;
    for format in [
        Format::Svg,
        Format::Png,
        Format::Jpeg,
        Format::Tiff,
        Format::PremultipliedBgra,
    ] {
        t.begin_draw();
        if format == Format::Svg {
            t.draw_svg_glyph_run([0., 13.], &run, &d.create_svg_glyph_style(), 0);
        } else {
            t.draw_color_bitmap_glyph_run([0., 13.], &run, format, false);
        }
        if !matches!(t.end_draw(r),Err(e) if e.error==d2::Error::from(dw::Error::NO_COLOR)) {
            return Err(js(("unexpected format fallback", format)));
        }
    }
    Ok(raw)
}

#[wasm_bindgen]
impl Probe {
    pub async fn canvas_checks(&mut self, clock: &js_sys::Function) -> Result<Vec<f64>, JsValue> {
        self.scene = None;
        let r = &mut self.renderer;
        let d = &self.d;
        let mut raw = shifted(r, d, clock).await?;
        raw.extend(compositing(r, d).await?);
        raw.extend(text(r, d).await?);
        artistic(r, d).await?;
        Ok(raw)
    }
}

// Reference values for an opaque backdrop (64,128,192) and foreground
// (192,96,64), in D2D1_BLEND_MODE order. Both have the same saturation.
const INTERIOR: [[u8; 3]; 26] = [
    [48, 48, 48],
    [208, 176, 208],
    [64, 96, 64],
    [192, 128, 192],
    [192, 96, 64],
    [1, 0, 4],
    [1, 0, 1],
    [64, 128, 192],
    [192, 96, 64],
    [255, 205, 255],
    [255, 224, 255],
    [96, 97, 161],
    [96, 112, 168],
    [161, 96, 96],
    [130, 86, 129],
    [193, 65, 65],
    [129, 128, 128],
    [255, 0, 255],
    [128, 32, 128],
    [160, 128, 160],
    [187, 91, 59],
    [64, 128, 192],
    [187, 91, 59],
    [69, 133, 197],
    [0, 32, 128],
    [85, 255, 255],
];

async fn artistic(r: &mut Renderer, d: &d2::Device) -> Result<(), JsValue> {
    let source = d2::BlendSource::Bitmap(
        d.create_bitmap(
            [2; 2],
            FORMAT,
            ALPHA,
            [96.; 2],
            Some((&[192, 96, 64, 255].repeat(4), 8)),
        )
        .map_err(js)?,
    );
    let output = bitmap(d, [5, 4]).map_err(js)?;
    let mut t = d.create_render_target(&output).map_err(js)?;
    let bg = [64, 128, 192, 255];
    for (mode, [red, g, b]) in INTERIOR.into_iter().enumerate() {
        t.begin_draw();
        t.clear(bg.map(|v| v as f32 / 255.));
        t.blend_image(&source, mode as u32, Some([1.5, 1.]), None, NEAREST);
        t.end_draw(r).map_err(js)?;
        let pixels = output.read_pixels(r).await.map_err(js)?;
        let expected = [red, g, b, 255];
        for (i, p) in pixels.chunks_exact(4).enumerate() {
            let (x, y) = (i % 5, i / 5);
            let reference = if y == 0 || y == 3 || x == 0 || x == 4 {
                bg
            } else if x == 2 {
                expected
            } else if mode == 4 {
                // At a dissolve edge the binary threshold can only
                // preserve the backdrop or choose the foreground.
                if p[0] > 128 { expected } else { bg }
            } else {
                std::array::from_fn(|k| bg[k].midpoint(expected[k]))
            };
            if p.iter().zip(reference).any(|(a, b)| a.abs_diff(b) > 2) {
                return Err(js(("BlendImage", mode, x, y, p, reference)));
            }
        }
    }
    Ok(())
}
