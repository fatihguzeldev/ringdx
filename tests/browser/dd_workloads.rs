#[wasm_bindgen]
pub struct DirectDrawWorkload {
    renderer: Renderer,
    canvas: web_sys::HtmlCanvasElement,
    front: Option<dd::Surface>,
    operation: DirectDrawOperation,
    frame_number: u32,
}

enum DirectDrawOperation {
    Cycle(dd::Palette),
    Dirty565,
    Gamma,
    SwitchMode(dd::DirectDraw),
    DrawAndFlip {
        device: Box<d3d::Device>,
        quad: Vec<u8>,
    },
    Flip {
        back: dd::Surface,
        sprite: Option<dd::Surface>,
    },
}

#[wasm_bindgen]
pub async fn setup_directdraw_workload(
    canvas: web_sys::HtmlCanvasElement,
    mode: u32,
) -> Result<DirectDrawWorkload, JsValue> {
    let mut renderer = Renderer::new(Some(canvas.clone())).await.map_err(js)?;
    let (front, operation) = dd_scenario(&mut renderer, &canvas, mode)?;
    Ok(DirectDrawWorkload {
        canvas,
        renderer,
        front: Some(front),
        operation,
        frame_number: 0,
    })
}

fn dd_scenario(
    renderer: &mut Renderer,
    canvas: &web_sys::HtmlCanvasElement,
    mode: u32,
) -> Result<(dd::Surface, DirectDrawOperation), JsValue> {
    let (width, height, format) = match mode {
        0 => (640, 480, PixelFormat::Index8),
        1 => (800, 600, PixelFormat::Rgb565),
        2 | 3 | 6 => (1920, 1080, PixelFormat::Xrgb8888),
        4 | 5 => (2560, 1440, PixelFormat::Xrgb8888),
        7 | 8 => (800, 600, PixelFormat::Xrgb8888),
        9 => (1920, 1080, PixelFormat::Xrgb8888),
        _ => return Err(js("unknown DirectDraw workload")),
    };
    canvas.set_width(width);
    canvas.set_height(height);
    let dd = dd::DirectDraw::new(match mode {
        0..=2 | 9 => dd::Version::V1,
        7 => dd::Version::V2,
        _ => dd::Version::V7,
    });
    dd.set_cooperative_level(dd::CooperativeLevel::Exclusive { window: 1 })
        .map_err(js)?;
    if mode == 7 {
        dd.set_display_mode_flags(width, height, 32, 60, 0)
            .map_err(js)?;
    }
    let desc = if mode < 2 || matches!(mode, 7 | 8) {
        dd::SurfaceDesc::primary(width, height, format)
    } else {
        dd::SurfaceDesc::flip_chain(width, height, format, 1)
    };
    let front = dd.create_surface(desc).map_err(js)?;
    let operation = match mode {
        0 => {
            let mut entries = [dd::PaletteEntry::default(); 256];
            entries[2].blue = 255;
            let palette = dd::Palette::new(4, &entries).map_err(js)?;
            front.set_palette(Some(palette.clone())).map_err(js)?;
            let mut lock = front.lock(None, dd::Access::DiscardWrite).map_err(js)?;
            let pitch = lock.pitch() as usize;
            for row in lock.bytes_mut().map_err(js)?.chunks_mut(pitch) {
                row[..width as usize / 2].fill(1);
                row[width as usize / 2..width as usize].fill(2);
            }
            lock.unlock().map_err(js)?;
            DirectDrawOperation::Cycle(palette)
        }
        1 => DirectDrawOperation::Dirty565,
        7 => DirectDrawOperation::SwitchMode(dd),
        8 => {
            front
                .backing_image()
                .map_err(js)?
                .try_write(|b| b.fill(255))
                .map_err(js)?;
            DirectDrawOperation::Gamma
        }
        6 => {
            let back = front.back_buffer(0).map_err(js)?;
            let mut device = d3d::Device::new(d3d::Version::V7, back).map_err(js)?;
            device.set_render_state(22, 1).map_err(js)?;
            let mut quad = Vec::new();
            for (x, y) in [(9.5, 11.5), (41.5, 11.5), (9.5, 27.5), (41.5, 27.5)] {
                for coordinate in [x, y, 0.5f32, 1.] {
                    quad.extend(coordinate.to_le_bytes());
                }
                quad.extend(u32::MAX.to_le_bytes());
            }
            DirectDrawOperation::DrawAndFlip {
                device: Box::new(device),
                quad,
            }
        }
        _ => {
            let back = front.back_buffer(0).map_err(js)?;
            let keyed = matches!(mode, 3 | 5 | 9);
            if mode == 9 {
                let clip = dd::Clipper::new();
                clip.set_clip_list(Some(&[dd::Rect::new(2, 0, width as i32, height as i32)]))
                    .map_err(js)?;
                back.set_clipper(Some(clip));
            }
            // Distinct backgrounds identify the two real allocations after every flip.
            for (surface, blue) in [(&front, false), (&back, true)] {
                let image = surface.backing_image().map_err(js)?;
                if keyed {
                    if blue {
                        image
                            .try_write(|pixels| {
                                for p in pixels.chunks_exact_mut(4) {
                                    p[0] = 255;
                                }
                            })
                            .map_err(js)?;
                    }
                } else {
                    renderer
                        .clear(Clear {
                            target: &image,
                            depth: None,
                            rects: &[],
                            color: Some([0., 0., if blue { 1. } else { 0. }, 1.]),
                            z: None,
                            stencil: None,
                        })
                        .map_err(js)?;
                }
            }
            let sprite = if keyed {
                let s = dd
                    .create_surface(dd::SurfaceDesc::offscreen(4, 4, PixelFormat::Argb8888))
                    .map_err(js)?;
                s.set_color_key(true, Some((0, 0))).map_err(js)?;
                Some(s)
            } else {
                None
            };
            DirectDrawOperation::Flip { back, sprite }
        }
    };
    renderer.flush().map_err(js)?;
    Ok((front, operation))
}

