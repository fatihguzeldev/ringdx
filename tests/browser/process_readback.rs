#[wasm_bindgen]
impl Probe {
    pub async fn verify_process_readback(&mut self) -> Result<(), JsValue> {
        use d3d::programmed::{
            BufferCreate, BufferKind, Error, Factory, LockFlags, Pool, PresentationParameters,
            SharedResources, TextureKind, Usage, Version,
        };
        use ringdx::shaders::ShaderStage;
        let factory = Factory::new(Version::D3d9Ex);
        let p = PresentationParameters::windowed(2, 2, PixelFormat::Argb8888);
        let mut owner = factory.create_device(1, 1, p).map_err(js)?;
        let mut d = factory.create_device(1, 2, p).map_err(js)?;
        let mut registry = SharedResources::new();
        let mut token = 0;
        let desc = BufferCreate {
            kind: BufferKind::Vertex,
            bytes: 20,
            usage: Usage(0),
            fvf: 0,
            pool: Pool::Default,
        };
        let published = owner
            .create_buffer_with_handle(&mut registry, desc, Some(&mut token))
            .map_err(js)?;
        let destination = d
            .create_buffer_with_handle(&mut registry, desc, Some(&mut token))
            .map_err(js)?;
        {
            let mut initial = published.lock(0, 0, LockFlags(0)).map_err(js)?;
            initial.bytes_mut().map_err(js)?.fill(0xa5);
            initial.unlock().map_err(js)?;
        }
        if destination.lock(0, 0, LockFlags(0)).is_ok() {
            return Err(js("imported buffer allowed guest lock"));
        }
        d.set_fvf(2).map_err(js)?;
        let source = d
            .create_vertex_buffer(12, Usage(0), 0, Pool::Default)
            .map_err(js)?;
        d.set_stream(0, Some(&source), 0, 12).map_err(js)?;
        let code = [
            0xfffe0300u32,
            0x0200001f,
            0x80000000,
            0x900f0000, // dcl_position v0
            0x0200001f,
            0x90000000,
            0xa00f0800, // dcl_2d s0
            0x0200001f,
            0x80000000,
            0xe00f0000, // dcl_position o0
            0x0200001f,
            0x8000000a,
            0xe00f0001, // dcl_color o1
            0x02000001,
            0xe00f0000,
            0x90e40000, // mov o0,v0
            0x0300005f,
            0x800f0000,
            0xa0e40000,
            0xa0e40800, // texldl r0,c0,s0
            0x02000001,
            0xe00f0001,
            0x80e40000,
            0xffff,
        ]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect::<Vec<_>>();
        let shader = d.create_shader(ShaderStage::Vertex, &code).map_err(js)?;
        d.set_shader(ShaderStage::Vertex, Some(&shader))
            .map_err(js)?;
        d.set_float_constants(ShaderStage::Vertex, 0, &[[0.5, 0.5, 0., 0.]])
            .map_err(js)?;
        let output = d
            .create_vertex_declaration(&[
                0, 0, 0, 0, 3, 0, 9, 0, // float4 POSITIONT0
                0, 0, 16, 0, 4, 0, 10, 0, // D3DCOLOR COLOR0
                255, 0, 0, 0, 17, 0, 0, 0,
            ])
            .map_err(js)?;
        let mut images = Vec::new();
        for (slot, color) in [(257, 0xff2080e0), (258, 0xff11ee33)] {
            let texture = d
                .create_texture(
                    TextureKind::Texture2D,
                    2,
                    2,
                    1,
                    1,
                    PixelFormat::Argb8888,
                    Usage(Usage::RENDER_TARGET),
                    Pool::Default,
                )
                .map_err(js)?;
            let surface = texture.surface(0, 0).map_err(js)?;
            d.color_fill(&mut self.renderer, &surface, None, color)
                .map_err(js)?;
            d.set_texture(slot, Some(&texture)).map_err(js)?;
            images.push(surface);
        }
        let before = self.renderer.statistics().readbacks;
        let busy = d
            .process_vertices_on(
                &mut self.renderer,
                0,
                0,
                1,
                &destination,
                Some(&output),
                LockFlags::DO_NOT_WAIT,
            )
            .await;
        if busy != Err(Error::WAS_STILL_DRAWING)
            || published.snapshot().map_err(js)?.as_ref() != [0xa5; 20]
            || self.renderer.statistics().readbacks != before
        {
            return Err(js(
                "nonblocking ProcessVertices changed its output or scheduled a readback",
            ));
        }
        d.process_vertices_on(&mut self.renderer, 0, 0, 1, &destination, Some(&output), 0)
            .await
            .map_err(js)?;
        let bytes = published.snapshot().map_err(js)?;
        if bytes[16..] != [0xe0, 0x80, 0x20, 0xff]
            || self.renderer.statistics().readbacks != before + 1
            || images[1].image().cpu_is_current()
        {
            return Err(js((
                "ProcessVertices sampled the wrong texture or read unused storage",
                bytes[16..].to_vec(),
            )));
        }
        Ok(())
    }
}
