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