#[wasm_bindgen]
impl DirectDrawWorkload {
    // Isolate host-only queries from uploads, draws and wait operations.
    pub fn queries(&self) -> Result<(), JsValue> {
        let dd = dd::DirectDraw::new(dd::Version::V2);
        dd.set_cooperative_level(dd::CooperativeLevel::Normal { window: None })
            .map_err(js)?;
        let surface = dd
            .create_surface(dd::SurfaceDesc {
                system_memory: true,
                ..dd::SurfaceDesc::offscreen(8, 8, PixelFormat::Rgb565)
            })
            .map_err(js)?;
        let pins = surface.query_interface(dd::Version::V2);
        let private = surface.query_interface(dd::Version::V4);
        private.set_private_data([7; 16], dd::PrivateData::Bytes(vec![10, 20, 30, 40]), false);
        let caps = 0x1000u32.to_le_bytes();
        for _ in 0..100_000 {
            std::hint::black_box(dd.display_mode());
            let mut free = 0;
            dd.get_available_vid_mem(&caps, None, Some(&mut free))
                .map_err(js)?;
            std::hint::black_box(free);
            pins.page_lock_native(0).map_err(js)?;
            pins.page_unlock_native(0).map_err(js)?;
            let mut out = [0; 4];
            let mut size = 4;
            private
                .get_private_data(
                    &[7; 16],
                    dd::PointerWidth::Bits32,
                    &mut size,
                    Some(&mut out),
                    |_| unreachable!(),
                )
                .map_err(js)?;
            if std::hint::black_box(out) != [10, 20, 30, 40] {
                return Err(js("private data changed"));
            }
        }
        Ok(())
    }

