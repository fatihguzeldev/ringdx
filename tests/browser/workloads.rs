const WORKLOAD_TRIANGLES: usize = 5_000;
const WORKLOAD_VERTICES: usize = 3 * WORKLOAD_TRIANGLES;

#[wasm_bindgen]
pub struct VolumeWorkload {
    renderer: Renderer,
    devices: [d3d::Device; 3],
    target: dd::Surface,
    interleaved: Vec<u8>,
    streams: d3d::StridedVertices,
    triangle_streams: Vec<d3d::StridedVertices>,
    object_triangle: Vec<u8>,
    indices: Vec<u16>,
    vb: d3d::VertexBuffer,
    blocks: [u32; 2],
}

#[wasm_bindgen]
pub async fn setup_volume() -> Result<VolumeWorkload, JsValue> {
    let dd = dd::DirectDraw::new(dd::Version::V7);
    dd.set_cooperative_level(dd::CooperativeLevel::Normal { window: None })
        .map_err(js)?;
    let target = dd
        .create_surface(dd::SurfaceDesc::render_target(
            400,
            200,
            PixelFormat::Argb8888,
        ))
        .map_err(js)?;
    let mut interleaved = Vec::with_capacity(WORKLOAD_VERTICES * 32);
    let mut positions = Vec::with_capacity(WORKLOAD_VERTICES * 16);
    let mut colors = Vec::with_capacity(WORKLOAD_VERTICES * 4);
    let mut indices = Vec::with_capacity(WORKLOAD_VERTICES);
    for i in 0..WORKLOAD_TRIANGLES {
        let x = (4 * (i % 100)) as f32;
        let y = (4 * (i / 100)) as f32;
        let color = 0xff00_0000
            | (((i as u32 * 17 + 1) & 255) << 16)
            | (((i as u32 * 31 + 2) & 255) << 8)
            | ((i as u32 * 47 + 3) & 255);
        for (sx, sy) in [(x, y), (x + 3., y), (x, y + 3.)] {
            for n in [sx, sy, 0.5, 1.] {
                interleaved.extend(n.to_le_bytes());
                positions.extend(n.to_le_bytes());
            }
            interleaved.extend(color.to_le_bytes());
            interleaved.extend([0; 12]); // specular, u, v
            colors.extend(color.to_le_bytes());
        }
        indices.extend([1, 2, 0].map(|offset| (i * 3 + offset) as u16));
    }
    let stream = |bytes, stride| d3d::Stream { bytes, stride };
    let triangle_streams = positions
        .chunks_exact(48)
        .zip(colors.chunks_exact(12))
        .map(|(xyzrhw, diffuse)| d3d::StridedVertices {
            position: Some(stream(xyzrhw.to_vec(), 16)),
            diffuse: Some(stream(diffuse.to_vec(), 4)),
            ..Default::default()
        })
        .collect();
    let mut object_triangle = Vec::with_capacity(3 * 16);
    for (x, y) in [(0_f32, 0_f32), (6.0 / 400.0, 0.), (0., -6.0 / 200.0)] {
        for value in [x, y, 0.5] {
            object_triangle.extend(value.to_le_bytes());
        }
        object_triangle.extend(0xffde7635_u32.to_le_bytes());
    }
    let streams = d3d::StridedVertices {
        position: Some(stream(positions, 16)),
        diffuse: Some(stream(colors, 4)),
        ..Default::default()
    };
    let mut vb = d3d::VertexBuffer::new(d3d::VertexBufferDesc {
        size: 16,
        caps: 0,
        fvf: d3d::FVF_TLVERTEX,
        vertex_count: WORKLOAD_VERTICES as u32,
    })
    .map_err(js)?;
    vb.lock().map_err(js)?.copy_from_slice(&interleaved);
    vb.unlock().map_err(js)?;
    vb.optimize().map_err(js)?;
    let make_device = |version| {
        let mut device = d3d::Device::new(version, target.clone()).map_err(js)?;
        device.set_render_state(22, 1).map_err(js)?;
        Ok::<_, JsValue>(device)
    };
    let mut devices = [
        make_device(d3d::Version::V2)?,
        make_device(d3d::Version::V3)?,
        make_device(d3d::Version::V7)?,
    ];
    let mut blocks = [0; 2];
    for (i, block) in blocks.iter_mut().enumerate() {
        let device = &mut devices[2];
        device.begin_state_block().map_err(js)?;
        device.set_render_state(19, 1).map_err(js)?;
        device.set_render_state(20, 2).map_err(js)?;
        device.set_render_state(27, i as u32).map_err(js)?;
        *block = device.end_state_block().map_err(js)?;
    }
    Ok(VolumeWorkload {
        renderer: Renderer::new(None).await.map_err(js)?,
        devices,
        target,
        interleaved,
        streams,
        triangle_streams,
        object_triangle,
        indices,
        vb,
        blocks,
    })
}

