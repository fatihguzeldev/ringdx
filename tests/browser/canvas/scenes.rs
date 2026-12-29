use super::*;
pub type Paint = Box<dyn FnMut(&mut d2::RenderTarget, u32) -> d2::Result<()>>;
pub struct Scene {
    pub target: d2::RenderTarget,
    pub output: d2::Bitmap,
    pub paint: Paint,
    pub source: Rc<Tiles>,
    pub index: u32,
    pub _windows: Vec<dxgi::SwapChain>,
}
#[derive(Default)]
pub struct Tiles {
    pub pixels: Cell<u32>,
}
impl d2::WicSource for Tiles {
    fn description(&self) -> d2::Result<d2::WicDescription> {
        Ok(d2::WicDescription {
            size: [8192; 2],
            format: FORMAT,
            alpha: ALPHA,
        })
    }
    fn copy_pixels(&self, [l, t, r, b]: [u32; 4], stride: u32, data: &mut [u8]) -> d2::Result<()> {
        if l < 2048 || t < 2048 || r > 3072 || b > 3072 {
            return Err(d2::Error::INVALID_ARGUMENT);
        }
        self.pixels.set(self.pixels.get() + (r - l) * (b - t));
        for row in data.chunks_mut(stride as usize).take((b - t) as usize) {
            for px in row.chunks_exact_mut(4).take((r - l) as usize) {
                px.copy_from_slice(&[48, 80, 170, 255]);
            }
        }
        Ok(())
    }
}
pub(super) fn run(id: u16, count: usize) -> d2::Result<dw::GlyphRun> {
    let face = dw::FontFace::from_bytes(
        include_bytes!("../../support/fonts/probe.ttf").as_slice(),
        0,
    )?;
    Ok(dw::GlyphRun {
        face,
        em_size: 16.,
        bidi_level: 0,
        sideways: false,
        glyphs: vec![
            dw::Glyph {
                id,
                advance: 8.,
                ..Default::default()
            };
            count
        ],
    })
}
pub fn prepare(
    d: &d2::Device,
    _output: &d2::Bitmap,
    size: [u32; 2],
    name: &str,
    tiles: Rc<Tiles>,
) -> d2::Result<Paint> {
    use d2::{
        Command, Matrix as M,
        effects::{Input, Kind, Value},
    };
    let green = d.create_solid_color_brush([0., 1., 0., 1.]);
    let path = d.factory().create_rectangle_geometry([0., 0., 2., 2.])?;
    let bounds = [0., 0., size[0] as f32, size[1] as f32];
    Ok(match name {
        "quads-10000" => Box::new(move |t, _| {
            for i in 0..10_000 {
                let x = (i % 100) as f32 * 5.;
                let y = (i / 100) as f32 * 5.;
                t.fill_rectangle([x, y, x + 4., y + 4.], &green);
            }
            Ok(())
        }),
        "glyphs-1000" | "glyphs-10000" | "emoji-5000" | "color-20000" => {
            let colors = name.starts_with("emoji") || name.starts_with("color");
            let n = match name {
                "glyphs-1000" => 1000,
                "glyphs-10000" => 10_000,
                "emoji-5000" => 5000,
                _ => 20_000,
            };
            let group = if name == "color-20000" { 50 } else { 1 };
            let glyphs = run(if colors { 23 } else { 2 }, group)?;
            Box::new(move |t, _| {
                for i in 0..n / group {
                    let pos = [
                        (i * group % 50) as f32 * 8.,
                        13. + (i * group / 50 % 32) as f32 * 15.,
                    ];
                    if colors {
                        t.draw_color_glyph_run(pos, &glyphs, &green, 0);
                    } else {
                        t.draw_glyph_run(pos, &glyphs, &green);
                    }
                }
                Ok(())
            })
        }
        "paths-500" => Box::new(move |t, _| {
            t.set_transform(M::rotate(15., [0.; 2]).then(M::translation([20., 20.])));
            for _ in 0..500 {
                t.fill_geometry(&path, &green);
            }
            Ok(())
        }),
        "layer-4k" => Box::new(move |t, _| {
            t.clear([0.; 4]);
            t.push_layer(bounds, 0.5);
            t.fill_rectangle(bounds, &green);
            t.pop_layer();
            Ok(())
        }),
        "commands-1000" | "commands-100000" | "mixed-list" => {
            let n = if name == "commands-100000" {
                100_000
            } else {
                1000
            };
            let mut commands = d.create_command_list();
            if name == "mixed-list" {
                let text = Rc::new(run(2, 2)?);
                let shape = d.create_filled_geometry_realization(&path, 0.25)?;
                for _ in 0..n / 2 {
                    commands.record(Command::Realization(shape.clone(), green.clone()))?;
                    commands.record(Command::Glyphs([0., 13.], text.clone(), green.clone()))?;
                }
            } else {
                for i in 0..n {
                    let x = (i % 250) as f32 * 2.;
                    let y = (i / 250 % 250) as f32 * 2.;
                    commands.record(Command::Fill(
                        [x, y, x + 2., y + 2.],
                        [0.; 2],
                        green.clone(),
                    ))?;
                }
            }
            commands.close()?;
            Box::new(move |t, _| {
                t.draw_command_list(&commands);
                Ok(())
            })
        }
        "realizations-10000" | "transforms-50000" => {
            let many = name == "realizations-10000";
            let items = (0..if many { 10_000 } else { 1 })
                .map(|_| d.create_filled_geometry_realization(&path, 0.25))
                .collect::<d2::Result<Vec<_>>>()?;
            Box::new(move |t, _| {
                for i in 0..if many { 10_000 } else { 50_000 } {
                    t.set_transform(M::translation([(i % 250 * 2) as f32, (i / 250 * 2) as f32]));
                    t.draw_geometry_realization(&items[i % items.len()], &green);
                }
                Ok(())
            })
        }
        "effects-4k" | "blur-4k" | "blend-4k" => {
            let mut pixels = vec![0; size[0] as usize * size[1] as usize * 4];
            let src = if name == "blend-4k" {
                [128, 64, 32, 255]
            } else {
                [255, 0, 0, 255]
            };
            for pixel in pixels.chunks_exact_mut(4) {
                pixel.copy_from_slice(&src);
            }
            let image =
                d.create_bitmap(size, FORMAT, ALPHA, [96.; 2], Some((&pixels, size[0] * 4)))?;
            if name == "blend-4k" {
                let source = d2::BlendSource::Bitmap(image);
                return Ok(Box::new(move |t, _| {
                    t.clear([0.5, 0.5, 0.5, 1.]);
                    t.blend_image(&source, 0, None, None, NEAREST);
                    Ok(())
                }));
            }
            let saturation = d.create_effect(Kind::Saturation);
            saturation.set_value(0, Value::Float(0.))?;
            saturation.set_input(0, Some(&Input::Bitmap(image)))?;
            let opacity = d.create_effect(Kind::Opacity);
            opacity.set_value(0, Value::Float(0.5))?;
            opacity.set_input(0, Some(&Input::Effect(saturation)))?;
            let graph = if name == "blur-4k" {
                let blur = d.create_effect(Kind::GaussianBlur);
                blur.set_value(0, Value::Float(1.))?;
                blur.set_input(0, Some(&Input::Effect(opacity)))?;
                blur
            } else {
                opacity
            };
            Box::new(move |t, _| {
                t.clear([0.; 4]);
                t.draw_effect(&graph, [0.; 2], None, NEAREST);
                Ok(())
            })
        }
        "sprites" | "sprite-update" => {
            use d2::sprites::{Column, SpriteColumns};
            let update = name == "sprite-update";
            let positions: Vec<_> = (0..100_000)
                .map(|i| {
                    let x = (i % 500) as f32;
                    let y = (i / 500) as f32;
                    [x, y, x + 1., y + 1.]
                })
                .collect();
            let batch = d.create_sprite_batch();
            batch.add_sprites(
                100_000,
                SpriteColumns {
                    destinations: Some(Column::Values(&positions)),
                    ..Default::default()
                },
            )?;
            let sprite = d.create_bitmap([1, 1], FORMAT, ALPHA, [96.; 2], Some((&[255; 4], 4)))?;
            Box::new(move |t, i| {
                if update && i > 0 {
                    batch.set_sprites(
                        50_000,
                        1000,
                        SpriteColumns {
                            colors: Some(Column::Strided {
                                bytes: bytemuck::bytes_of(&[1., (i % 2) as f32, 0., 1f32]),
                                stride: 0,
                            }),
                            ..Default::default()
                        },
                    )?;
                }
                t.draw_sprite_batch(&batch, 0, 100_000, &sprite, NEAREST, true);
                Ok(())
            })
        }
        "mesh-zoom" => {
            use d2::gradient_mesh::{Edge, Patch};
            let mut patch = Patch {
                points: std::array::from_fn(|j| {
                    std::array::from_fn(|i| [i as f32 * 80., j as f32 * 80.])
                }),
                colors: [[0., 1., 0., 1.]; 4],
                edges: [Edge::Antialiased; 4],
            };
            patch.points[0][1][1] = 40.;
            patch.points[1][2][1] = 155.;
            let mesh = d.create_gradient_mesh(&[patch])?;
            Box::new(move |t, i| {
                t.set_transform(
                    M::scale([1. + (i % 12) as f32 / 16.; 2])
                        .then(M::translation([8. + (i % 15) as f32, 8.])),
                );
                t.draw_gradient_mesh(&mesh);
                Ok(())
            })
        }
        "source-8k" => {
            let view = d
                .create_image_source_from_wic(tiles, d2::ImageLoading::OnDemand, None)?
                .view();
            Box::new(move |t, _| {
                t.draw_image_source(&view, [0.; 2], Some([2304., 2304., 2560., 2560.]), NEAREST);
                Ok(())
            })
        }
        "windows-64" => Box::new(|_, _| Ok(())),
        _ => return Err(d2::Error::INVALID_ARGUMENT),
    })
}