    pub async fn restoration(&mut self, count: u32) -> Result<Vec<u64>, JsValue> {
        let dd = dd::DirectDraw::new(dd::Version::V4);
        dd.set_cooperative_level(dd::CooperativeLevel::Normal { window: None })
            .map_err(js)?;
        let free = dd.available_video_memory().1;
        let surfaces: Vec<_> = (0..count)
            .map(|_| dd.create_surface(dd::SurfaceDesc::offscreen(16, 16, PixelFormat::Rgb565)))
            .collect::<Result<_, _>>()
            .map_err(js)?;
        let paint = |gpu: &mut Renderer, surfaces: &[dd::Surface]| -> Result<(), JsValue> {
            for surface in surfaces {
                gpu.clear(Clear {
                    target: &surface.backing_image().map_err(js)?,
                    depth: None,
                    rects: &[],
                    color: Some([1., 0., 0., 1.]),
                    z: None,
                    stencil: None,
                })
                .map_err(js)?;
            }
            gpu.flush().map_err(js)
        };
        paint(&mut self.renderer, &surfaces)?;
        for surface in &surfaces {
            surface.lose();
        }
        dd.compact(&mut self.renderer).map_err(js)?;
        let retiring = free - dd.available_video_memory().1;
        dd.restore_all_surfaces().map_err(js)?;
        paint(&mut self.renderer, &surfaces)?;
        dd.restore_all_surfaces().map_err(js)?;
        paint(&mut self.renderer, &surfaces)?;
        let both = free - dd.available_video_memory().1;
        self.renderer.wait().await.map_err(js)?;
        let live = free - dd.available_video_memory().1;
        // Release the final guest references before the last submission has retired.
        paint(&mut self.renderer, &surfaces)?;
        drop(surfaces);
        dd.compact(&mut self.renderer).map_err(js)?;
        let queued = free - dd.available_video_memory().1;
        self.renderer.wait().await.map_err(js)?;
        Ok(vec![
            retiring,
            both,
            live,
            queued,
            free - dd.available_video_memory().1,
        ])
    }