#[wasm_bindgen]
impl VolumeWorkload {
    /// Controls use modes 0–5. Modes 6–10 issue the specified high draw counts,
    /// and 11 repeats the D3D2 TL controls with a changing ambient light state.
    pub fn frame(&mut self, mode: u32, calls: usize) -> Result<(), JsValue> {
        let valid = match mode {
            0 | 11 => matches!(calls, 1 | 100 | 5000),
            1 | 2 | 5 => calls == 100,
            3 | 4 => calls == 1,
            6 | 7 => calls == 10_000,
            8 => calls == 2_000,
            9 | 10 => calls == 4_000,
            _ => false,
        };
        if !valid {
            return Err(js("invalid volume workload"));
        }
        let index = match mode {
            0 | 11 => 0,
            1 | 3 | 6..=8 => 1,
            2 | 4 | 5 | 9 | 10 => 2,
            _ => return Err(js("unknown volume workload")),
        };
        let device = &mut self.devices[index];
        // Restore the state left by the alternating-state workload.
        if index == 2 {
            device.set_render_state(27, 0).map_err(js)?;
        }
        if index == 1 {
            device
                .set_stage_state(0, 1, if mode == 8 { 2 } else { 1 })
                .map_err(js)?;
            if mode == 8 {
                device.set_stage_state(0, 4, 2).map_err(js)?;
                device.set_stage_state(0, 5, 0).map_err(js)?;
            }
        }
        device.begin_scene().map_err(js)?;
        device
            .clear(&mut self.renderer, &[], Some(0xff000000), None, None)
            .map_err(js)?;
        let count = if (6..=10).contains(&mode) {
            3
        } else {
            WORKLOAD_VERTICES / calls
        };
        for i in 0..calls {
            let start = (i * count) % WORKLOAD_VERTICES;
            let p = d3d::Primitive::Triangles;
            if mode == 11 {
                device
                    .set_light_state(2, if i % 2 == 0 { 0xff204060 } else { 0xff907030 })
                    .map_err(js)?;
            }
            match mode {
                0 | 11 => device.draw_legacy(
                    &mut self.renderer,
                    p,
                    d3d::VertexType::Transformed,
                    &self.interleaved[start * 32..(start + count) * 32],
                    count,
                    None,
                ),
                3 | 4 => device.draw_strided(
                    &mut self.renderer,
                    p,
                    0x44,
                    &self.streams,
                    count,
                    Some(&self.indices),
                ),
                7 => device.draw_strided(
                    &mut self.renderer,
                    p,
                    0x44,
                    &self.triangle_streams[i % WORKLOAD_TRIANGLES],
                    3,
                    Some(&[1, 2, 0]),
                ),
                9 => {
                    let mut world = d3d::IDENTITY;
                    world[3][0] = -1.0 + (4.0 * (i % 100) as f32 + 0.25) / 200.0;
                    world[3][1] = 1.0 - (4.0 * (i / 100) as f32 + 0.25) / 100.0;
                    device.set_transform(1, world).map_err(js)?;
                    device.draw_primitive(
                        &mut self.renderer,
                        p,
                        0x42,
                        &self.object_triangle,
                        3,
                        None,
                    )
                }
                _ => {
                    if mode == 8 {
                        // SELECTARG1 alternates diffuse and its complement.
                        device
                            .set_stage_state(0, 2, if i % 2 == 0 { 0 } else { 16 })
                            .map_err(js)?;
                    }
                    if mode == 5 || mode == 10 {
                        device.apply_state_block(self.blocks[i % 2]).map_err(js)?;
                    }
                    device.draw_vertex_buffer(&mut self.renderer, p, &self.vb, start, count, None)
                }
            }
            .map_err(js)?;
        }
        device.end_scene().map_err(js)?;
        Ok(())
    }
    pub fn submit(&mut self) -> Result<(), JsValue> {
        self.renderer.flush().map_err(js)
    }
    pub async fn wait(&mut self) -> Result<(), JsValue> {
        self.renderer.wait().await.map_err(js)
    }
    pub fn set_strided_colors(
        &mut self,
        step: usize,
        end: usize,
        inverted: bool,
    ) -> Result<(), JsValue> {
        if step == 0 || end > self.triangle_streams.len() {
            return Err(js("invalid mutation range"));
        }
        for i in (0..end).step_by(step) {
            let at = i * 3 * 32 + 16;
            let mut color: [u8; 4] = self.interleaved[at..at + 4].try_into().unwrap();
            if inverted {
                for channel in &mut color[..3] {
                    *channel ^= 0xff;
                }
            }
            let diffuse = self.triangle_streams[i].diffuse.as_mut().unwrap();
            for pixel in diffuse.bytes.chunks_exact_mut(4) {
                pixel.copy_from_slice(&color);
            }
        }
        Ok(())
    }

