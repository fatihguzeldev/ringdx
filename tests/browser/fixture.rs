#[cfg(target_arch = "wasm32")]
mod browser {
    use ringdx::{
        direct3d as d3d, directdraw as dd,
        graphics::{Clear, Image, PixelFormat, Rect, Renderer as _},
        webgpu::Renderer,
    };
    use wasm_bindgen::prelude::*;

    include!("checks.rs");

    fn js(e: impl std::fmt::Debug) -> JsValue {
        JsValue::from_str(&format!("{e:?}"))
    }

    #[wasm_bindgen]
    pub struct Probe {
        renderer: Renderer,
        device: d3d::Device,
        target: dd::Surface,
        texture: Image,
        meshes: Vec<Vec<u8>>,
    }

    #[wasm_bindgen]
    pub async fn setup(canvas: web_sys::HtmlCanvasElement) -> Result<Probe, JsValue> {
        let renderer = Renderer::new(Some(canvas)).await.map_err(js)?;
        let dd = dd::DirectDraw::new(dd::Version::V7);
        dd.set_cooperative_level(dd::CooperativeLevel::Normal { window: None })
            .map_err(js)?;
        let target = dd
            .create_surface(dd::SurfaceDesc::render_target(
                64,
                64,
                PixelFormat::Argb8888,
            ))
            .map_err(js)?;
        let texture = dd
            .create_surface(dd::SurfaceDesc::texture(1, 1, PixelFormat::Argb8888))
            .map_err(js)?;
        let tex = texture.texture_image().map_err(js)?;
        tex.try_write(|b| b.fill(255)).map_err(js)?;
        let mut device = d3d::Device::new(d3d::Version::V7, target.clone()).map_err(js)?;
        device.set_render_state(22, 1).map_err(js)?;
        device.set_texture(0, Some(&texture)).map_err(js)?;
        let meshes = (0..100)
            .map(|i| {
                let x = (i % 10 * 6) as f32;
                let y = (i / 10 * 6) as f32;
                let mut bytes = Vec::new();
                for (sx, sy) in [(x, y), (x + 4., y), (x, y + 4.)] {
                    for word in [
                        sx.to_bits(),
                        sy.to_bits(),
                        0.5f32.to_bits(),
                        1f32.to_bits(),
                        0xffff00ff,
                        0,
                        0,
                    ] {
                        bytes.extend_from_slice(&word.to_le_bytes());
                    }
                }
                bytes
            })
            .collect();
        Ok(Probe {
            renderer,
            device,
            target,
            texture: tex,
            meshes,
        })
    }
    #[wasm_bindgen]
    impl Probe {
        pub fn frame(&mut self, ordered: bool) -> Result<(), JsValue> {
            if ordered {
                self.texture.try_write(|b| b.fill(255)).map_err(js)?;
            }
            self.device.begin_scene().map_err(js)?;
            self.device
                .clear(&mut self.renderer, &[], Some(0xff000000), None, None)
                .map_err(js)?;
            for (i, mesh) in self.meshes.iter().enumerate() {
                if ordered && i == 50 {
                    self.texture
                        .try_write(|b| b.copy_from_slice(&[255, 255, 0, 255]))
                        .map_err(js)?;
                    self.device.set_render_state(27, 1).map_err(js)?;
                }
                self.device
                    .draw_primitive(
                        &mut self.renderer,
                        d3d::Primitive::Triangles,
                        0x144,
                        mesh,
                        3,
                        None,
                    )
                    .map_err(js)?;
            }
            if ordered {
                self.device.set_render_state(27, 0).map_err(js)?;
            }
            self.device.end_scene().map_err(js)
        }
        pub fn submit(&mut self) -> Result<(), JsValue> {
            self.renderer.flush().map_err(js)
        }
        pub async fn wait(&mut self) -> Result<(), JsValue> {
            self.renderer.wait().await.map_err(js)
        }
        pub fn present(&mut self) -> Result<(), JsValue> {
            self.renderer
                .present(&self.target.render_image().map_err(js)?)
                .map_err(js)
        }
        pub async fn pixels(&mut self) -> Result<Vec<u8>, JsValue> {
            let img = self.target.render_image().map_err(js)?;
            self.renderer.readback(&img).await.map_err(js)?;
            self.target
                .read_image()
                .map_err(js)?
                .try_read(|b| b.to_owned())
                .map_err(js)
        }
        pub fn stats(&self) -> Vec<u32> {
            let s = self.renderer.statistics();
            vec![
                s.batches as u32,
                s.draws as u32,
                s.texture_uploads as u32,
                s.readbacks as u32,
                s.geometry_bytes_uploaded as u32,
            ]
        }
        pub async fn verify_stencil(&mut self) -> Result<(), JsValue> {
            let dd = self.target.creator();
            let target = dd
                .create_surface(dd::SurfaceDesc::render_target(6, 6, PixelFormat::Argb8888))
                .map_err(js)?;
            let depth = dd
                .create_surface(dd::SurfaceDesc::depth(6, 6, PixelFormat::Z24S8))
                .map_err(js)?;
            target.attach_depth(&depth).map_err(js)?;
            let mut device = d3d::Device::new(d3d::Version::V7, target.clone()).map_err(js)?;
            for (key, value) in [(22, 1), (52, 1), (55, 3), (56, 8), (57, 0x2a)] {
                device.set_render_state(key, value).map_err(js)?;
            }
            device.begin_scene().map_err(js)?;
            device
                .clear(
                    &mut self.renderer,
                    &[],
                    Some(0xff000000),
                    Some(1.0),
                    Some(0),
                )
                .map_err(js)?;
            for (i, color) in [0xffff0000u32, 0xff00ff00, 0xff0000ff]
                .into_iter()
                .enumerate()
            {
                if i == 1 {
                    device.set_render_state(55, 1).map_err(js)?;
                    device.set_render_state(56, 3).map_err(js)?;
                }
                if i == 2 {
                    device.set_render_state(57, 0).map_err(js)?;
                }
                let mut mesh = Vec::new();
                for (x, y) in [(0f32, 0f32), (5., 0.), (0., 5.)] {
                    for n in [x, y, 0.5, 1.] {
                        mesh.extend(n.to_le_bytes());
                    }
                    mesh.extend(color.to_le_bytes());
                }
                device
                    .draw_primitive(
                        &mut self.renderer,
                        d3d::Primitive::Triangles,
                        0x44,
                        &mesh,
                        3,
                        None,
                    )
                    .map_err(js)?;
            }
            device.end_scene().map_err(js)?;
            let color = target.render_image().map_err(js)?;
            self.renderer.readback(&color).await.map_err(js)?;
            let pixel = color.try_read(|b| b[28..32].to_owned()).map_err(js)?;
            let z = target.depth_image().map_err(js)?.unwrap();
            self.renderer.readback(&z).await.map_err(js)?;
            let s = z.try_read(|b| b[28]).map_err(js)?;
            if pixel != [0, 255, 0, 255] || s != 0x2a {
                return Err(js(format!("stencil result {s:x} with color {pixel:?}")));
            }
            Ok(())
        }
        pub async fn verify_stages(&mut self) -> Result<(), JsValue> {
            let dd = self.target.creator();
            let surface = dd
                .create_surface(dd::SurfaceDesc::render_target(18, 6, PixelFormat::Argb8888))
                .map_err(js)?;
            let mut device = d3d::Device::new(d3d::Version::V7, surface.clone()).map_err(js)?;
            let mut images = Vec::new();
            for stage in 0..2 {
                let tex = dd
                    .create_surface(dd::SurfaceDesc::texture(2, 1, PixelFormat::Argb8888))
                    .map_err(js)?;
                images.push(tex.texture_image().map_err(js)?);
                device.set_texture(stage, Some(&tex)).map_err(js)?;
            }
            device.set_render_state(22, 1).map_err(js)?;
            for (stage, key, value) in [
                (0, 1, 2),
                (0, 13, 3),
                (1, 1, 7),
                (1, 4, 2),
                (1, 16, 2),
                (1, 17, 2),
            ] {
                device.set_stage_state(stage, key, value).map_err(js)?;
            }
            images[0]
                .try_write(|b| b.copy_from_slice(&[0, 0, 255, 255, 0, 255, 0, 255]))
                .map_err(js)?;
            images[1]
                .try_write(|b| b.copy_from_slice(&[255, 0, 0, 255, 0, 0, 0, 255]))
                .map_err(js)?;
            device.begin_scene().map_err(js)?;
            for i in 0..3 {
                if i == 1 {
                    images[0]
                        .try_write(|b| b[4..8].copy_from_slice(&[0, 0, 255, 255]))
                        .map_err(js)?;
                }
                if i == 2 {
                    images[1].try_write(|b| b[0] = 0).map_err(js)?;
                }
                let x = (i * 6) as f32;
                let mut bytes = Vec::new();
                for (sx, sy) in [(x, 0f32), (x + 5., 0.), (x, 5.)] {
                    for n in [sx, sy, 0.5, 1.] {
                        bytes.extend(n.to_le_bytes());
                    }
                    bytes.extend(u32::MAX.to_le_bytes());
                    for n in [1.25f32, 0.5, 0.5, 0.5] {
                        bytes.extend(n.to_le_bytes());
                    }
                }
                device
                    .draw_primitive(
                        &mut self.renderer,
                        d3d::Primitive::Triangles,
                        0x244,
                        &bytes,
                        3,
                        None,
                    )
                    .map_err(js)?;
            }
            device.end_scene().map_err(js)?;
            let img = surface.render_image().map_err(js)?;
            self.renderer.readback(&img).await.map_err(js)?;
            let row = img
                .try_read(|b| b[img.pitch() as usize..2 * img.pitch() as usize].to_owned())
                .map_err(js)?;
            for (i, expected) in [[128u8, 255, 0, 255], [128, 0, 255, 255], [0, 0, 255, 255]]
                .into_iter()
                .enumerate()
            {
                let start = (6 * i + 1) * 4;
                let pixel = &row[start..start + 4];
                if pixel.iter().zip(expected).any(|(a, b)| a.abs_diff(b) > 1) {
                    return Err(js(format!(
                        "texture stage sample {i}: {pixel:?} vs {expected:?}"
                    )));
                }
            }
            Ok(())
        }
        pub async fn verify_packed(&mut self) -> Result<(), JsValue> {
            use ringdx::graphics::{Draw, DrawVertex};
            for (fmt, green) in [(PixelFormat::Rgb555, 5), (PixelFormat::Rgb565, 6)] {
                let img = Image::new(4, 2, fmt).map_err(js)?;
                self.renderer
                    .clear(Clear {
                        target: &img,
                        depth: None,
                        rects: &[],
                        color: Some([1., 0., 0., 1.]),
                        z: None,
                        stencil: None,
                    })
                    .map_err(js)?;
                let vertices = [[-1., 1.], [1., 1.], [-1., -1.]].map(|[x, y]| DrawVertex {
                    clip_position: [x, y, 0., 1.],
                    color: [0., 0.33, 1., 1.],
                    texcoord: [0.; 2],
                    specular_fog: [0., 0., 0., 1.],
                    ..Default::default()
                });
                self.renderer
                    .draw(Draw {
                        target: &img,
                        depth: None,
                        stages: Default::default(),
                        stencil_reference: 0,
                        texture_factor: u32::MAX,
                        fog_color: 0,
                        vertices: &vertices,
                        indices: &[],
                        state: Default::default(),
                    })
                    .map_err(js)?;
                self.renderer.readback(&img).await.map_err(js)?;
                let expected: u16 = (if green == 5 { 10 } else { 21 }) << 5 | 31;
                let values = img
                    .try_read(|b| {
                        b.chunks_exact(2)
                            .map(|p| u16::from_le_bytes([p[0], p[1]]))
                            .collect::<Vec<_>>()
                    })
                    .map_err(js)?;
                if values[0] != expected || values[7] != (31 << (5 + green)) {
                    return Err(js(format!("{fmt:?} pixels {values:x?}")));
                }
            }
            Ok(())
        }
        pub async fn verify_depth(&mut self) -> Result<(), JsValue> {
            let target = Image::new(4, 2, PixelFormat::Argb8888).map_err(js)?;
            for format in [PixelFormat::Z16, PixelFormat::Z24S8] {
                let z = Image::new(4, 2, format).map_err(js)?;
                let word = format.bytes_per_pixel() as usize;
                z.try_write(|bytes| {
                    for (i, p) in bytes.chunks_exact_mut(word).enumerate() {
                        let value = if word == 2 {
                            12345u32 + i as u32
                        } else {
                            0x33445501 + i as u32 * 0x101
                        };
                        p.copy_from_slice(&value.to_le_bytes()[..word]);
                    }
                })
                .map_err(js)?;
                let expected = z.try_read(|b| b.to_owned()).map_err(js)?;
                self.renderer
                    .clear(Clear {
                        target: &target,
                        depth: Some(&z),
                        rects: &[Rect {
                            left: 1,
                            top: 0,
                            right: 3,
                            bottom: 1,
                        }],
                        color: None,
                        z: Some(1.),
                        stencil: (word == 4).then_some(0xcf),
                    })
                    .map_err(js)?;
                self.renderer.readback(&z).await.map_err(js)?;
                let result = z.try_read(|b| b.to_owned()).map_err(js)?;
                for (i, (a, b)) in result
                    .chunks_exact(word)
                    .zip(expected.chunks_exact(word))
                    .enumerate()
                {
                    let changed = if word == 2 {
                        &[255, 255][..]
                    } else {
                        &[0xcf, 255, 255, 255][..]
                    };
                    let want = if (1..3).contains(&i) { changed } else { b };
                    if a != want {
                        return Err(js(format!(
                            "{format:?} pixel {i}: {a:?}, expected {want:?}"
                        )));
                    }
                }
            }
            Ok(())
        }
        pub async fn verify_copy(&mut self) -> Result<(), JsValue> {
            let dd = self.target.creator();
            let dest = dd
                .create_surface(dd::SurfaceDesc::render_target(
                    64,
                    64,
                    PixelFormat::Argb8888,
                ))
                .map_err(js)?;
            let rect = dd::Rect::new(0, 0, 6, 6);
            dest.blt_with_renderer(
                &mut self.renderer,
                Some(dd::Rect::new(6, 6, 12, 12)),
                Some(&self.target),
                Some(rect),
                dd::Blit::default(),
            )
            .map_err(js)?;
            if dest.read_image().is_ok() {
                return Err(js("stale CPU copy was visible"));
            }
            let img = dest.render_image().map_err(js)?;
            self.renderer.readback(&img).await.map_err(js)?;
            let value = img
                .try_read(|b| {
                    let p = 7 * 256 + 7 * 4;
                    b[p..p + 4].to_owned()
                })
                .map_err(js)?;
            if value != [255, 0, 255, 255] {
                return Err(js(format!("GPU copy returned {value:?}")));
            }
            Ok(())
        }
    }
}