    pub fn configure(&mut self, mode: u32) -> Result<(), JsValue> {
        let (front, operation) = dd_scenario(&mut self.renderer, &self.canvas, mode)?;
        self.front = Some(front);
        self.operation = operation;
        self.frame_number = 0;
        Ok(())
    }
    pub fn frame(&mut self) -> Result<(), JsValue> {
        self.frame_number += 1;
        let odd = self.frame_number % 2 == 1;
        if let DirectDrawOperation::SwitchMode(dd) = &self.operation {
            let (w, h, bits, format) = if odd {
                (640, 480, 16, PixelFormat::Rgb565)
            } else {
                (800, 600, 32, PixelFormat::Xrgb8888)
            };
            dd.set_display_mode_flags(w, h, bits, 60, 0).map_err(js)?;
            // Release the old primary in its lost state before creating the
            // first frame's backing in the new display mode.
            self.front.take();
            self.front = Some(
                dd.create_surface(dd::SurfaceDesc::primary(w, h, format))
                    .map_err(js)?,
            );
            self.canvas.set_width(w);
            self.canvas.set_height(h);
        }
        let front = self
            .front
            .as_ref()
            .ok_or_else(|| js("missing primary surface"))?;
        match &mut self.operation {
            DirectDrawOperation::SwitchMode(_) => {
                let image = front.backing_image().map_err(js)?;
                self.renderer
                    .clear(Clear {
                        target: &image,
                        depth: None,
                        rects: &[],
                        color: Some(if odd {
                            [1., 0., 0., 1.]
                        } else {
                            [0., 1., 0., 1.]
                        }),
                        z: None,
                        stencil: None,
                    })
                    .map_err(js)?;
            }
            DirectDrawOperation::Cycle(palette) => {
                let color = dd::PaletteEntry {
                    red: if odd { 255 } else { 0 },
                    green: if odd { 0 } else { 255 },
                    ..Default::default()
                };
                palette.set_entries(1, &[color]).map_err(js)?;
            }
            DirectDrawOperation::Gamma => {
                let mut ramp = [[0; 256]; 3];
                ramp[usize::from(!odd)] = std::array::from_fn(|i| i as u16 * 257);
                front.set_gamma(ramp).map_err(js)?;
            }
            DirectDrawOperation::Dirty565 => {
                let r = dd::Rect::new(10, 12, 42, 28);
                let mut lock = front.lock(Some(r), dd::Access::DiscardWrite).map_err(js)?;
                let pitch = lock.pitch() as usize;
                let color: u16 = if odd { 0xf800 } else { 0x07e0 };
                for row in lock.bytes_mut().map_err(js)?.chunks_mut(pitch) {
                    for p in row[..64].chunks_exact_mut(2) {
                        p.copy_from_slice(&color.to_le_bytes());
                    }
                }
                lock.unlock().map_err(js)?;
            }
            DirectDrawOperation::DrawAndFlip { device, quad } => {
                let target = device.render_target().backing_image().map_err(js)?;
                device.begin_scene().map_err(js)?;
                let color = if odd { 0xffff0000 } else { 0xff00ff00 };
                device
                    .clear(&mut self.renderer, &[], Some(color), None, None)
                    .map_err(js)?;
                device
                    .draw_primitive(
                        &mut self.renderer,
                        d3d::Primitive::TriangleStrip,
                        0x44,
                        quad,
                        4,
                        None,
                    )
                    .map_err(js)?;
                device.end_scene().map_err(js)?;
                if front.flip(None).map_err(js)?.id() != target.id() {
                    return Err(js("DirectDraw did not flip the Direct3D render target"));
                }
            }
            DirectDrawOperation::Flip { back, sprite } => {
                let expected = back.backing_image().map_err(js)?;
                if let Some(sprite) = sprite {
                    // Alternate the opaque sprite color while the zero key reveals
                    // each backing's background. The ARGB source has nonopaque
                    // alpha, which the XRGB destination discards on conversion.
                    let native: u32 = if odd { 0x70ff0000 } else { 0x7000ff00 };
                    sprite
                        .backing_image()
                        .map_err(js)?
                        .try_write(|b| {
                            for (i, p) in b.chunks_exact_mut(4).enumerate() {
                                p.copy_from_slice(
                                    &(if (i % 4 + i / 4) % 2 == 0 { native } else { 0 })
                                        .to_le_bytes(),
                                );
                            }
                        })
                        .map_err(js)?;
                    let options = dd::Blit {
                        source_key: true,
                        ..Default::default()
                    };
                    let stride_x = expected.width() as i32 / 100;
                    let stride_y = expected.height() as i32 / 100;
                    for row in 0..100 {
                        for col in 0..100 {
                            let x = col * stride_x;
                            let y = row * stride_y;
                            let dst = dd::Rect::new(x, y, x + 4, y + 4);
                            back.blt_with_renderer(
                                &mut self.renderer,
                                Some(dst),
                                Some(sprite),
                                None,
                                options,
                            )
                            .map_err(js)?;
                        }
                    }
                } else if expected.cpu_is_current() {
                    return Err(js("stable flip lost GPU ownership"));
                }
                if front.flip(None).map_err(js)?.id() != expected.id() {
                    return Err(js("flip presented the wrong backing"));
                }
            }
        }
        Ok(())
    }
    pub async fn present(&mut self) -> Result<(), JsValue> {
        self.front
            .as_ref()
            .ok_or_else(|| js("missing primary surface"))?
            .present(&mut self.renderer)
            .await
            .map_err(js)
    }
    pub async fn wait(&mut self) -> Result<(), JsValue> {
        self.renderer.wait().await.map_err(js)
    }
    pub fn stats(&self) -> Vec<u64> {
        let s = self.renderer.statistics();
        vec![s.texture_uploads, s.texture_bytes_uploaded, s.readbacks]
    }
}

