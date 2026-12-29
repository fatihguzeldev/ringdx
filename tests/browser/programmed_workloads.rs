use ringdx::direct3d::programmed as prog;
use ringdx::shaders::ShaderStage;

#[wasm_bindgen]
pub struct ProgrammedWorkload {
    device: prog::Device,
    gpu: Renderer,
    buffer: prog::Buffer,
    target: Image,
    material: Option<prog::Shader>,
    token: u32,
    mode: u32,
    payload: Vec<u8>,
}

fn shader_words(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|n| n.to_le_bytes()).collect()
}
fn frame_vertices(width: u32, height: u32, clip: bool) -> Vec<u8> {
    let corners = if clip {
        [[-1., 1.], [3., 1.], [-1., -3.]]
    } else {
        [[0., 0.], [2. * width as f32, 0.], [0., 2. * height as f32]]
    };
    let mut bytes = Vec::new();
    for [x, y] in corners {
        bytes.extend(shader_words(&[
            x.to_bits(),
            y.to_bits(),
            0.5f32.to_bits(),
            1f32.to_bits(),
            0xff1e5080,
        ]));
    }
    bytes
}
fn write_buffer(
    buffer: &prog::Buffer,
    offset: usize,
    bytes: &[u8],
    flags: u32,
) -> Result<(), JsValue> {
    let mut lock = buffer
        .lock(offset, bytes.len(), prog::LockFlags(flags))
        .map_err(js)?;
    lock.bytes_mut().map_err(js)?.copy_from_slice(bytes);
    lock.unlock().map_err(js)
}
#[wasm_bindgen]
pub async fn setup_programmed(mode: u32) -> Result<ProgrammedWorkload, JsValue> {
    use prog::{BufferKind, Factory, Pool, PresentationParameters, Usage, Version};
    let version = if matches!(mode, 0 | 5) {
        Version::D3d8
    } else {
        Version::D3d9
    };
    let (w, h) = if mode == 6 { (1920, 1080) } else { (8, 8) };
    let mut d = Factory::new(version)
        .create_device(
            1,
            1,
            PresentationParameters::windowed(w, h, PixelFormat::Argb8888),
        )
        .map_err(js)?;
    d.set_render_state(22, 1).map_err(js)?;
    d.set_render_state(7, 0).map_err(js)?;
    d.set_render_state(14, 0).map_err(js)?;
    let inst = mode == 3;
    let data = frame_vertices(w, h, inst);
    let dynamic = mode == 4 || mode == 5;
    let stream = matches!(mode, 4 | 5 | 7);
    let vb = d
        .create_buffer(
            BufferKind::Vertex,
            if stream || mode <= 2 {
                data.len() * 4
            } else {
                data.len()
            },
            Usage(if dynamic { Usage::DYNAMIC } else { 0 }),
            if mode == 7 {
                Pool::Managed
            } else {
                Pool::Default
            },
        )
        .map_err(js)?;
    write_buffer(&vb, 0, &data.repeat(if mode <= 2 { 4 } else { 1 }), 0)?;
    if version == Version::D3d8 {
        d.set_vertex_shader8(0x44).map_err(js)?;
    } else {
        d.set_fvf(0x44).map_err(js)?;
    }
    d.set_stream(0, Some(&vb), 0, 20).map_err(js)?;
    let pixel_code = shader_words(&[0xffff0101, 1, 0x800f0000, 0x90e40000, 0xffff]);
    let (mut token, mut material) = (0, None);
    if mode == 0 {
        token = d.create_pixel_shader8(&pixel_code).map_err(js)?;
    }
    if mode == 2 {
        material = Some(
            d.create_shader(ShaderStage::Pixel, &pixel_code)
                .map_err(js)?,
        );
    }
    if inst {
        let layout = [
            0, 0, 0, 0, 3, 0, 0, 0, 1, 0, 0, 0, 4, 0, 10, 0, 255, 0, 0, 0, 17, 0, 0, 0,
        ];
        let decl = d.create_vertex_declaration(&layout).map_err(js)?;
        d.set_vertex_declaration(Some(&decl)).map_err(js)?;
        let vs = d
            .create_shader(
                ShaderStage::Vertex,
                &shader_words(&[
                    0xfffe0101, 1, 0xc00f0000, 0x90e40000, 1, 0xd00f0000, 0x90e40001, 0xffff,
                ]),
            )
            .map_err(js)?;
        d.set_shader(ShaderStage::Vertex, Some(&vs)).map_err(js)?;
        let colors = d
            .create_buffer(BufferKind::Vertex, 8, Usage(0), Pool::Default)
            .map_err(js)?;
        write_buffer(&colors, 0, &[128, 80, 30, 255, 128, 80, 30, 255], 0)?;
        d.set_stream(1, Some(&colors), 0, 4).map_err(js)?;
        d.set_stream_frequency(0, 0x40000002).map_err(js)?;
        d.set_stream_frequency(1, 0x80000001).map_err(js)?;
        let indices = d
            .create_buffer(BufferKind::Index16, 6, Usage(0), Pool::Default)
            .map_err(js)?;
        write_buffer(&indices, 0, &[0, 0, 1, 0, 2, 0], 0)?;
        d.set_indices(Some(&indices), 0).map_err(js)?;
    }
    let target = if mode == 6 {
        let tex = d
            .create_texture(
                prog::TextureKind::Texture2D,
                w,
                h,
                1,
                1,
                PixelFormat::Argb8888,
                Usage(Usage::RENDER_TARGET),
                Pool::Default,
            )
            .map_err(js)?;
        let s = tex.surface(0, 0).map_err(js)?;
        d.set_render_target(0, Some(&s)).map_err(js)?;
        s
    } else {
        d.back_buffer(0).map_err(js)?
    };
    Ok(ProgrammedWorkload {
        device: d,
        gpu: Renderer::new(None).await.map_err(js)?,
        target: target.image().clone(),
        buffer: vb,
        material,
        token,
        mode,
        payload: data,
    })
}
#[wasm_bindgen]
impl ProgrammedWorkload {
    pub fn frame(&mut self, frame: u32) -> Result<(), JsValue> {
        let d = &mut self.device;
        let stream = matches!(self.mode, 4 | 5 | 7);
        let slot = if stream { frame % 4 } else { 0 };
        if stream {
            let color = if (frame / 4).is_multiple_of(2) {
                [128, 80, 30, 255]
            } else {
                [3, 74, 190, 255]
            };
            for vertex in self.payload.chunks_exact_mut(20) {
                vertex[16..20].copy_from_slice(&color);
            }
            let flags = if self.mode == 7 {
                0
            } else if slot == 0 {
                prog::LockFlags::DISCARD
            } else {
                prog::LockFlags::NO_OVERWRITE
            };
            write_buffer(&self.buffer, slot as usize * 60, &self.payload, flags)?;
        }
        let draws = match self.mode {
            0 | 1 => 10000,
            2 => 4096,
            3 => 1000,
            _ => 1,
        };
        d.begin_scene().map_err(js)?;
        for call in 0..draws {
            match self.mode {
                0 => d
                    .set_pixel_shader8(if call % 2 == 0 { 0 } else { self.token })
                    .map_err(js)?,
                2 => d
                    .set_shader(
                        ShaderStage::Pixel,
                        if call % 2 == 0 {
                            None
                        } else {
                            self.material.as_ref()
                        },
                    )
                    .map_err(js)?,
                _ => (),
            }
            if self.mode == 3 {
                d.draw_indexed_primitive(
                    &mut self.gpu,
                    prog::Primitive::Triangles,
                    prog::IndexedRange {
                        base_vertex: 0,
                        min_vertex: 0,
                        vertex_count: 3,
                        start_index: 0,
                    },
                    1,
                )
                .map_err(js)?;
            } else {
                d.draw_primitive(
                    &mut self.gpu,
                    prog::Primitive::Triangles,
                    if self.mode <= 2 {
                        call % 4 * 3
                    } else {
                        slot * 3
                    },
                    1,
                )
                .map_err(js)?;
            }
        }
        d.end_scene().map_err(js)
    }
    pub fn submit(&mut self) -> Result<(), JsValue> {
        self.gpu.flush().map_err(js)
    }
    pub async fn wait(&mut self) -> Result<(), JsValue> {
        self.gpu.wait().await.map_err(js)
    }
    pub async fn verify(&mut self) -> Result<(), JsValue> {
        self.gpu.readback(&self.target).await.map_err(js)?;
        if !self
            .target
            .try_read(|b| b.chunks_exact(4).all(|p| p == &self.payload[16..20]))
            .map_err(js)?
        {
            return Err(js((
                "programmed reference image mismatch",
                self.mode,
                self.target.try_read(|b| b[..16].to_vec()).map_err(js)?,
            )));
        }
        Ok(())
    }
    pub fn stats(&self) -> Vec<u64> {
        let s = self.gpu.statistics();
        vec![
            s.batches,
            s.render_passes,
            s.draws,
            s.geometry_bytes_uploaded,
            s.geometry_bytes_packed,
            s.texture_bytes_uploaded,
        ]
    }
    pub fn cached_pipelines(&self) -> u32 {
        self.gpu.statistics().cached_pipelines as u32
    }
}