    pub fn set_first_strided_color(&mut self, argb: u32) {
        let diffuse = self.triangle_streams[0].diffuse.as_mut().unwrap();
        for pixel in diffuse.bytes.chunks_exact_mut(4) {
            pixel.copy_from_slice(&argb.to_le_bytes());
        }
    }

    pub fn cached_pipelines(&self) -> usize {
        self.renderer.statistics().cached_pipelines
    }
    pub fn stats(&self) -> Vec<u64> {
        let s = self.renderer.statistics();
        let triangles = self.devices.iter().map(|d| d.statistics().triangles).sum();
        vec![
            triangles,
            s.draws,
            s.render_passes,
            s.batches,
            s.geometry_bytes_uploaded,
            s.readbacks,
            s.geometry_bytes_packed,
            s.static_draws,
            s.geometry_patch_bytes_staged,
            s.geometry_bytes_reused,
        ]
    }
    pub async fn pixels(&mut self) -> Result<Vec<u8>, JsValue> {
        let img = self.target.render_image().map_err(js)?;
        self.renderer.readback(&img).await.map_err(js)?;
        img.try_read(|b| b.to_owned()).map_err(js)
    }
}

fn workload_points<'a>(
    target: &'a Image,
    vertices: &'a [ringdx::graphics::DrawVertex],
) -> ringdx::graphics::Draw<'a> {
    ringdx::graphics::Draw {
        target,
        vertices,
        depth: None,
        indices: &[],
        stages: Default::default(),
        texture_factor: 0,
        fog_color: 0,
        stencil_reference: 0,
        state: ringdx::graphics::DrawState {
            topology: ringdx::graphics::DrawTopology::PointList,
            ..Default::default()
        },
    }
}

#[wasm_bindgen]
impl VolumeWorkload {
    pub async fn verify_static_order(&mut self) -> Result<(), JsValue> {
        use ringdx::graphics::{DrawVertex, RenderError};
        use std::rc::Rc;
        let target = Image::new(4, 1, PixelFormat::Argb8888).map_err(js)?;
        let point = |x: f32, color: [f32; 4]| DrawVertex {
            clip_position: [((x + 0.5) / 2.) - 1., 0., 0.5, 1.],
            color,
            specular_fog: [0., 0., 0., 1.],
            ..Default::default()
        };
        let storage: Rc<[DrawVertex]> =
            Rc::from([point(0., [1., 0., 0., 1.]), point(2., [0., 0., 1., 1.])]);
        if self
            .renderer
            .draw_static(workload_points(&target, &storage[1..]), &storage, 0)
            != Err(RenderError::InvalidCall)
        {
            return Err(js("immutable vertex range accepted unrelated storage"));
        }
        self.renderer
            .draw_static(workload_points(&target, &storage[..1]), &storage, 0)
            .map_err(js)?;
        self.renderer
            .draw(workload_points(&target, &[point(1., [0., 1., 0., 1.])]))
            .map_err(js)?;
        self.renderer
            .draw_static(workload_points(&target, &storage[1..]), &storage, 1)
            .map_err(js)?;
        // Evict the still-queued original native vertex buffer before flushing.
        let mut live = Vec::new();
        for _ in 0..129 {
            let vertices: Rc<[DrawVertex]> = Rc::from([point(3., [1., 1., 0., 1.])]);
            self.renderer
                .draw_static(workload_points(&target, &vertices), &vertices, 0)
                .map_err(js)?;
            live.push(vertices);
        }
        drop((storage, live));
        self.renderer.readback(&target).await.map_err(js)?;
        let expected = [
            0, 0, 255, 255, 0, 255, 0, 255, 255, 0, 0, 255, 0, 255, 255, 255,
        ];
        if !target
            .try_read(|bytes| bytes[..16] == expected)
            .map_err(js)?
        {
            return Err(js("static and streamed draw order changed across eviction"));
        }
        Ok(())
    }
}