async fn verify_native_blits(renderer: &mut Renderer) -> Result<(), JsValue> {
    use PixelFormat::{Rgb555, Xrgb8888};
    use dd::{Blit, RasterOp, Rect as R, SurfaceDesc};
    let dd = dd::DirectDraw::new(dd::Version::V7);
    dd.set_cooperative_level(dd::CooperativeLevel::Exclusive { window: 1 })
        .map_err(js)?;
    let front = dd
        .create_surface(SurfaceDesc::flip_chain(8, 1, Xrgb8888, 1))
        .map_err(js)?;
    let back = front.back_buffer(0).map_err(js)?;
    let src = dd
        .create_surface(SurfaceDesc::offscreen(4, 1, Xrgb8888))
        .map_err(js)?;
    let seed = Image::new(4, 1, Xrgb8888).map_err(js)?;
    let [red, green, blue, white] = [0x70ff0000u32, 0x7000ff00, 0x700000ff, 0x70ffffff];
    seed.try_write(|bytes| {
        bytes.copy_from_slice(&[red, green, blue, white].map(u32::to_le_bytes).concat())
    })
    .map_err(js)?;
    let before = renderer.statistics().readbacks;
    renderer
        .copy_rect(
            &seed,
            Rect {
                left: 0,
                top: 0,
                right: 4,
                bottom: 1,
            },
            &src.backing_image().map_err(js)?,
            0,
            0,
        )
        .map_err(js)?;
    src.set_color_key(true, Some((green, green))).map_err(js)?;
    for keyed in [false, true] {
        let clip = dd::Clipper::new();
        clip.set_clip_list(Some(&[R::new(0, 0, 5, 1), R::new(6, 0, 8, 1)]))
            .map_err(js)?;
        back.set_clipper(Some(clip));
        if back.blt_fast_with_renderer(renderer, [0, 0], &src, None, 0) != Err(dd::Error::CantClip)
        {
            return Err(js("BltFast accepted a clipped destination"));
        }
        back.blt_with_renderer(
            renderer,
            Some(R::new(-2, 0, 6, 1)),
            Some(&src),
            None,
            Blit {
                source_key: keyed,
                mirror_x: true,
                ..Default::default()
            },
        )
        .map_err(js)?;
        back.set_clipper(None);
        back.blt_with_renderer(
            renderer,
            Some(R::new(1, 0, 6, 1)),
            Some(&back),
            Some(R::new(0, 0, 5, 1)),
            Blit {
                mirror_x: true,
                ..Default::default()
            },
        )
        .map_err(js)?;
        back.set_color_key(false, Some((red, red))).map_err(js)?;
        back.blt_with_renderer(
            renderer,
            Some(R::new(0, 0, 4, 1)),
            Some(&src),
            None,
            Blit {
                destination_key: true,
                op: RasterOp::Rop3 {
                    table: 0x66,
                    pattern: 0,
                },
                ..Default::default()
            },
        )
        .map_err(js)?;
        back.blt_with_renderer(
            renderer,
            Some(R::new(7, 0, 8, 1)),
            None,
            None,
            Blit {
                op: RasterOp::Fill(0xaf123456),
                ..Default::default()
            },
        )
        .map_err(js)?;
        front.flip(None).map_err(js)?;
    }
    let layer = dd
        .create_surface(SurfaceDesc {
            role: dd::Role::Overlay,
            ..SurfaceDesc::offscreen(2, 1, Rgb555)
        })
        .map_err(js)?;
    layer
        .blt_with_renderer(renderer, None, Some(&src), None, Blit::default())
        .map_err(js)?;
    layer.set_color_key(true, Some((31, 31))).map_err(js)?;
    front.set_color_key(false, Some((blue, blue))).map_err(js)?;
    layer
        .update_overlay(&front, R::new(0, 0, 2, 1), R::new(0, 0, 4, 1), true, true)
        .map_err(js)?;
    front.present(renderer).await.map_err(js)?;
    layer.set_overlay_position(3, 0).map_err(js)?;
    front.present(renderer).await.map_err(js)?;
    layer.hide_overlay().map_err(js)?;
    if renderer.statistics().readbacks != before {
        return Err(js(
            "native stretch, overlap, ROP or overlay forced a readback",
        ));
    }
    for (surface, middle) in [(&front, 0), (&back, green)] {
        let image = surface.backing_image().map_err(js)?;
        renderer.readback(&image).await.map_err(js)?;
        let expected = [blue, red ^ green, middle, middle, blue, blue, 0, 0xaf123456]
            .map(u32::to_le_bytes)
            .concat();
        image
            .try_read(|b| {
                if b == expected {
                    Ok(())
                } else {
                    Err(js(format!("native flip: {b:?}, expected {expected:?}")))
                }
            })
            .map_err(js)??;
    }
    let image = layer.backing_image().map_err(js)?;
    renderer.readback(&image).await.map_err(js)?;
    if !image
        .try_read(|bytes| bytes == [0, 124, 31, 0])
        .map_err(js)?
    {
        return Err(js("native shrink to RGB555 selected the wrong texel"));
    }
    Ok(())
}