#[wasm_bindgen]
impl ProgrammedWorkload {
    pub async fn verify_process8(&mut self, maps: &js_sys::Function) -> Result<Vec<u32>, JsValue> {
        // ProcessVertices is a CPU producer. Keep it separate from the GPU-only
        // consumption check and verify that no implicit map occurs on either side.
        use prog::{Factory, Pool, PresentationParameters, Usage, Version};
        let mut d = Factory::new(Version::D3d8)
            .create_device(
                1,
                1,
                PresentationParameters::windowed(4, 4, PixelFormat::Argb8888),
            )
            .map_err(js)?;
        d.set_render_state(137, 0).map_err(js)?;
        // The oversized triangle needs screen coordinates outside the viewport.
        d.set_render_state(136, 0).map_err(js)?;
        d.set_render_state(22, 1).map_err(js)?;
        d.set_vertex_shader8(0x42).map_err(js)?;
        let src = d
            .create_vertex_buffer(48, Usage(0), 0x42, Pool::Managed)
            .map_err(js)?;
        let out = d
            .create_vertex_buffer(60, Usage(0), 0x44, Pool::Managed)
            .map_err(js)?;
        let mut input = Vec::new();
        for (x, y) in [(-1f32, 1f32), (3., 1.), (-1., -3.)] {
            input.extend(
                [x.to_bits(), y.to_bits(), 0.5f32.to_bits(), 0xff123456]
                    .map(u32::to_le_bytes)
                    .concat(),
            );
        }
        write_buffer(&src, 0, &input, 0)?;
        d.set_stream(0, Some(&src), 0, 16).map_err(js)?;
        let before = self.gpu.statistics();
        let map_count = maps.call0(&JsValue::UNDEFINED)?;
        d.process_vertices_on(&mut self.gpu, 0, 0, 3, &out, None, 0)
            .await
            .map_err(js)?;
        d.set_vertex_shader8(0x44).map_err(js)?;
        d.set_stream(0, Some(&out), 0, 20).map_err(js)?;
        d.begin_scene().map_err(js)?;
        d.draw_primitive(&mut self.gpu, prog::Primitive::Triangles, 0, 1)
            .map_err(js)?;
        d.end_scene().map_err(js)?;
        self.gpu.wait().await.map_err(js)?;
        let after = self.gpu.statistics();
        if after.readbacks != before.readbacks
            || maps.call0(&JsValue::UNDEFINED)? != map_count
            || after.draws != before.draws + 1
        {
            return Err(js(
                "D3D8 process/draw caused an implicit map or missed the draw",
            ));
        }
        let target = d.back_buffer(0).map_err(js)?;
        self.gpu.readback(target.image()).await.map_err(js)?;
        if !target
            .image()
            .try_read(|b| b.chunks_exact(4).all(|p| p == [86, 52, 18, 255]))
            .map_err(js)?
            || self.gpu.statistics().readbacks != before.readbacks + 1
        {
            let pixels = target.image().try_read(|b| b.to_vec()).map_err(js)?;
            return Err(js(format!("CPU ProcessVertices draw {pixels:?}")));
        }
        Ok(vec![
            (after.draws - before.draws) as u32,
            (after.readbacks - before.readbacks) as u32,
        ])
    }