#[wasm_bindgen]
impl VolumeWorkload {
    pub async fn verify_fog_and_stage_switches(&mut self) -> Result<(), JsValue> {
        let dd = self.target.creator();
        let target = || {
            dd.create_surface(dd::SurfaceDesc::render_target(3, 1, PixelFormat::Argb8888))
                .map_err(js)
        };
        let fog = target()?;
        let mut v2 = d3d::Device::new(d3d::Version::V2, fog.clone()).map_err(js)?;
        v2.set_render_state(28, 1).map_err(js)?;
        v2.set_render_state(34, 0xff0000ff).map_err(js)?;
        v2.begin_scene().map_err(js)?;
        let mut vertices = Vec::new();
        for (x, f) in [(0f32, 0), (1., 85), (2., 255)] {
            vertices.extend(
                [
                    x.to_bits(),
                    0,
                    0.5f32.to_bits(),
                    1f32.to_bits(),
                    0xffff0000,
                    f << 24,
                    0,
                    0,
                ]
                .map(u32::to_le_bytes)
                .concat(),
            );
        }
        v2.draw_legacy(
            &mut self.renderer,
            d3d::Primitive::Points,
            d3d::VertexType::Transformed,
            &vertices,
            3,
            None,
        )
        .map_err(js)?;
        v2.end_scene().map_err(js)?;
        let fog = fog.render_image().map_err(js)?;
        self.renderer.readback(&fog).await.map_err(js)?;
        let actual = fog.try_read(|b| b.to_vec()).map_err(js)?;
        // Red weighted by specular alpha, blue weighted by its complement.
        if actual != [255, 0, 0, 255, 170, 0, 85, 255, 0, 0, 255, 255] {
            return Err(js(format!("D3D2 fog {actual:?}")));
        }

        let a = target()?;
        let b = target()?;
        let mut d = d3d::Device::new(d3d::Version::V3, a.clone()).map_err(js)?;
        let texture = |pixel: [u8; 4]| -> Result<_, JsValue> {
            let t = dd
                .create_surface(dd::SurfaceDesc {
                    managed: true,
                    ..dd::SurfaceDesc::texture(1, 1, PixelFormat::Argb8888)
                })
                .map_err(js)?;
            t.texture_image()
                .map_err(js)?
                .try_write(|b| b.copy_from_slice(&pixel))
                .map_err(js)?;
            Ok(t)
        };
        let first = texture([16, 32, 64, 255])?;
        let second = texture([8, 16, 32, 255])?;
        d.set_texture(0, Some(&first)).map_err(js)?;
        d.set_texture(1, Some(&second)).map_err(js)?;
        for (stage, key, value) in [
            (0, 1, 2),
            (0, 2, 2),
            (0, 12, 4),
            (0, 15, 0xff112233),
            (1, 2, 2),
            (1, 3, 1),
            (1, 4, 2),
            (1, 5, 1),
        ] {
            d.set_stage_state(stage, key, value).map_err(js)?;
        }
        let draw = |d: &mut d3d::Device, gpu: &mut Renderer| -> Result<(), JsValue> {
            for (x, op, u) in [(0f32, 1, 0.5f32), (1., 7, 0.5), (2., 7, -1.)] {
                d.set_stage_state(1, 1, op).map_err(js)?;
                if d.validate_device().map_err(js)? != 1 {
                    return Err(js("stage pass count"));
                }
                let p = [
                    x.to_bits(),
                    0,
                    0.5f32.to_bits(),
                    1f32.to_bits(),
                    0xffffffff,
                    0,
                    u.to_bits(),
                    0,
                ]
                .map(u32::to_le_bytes)
                .concat();
                d.draw_primitive(gpu, d3d::Primitive::Points, d3d::FVF_TLVERTEX, &p, 1, None)
                    .map_err(js)?;
            }
            Ok(())
        };
        d.begin_scene().map_err(js)?;
        let before = self.renderer.statistics().readbacks;
        draw(&mut d, &mut self.renderer)?;
        d.evict_managed_textures(&mut self.renderer).map_err(js)?;
        if self
            .renderer
            .image_resident(&first.texture_image().map_err(js)?)
        {
            return Err(js("managed texture survived explicit eviction"));
        }
        // The old target has queued writes. Change both target and source bytes.
        d.set_render_target(b.clone()).map_err(js)?;
        first
            .texture_image()
            .map_err(js)?
            .try_write(|bytes| bytes[0] = 48)
            .map_err(js)?;
        draw(&mut d, &mut self.renderer)?;
        d.end_scene().map_err(js)?;
        if self.renderer.statistics().readbacks != before {
            return Err(js("stage switch read back target"));
        }
        for (surface, blue) in [(a, 16), (b, 48)] {
            let image = surface.render_image().map_err(js)?;
            self.renderer.readback(&image).await.map_err(js)?;
            let actual = image.try_read(|b| b.to_vec()).map_err(js)?;
            // Stage zero alone, ADD with implicit second UVs, then ADD after border sampling.
            if actual != [blue, 32, 64, 255, blue + 8, 48, 96, 255, 59, 50, 49, 255] {
                return Err(js(format!("two-stage texture switch {actual:?}")));
            }
        }
        Ok(())
    }
}

mod retained_metrics {
    include!("retained_metrics.rs");
}
