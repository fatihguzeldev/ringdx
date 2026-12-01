#[wasm_bindgen]
impl Probe {
    pub async fn verify_polygon_fill(&mut self) -> Result<(), JsValue> {
        use d3d::programmed::{
            BufferKind, Factory, IndexedRange, LockFlags, Pool, PresentationParameters, Primitive,
            SurfaceKind, Usage, Version,
        };
        let mut device = Factory::new(Version::D3d9)
            .create_device(
                1,
                1,
                PresentationParameters::windowed(10, 10, PixelFormat::Argb8888),
            )
            .map_err(js)?;
        let target = device.back_buffer(0).map_err(js)?;
        let read = device
            .create_surface(
                10,
                10,
                PixelFormat::Argb8888,
                SurfaceKind::Plain,
                Pool::SystemMemory,
                true,
            )
            .map_err(js)?;
        let vb = device
            .create_vertex_buffer(80, Usage(0), 0, Pool::Managed)
            .map_err(js)?;
        let mut vertices = vb.lock(0, 0, LockFlags(0)).map_err(js)?;
        for ((x, y), record) in [(2., 2.), (7., 2.), (2., 7.), (7., 7.)]
            .into_iter()
            .zip(vertices.bytes_mut().map_err(js)?.chunks_exact_mut(20))
        {
            for (v, word) in [x, y, 0.5f32, 1.]
                .into_iter()
                .zip(record.chunks_exact_mut(4))
            {
                word.copy_from_slice(&v.to_le_bytes());
            }
            record[16..].copy_from_slice(&0xff404040u32.to_le_bytes());
        }
        vertices.unlock().map_err(js)?;
        let ib = device
            .create_buffer(BufferKind::Index16, 10, Usage(0), Pool::Managed)
            .map_err(js)?;
        let mut indices = ib.lock(0, 0, LockFlags(0)).map_err(js)?;
        for (v, word) in [u16::MAX, 2, 3, 4, 5]
            .into_iter()
            .zip(indices.bytes_mut().map_err(js)?.chunks_exact_mut(2))
        {
            word.copy_from_slice(&v.to_le_bytes());
        }
        indices.unlock().map_err(js)?;
        device.set_fvf(0x44).map_err(js)?;
        device.set_stream(0, Some(&vb), 0, 20).map_err(js)?;
        device.set_indices(Some(&ib), 0).map_err(js)?;
        device.set_render_state(7, 0).map_err(js)?;
        device.set_render_state(137, 0).map_err(js)?;
        device.set_viewport([1, 1, 8, 8], [0., 1.]).map_err(js)?;
        let range = IndexedRange {
            base_vertex: -2,
            min_vertex: 2,
            vertex_count: 4,
            start_index: 1,
        };
        for (fill, cull, endpoints) in [
            (3, 3, None),
            (2, 3, None),
            (1, 3, None),
            (2, 2, None),
            (1, 2, None),
            (2, 3, Some(true)),
            (2, 3, Some(false)),
        ] {
            device
                .set_render_state(27, u32::from(endpoints.is_some()))
                .map_err(js)?;
            device.set_render_state(19, 2).map_err(js)?;
            device.set_render_state(20, 2).map_err(js)?;
            device
                .set_render_state(16, u32::from(endpoints.unwrap_or(true)))
                .map_err(js)?;
            device.set_render_state(8, fill).map_err(js)?;
            device.set_render_state(22, cull).map_err(js)?;
            device
                .clear(&mut self.renderer, &[], Some([0.; 4]), None, None)
                .map_err(js)?;
            device.begin_scene().map_err(js)?;
            device
                .draw_indexed_primitive(
                    &mut self.renderer,
                    if endpoints.is_some() {
                        Primitive::Triangles
                    } else {
                        Primitive::TriangleStrip
                    },
                    range,
                    if endpoints.is_some() { 1 } else { 2 },
                )
                .map_err(js)?;
            device.end_scene().map_err(js)?;
            device
                .get_render_target_data(&mut self.renderer, &target, &read)
                .await
                .map_err(js)?;
            let pitch = read.image().pitch() as usize;
            read.image()
                .try_read(|bytes| {
                    let lit = |x: usize, y: usize| bytes[y * pitch + x * 4] != 0;
                    if let Some(last) = endpoints {
                        let hits = if last { 128 } else { 64 };
                        return [(2, 2), (7, 2), (2, 7)]
                            .into_iter()
                            .all(|(x, y): (usize, usize)| bytes[y * pitch + x * 4] == hits);
                    }
                    if cull == 2 {
                        return !bytes.chunks_exact(4).any(|p| p[0] != 0);
                    }
                    match fill {
                        1 => {
                            [(2, 2), (7, 2), (2, 7), (7, 7)]
                                .into_iter()
                                .all(|(x, y)| lit(x, y))
                                && bytes.chunks_exact(4).filter(|p| p[0] != 0).count() == 4
                        }
                        2 => {
                            [(4, 2), (2, 4), (7, 4), (4, 7), (5, 4)]
                                .into_iter()
                                .all(|(x, y)| lit(x, y))
                                && !lit(3, 3)
                                && !lit(6, 6)
                        }
                        _ => lit(3, 3) && lit(6, 6) && !lit(0, 0),
                    }
                })
                .map_err(js)?
                .then_some(())
                .ok_or_else(|| {
                    js(format!(
                        "polygon fill {fill}, culling {cull}, last pixel {endpoints:?}"
                    ))
                })?;
        }
        // A 16-bit D3D9 strip may address vertex 65535. The two bases draw
        // opposite halves of the square so dropping base +1 also fails.
        let sparse = device
            .create_vertex_buffer(65537 * 20, Usage(0), 0, Pool::Managed)
            .map_err(js)?;
        let source = vb.snapshot().map_err(js)?;
        let mut lock = sparse.lock(0, 0, LockFlags(0)).map_err(js)?;
        let bytes = lock.bytes_mut().map_err(js)?;
        for (dest, src) in [(0, 0), (65535, 1), (2, 2), (1, 3), (65536, 2), (3, 1)] {
            bytes[dest * 20..(dest + 1) * 20].copy_from_slice(&source[src * 20..(src + 1) * 20]);
        }
        lock.unlock().map_err(js)?;
        let mut lock = ib.lock(2, 6, LockFlags(0)).map_err(js)?;
        lock.bytes_mut()
            .map_err(js)?
            .copy_from_slice(&[0, 0, 255, 255, 2, 0]);
        lock.unlock().map_err(js)?;
        device.set_stream(0, Some(&sparse), 0, 20).map_err(js)?;
        device.set_render_state(8, 3).map_err(js)?;
        device.set_render_state(22, 1).map_err(js)?;
        device.set_render_state(27, 0).map_err(js)?;
        for base in [0, 1] {
            device
                .clear(&mut self.renderer, &[], Some([0.; 4]), None, None)
                .map_err(js)?;
            device.begin_scene().map_err(js)?;
            device
                .draw_indexed_primitive(
                    &mut self.renderer,
                    Primitive::TriangleStrip,
                    IndexedRange {
                        base_vertex: base,
                        min_vertex: 0,
                        vertex_count: 65536,
                        start_index: 1,
                    },
                    1,
                )
                .map_err(js)?;
            device.end_scene().map_err(js)?;
            device
                .get_render_target_data(&mut self.renderer, &target, &read)
                .await
                .map_err(js)?;
            let pitch = read.image().pitch() as usize;
            let sides = read
                .image()
                .try_read(|bytes| [3usize, 6].map(|n| bytes[n * pitch + n * 4] != 0))
                .map_err(js)?;
            if sides != [base == 0, base == 1] {
                return Err(js(format!(
                    "u16 strip vertex 65535 with base {base}: {sides:?}"
                )));
            }
        }
        Ok(())
    }
}