    pub async fn verify_precision9(&mut self) -> Result<Vec<u8>, JsValue> {
        let d = &mut self.device;
        let mut observed = Vec::new();
        d.set_render_state(34, 0xff000000).map_err(js)?;
        d.set_render_state(35, 3).map_err(js)?;
        d.set_render_state(36, 0f32.to_bits()).map_err(js)?;
        d.set_render_state(37, 1f32.to_bits()).map_err(js)?;
        d.set_float_constants(ShaderStage::Pixel, 0, &[[0.25, 0.5, 0.75, 1.]])
            .map_err(js)?;
        for profile in [0xffff0101u32, 0xffff0200, 0xffff0300] {
            if profile == 0xffff0300 {
                // D3D9 requires matching shader model 3 stages. Supply homogeneous
                // clip coordinates rather than the earlier XYZRHW stream.
                let vs = d
                    .create_shader(
                        ShaderStage::Vertex,
                        &shader_words(&[
                            0xfffe0300, 0x0200001f, 0x80000000, 0x900f0000, 0x0200001f, 0x80000000,
                            0xe00f0000, 0x02000001, 0xe00f0000, 0x90e40000, 0xffff,
                        ]),
                    )
                    .map_err(js)?;
                let input = d
                    .create_buffer(
                        prog::BufferKind::Vertex,
                        60,
                        prog::Usage(0),
                        prog::Pool::Default,
                    )
                    .map_err(js)?;
                write_buffer(&input, 0, &frame_vertices(8, 8, true), 0)?;
                d.set_fvf(2).map_err(js)?;
                d.set_stream(0, Some(&input), 0, 20).map_err(js)?;
                d.set_shader(ShaderStage::Vertex, Some(&vs)).map_err(js)?;
            }
            // ps_1_1 writes r0 directly. In ps_2_0 and ps_3_0 use mov_pp r0,c0 before oC0.
            let code = if profile == 0xffff0101 {
                shader_words(&[profile, 1, 0x800f0000, 0xa0e40000, 0xffff])
            } else {
                shader_words(&[
                    profile, 0x02000001, 0x802f0000, 0xa0e40000, 0x02000001, 0x800f0800,
                    0x80e40000, 0xffff,
                ])
            };
            let shader = d.create_shader(ShaderStage::Pixel, &code).map_err(js)?;
            d.set_shader(ShaderStage::Pixel, Some(&shader))
                .map_err(js)?;
            for (srgb, fog) in [(0, 0), (1, 0), (0, 1), (0, 0)] {
                d.set_render_state(194, srgb).map_err(js)?;
                d.set_render_state(28, fog).map_err(js)?;
                d.begin_scene().map_err(js)?;
                d.draw_primitive(&mut self.gpu, prog::Primitive::Triangles, 0, 1)
                    .map_err(js)?;
                d.end_scene().map_err(js)?;
                self.gpu.readback(&self.target).await.map_err(js)?;
                // IEC sRGB transfer on RGB only. Legacy table fog mixes at z=.5
                // and is not appended to shader model 3 output.
                let expected = if srgb != 0 {
                    [225, 188, 137, 255]
                } else if fog != 0 && profile != 0xffff0300 {
                    [96, 64, 32, 255]
                } else {
                    [191, 128, 64, 255]
                };
                let bytes = self.target.try_read(|b| b.to_vec()).map_err(js)?;
                if !bytes
                    .chunks_exact(4)
                    .all(|p| p.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 1))
                {
                    return Err(js(format!(
                        "profile {profile:#x}, srgb {srgb}, fog {fog}, got {:?}, expected {expected:?}",
                        &bytes[..4]
                    )));
                }
                observed.extend_from_slice(&bytes[..4]);
            }
        }
        Ok(observed)
    }
}
