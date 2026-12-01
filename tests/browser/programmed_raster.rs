#[wasm_bindgen]
impl Probe {
    pub async fn verify_d3d9_blend_stencil(&mut self) -> Result<(), JsValue> {
        use PixelFormat as F;
        use d3d::programmed::{
            Factory, LockFlags, Pool, PresentationParameters, Primitive, SurfaceKind, Version,
        };
        let mut d = Factory::new(Version::D3d9Ex)
            .create_device(1, 1, PresentationParameters::windowed(2, 2, F::Argb8888))
            .map_err(js)?;
        let depth = d
            .create_surface(2, 2, F::Z24S8, SurfaceKind::Depth, Pool::Default, false)
            .map_err(js)?;
        d.set_depth_stencil(Some(&depth)).map_err(js)?;
        d.clear(&mut self.renderer, &[], Some([0.; 4]), Some(1.), Some(0))
            .map_err(js)?;
        d.set_fvf(0x44).map_err(js)?;
        for (k, v) in [
            (7, 0),
            (22, 1),
            (137, 0),
            (27, 1),
            (19, 14),
            (20, 1),
            (193, 0x40802010),
            (52, 1),
            (55, 3),
            (57, 0x35),
            (185, 1),
            (188, 7),
        ] {
            d.set_render_state(k, v).map_err(js)?;
        }
        let verts = [[-1., -1.], [8., -1.], [-1., 8.]];
        d.begin_scene().map_err(js)?;
        for reverse in [false, true] {
            let mut bytes = Vec::new();
            for i in if reverse { [0, 2, 1] } else { [0, 1, 2] } {
                let [x, y] = verts[i];
                bytes.extend([x, y, 0.5, 1.].into_iter().flat_map(f32::to_le_bytes));
                bytes.extend(u32::MAX.to_le_bytes());
            }
            d.draw_primitive_up(&mut self.renderer, Primitive::Triangles, 1, &bytes, 20)
                .map_err(js)?;
        }
        d.end_scene().map_err(js)?;
        let color = d
            .create_surface(
                2,
                2,
                F::Argb8888,
                SurfaceKind::Plain,
                Pool::SystemMemory,
                true,
            )
            .map_err(js)?;
        d.get_render_target_data(&mut self.renderer, &d.back_buffer(0).map_err(js)?, &color)
            .await
            .map_err(js)?;
        if !color
            .image()
            .try_read(|p| p.chunks_exact(4).all(|p| p == [16, 32, 128, 64]))
            .map_err(js)?
        {
            return Err(js("incorrect D3DRS_BLENDFACTOR color/alpha"));
        }
        let stencil = d
            .create_surface(
                2,
                2,
                F::Stencil8Lockable,
                SurfaceKind::Plain,
                Pool::SystemMemory,
                true,
            )
            .map_err(js)?;
        d.update_surface(&mut self.renderer, &depth, None, &stencil, [0, 0])
            .await
            .map_err(js)?;
        let sm = stencil
            .lock(None, LockFlags(LockFlags::READ_ONLY))
            .map_err(js)?;
        if sm.bytes()[0] != 0x36 {
            return Err(js(format!(
                "two-sided stencil expected 0x36, got {}",
                sm.bytes()[0]
            )));
        }
        Ok(())
    }
    pub async fn verify_d3d9_sampler_borders(&mut self) -> Result<(), JsValue> {
        use d3d::programmed::{
            Factory, LockFlags, Pool, PresentationParameters, Primitive, SurfaceKind, TextureKind,
            Usage, Version,
        };
        let mut d = Factory::new(Version::D3d9)
            .create_device(
                1,
                1,
                PresentationParameters::windowed(2, 2, PixelFormat::Argb8888),
            )
            .map_err(js)?;
        let color = d.back_buffer(0).map_err(js)?;
        let read = d
            .create_surface(
                2,
                2,
                PixelFormat::Argb8888,
                SurfaceKind::Plain,
                Pool::SystemMemory,
                true,
            )
            .map_err(js)?;
        let t = d
            .create_texture(
                TextureKind::Texture2D,
                2,
                1,
                1,
                2,
                PixelFormat::Argb8888,
                Usage(0),
                Pool::Managed,
            )
            .map_err(js)?;
        t.surface(0, 0)
            .map_err(js)?
            .image()
            .try_write(|p| p[..8].copy_from_slice(&[0, 0, 255, 255, 0, 255, 0, 255]))
            .map_err(js)?;
        t.surface(1, 0)
            .map_err(js)?
            .image()
            .try_write(|p| p[..4].copy_from_slice(&[255, 0, 0, 255]))
            .map_err(js)?;
        d.set_fvf(0x104).map_err(js)?;
        d.set_texture(0, Some(&t)).map_err(js)?;
        for (k, v) in [(22, 1), (7, 0), (14, 0), (137, 0)] {
            d.set_render_state(k, v).map_err(js)?;
        }
        for k in [1, 4] {
            d.set_stage_state(0, k, 2).map_err(js)?;
        }
        d.set_sampler_state(0, 4, 0x40802010).map_err(js)?;
        let vb = d
            .create_vertex_buffer(72, Usage(0), 0, Pool::Managed)
            .map_err(js)?;
        d.set_stream(0, Some(&vb), 0, 24).map_err(js)?;
        let mut previous_u = None;
        for (address, filter, u, first, resource_lod, expected) in [
            (4, 1, -0.25f32, 0, 0, [16, 32, 128, 64]),
            (4, 2, 0., 0, 0, [8, 16, 192, 160]),
            (5, 1, -0.75, 0, 0, [0, 255, 0, 255]),
            (5, 1, -0.75, 0, u32::MAX, [255, 0, 0, 255]),
            (5, 1, -0.75, 0, 0, [0, 255, 0, 255]),
            (4, 2, 0.5, 1, 0, [255, 0, 0, 255]),
        ] {
            for (k, v) in [
                (1, address),
                (2, 3),
                (5, filter),
                (6, filter),
                (7, 2),
                (9, first),
            ] {
                if d.sampler_state(0, k).map_err(js)? != v {
                    d.set_sampler_state(0, k, v).map_err(js)?;
                }
            }
            if previous_u != Some(u) {
                let vertices: Vec<u8> = [[-1., -1.], [-1., 6.], [6., -1.]]
                    .into_iter()
                    .flat_map(|[x, y]| [x, y, 0.5, 1., u, 0.5])
                    .flat_map(f32::to_le_bytes)
                    .collect();
                let mut lock = vb.lock(0, 0, LockFlags(0)).map_err(js)?;
                lock.bytes_mut().map_err(js)?.copy_from_slice(&vertices);
                lock.unlock().map_err(js)?;
                previous_u = Some(u);
            }
            t.set_lod(resource_lod);
            d.begin_scene().map_err(js)?;
            d.draw_primitive(&mut self.renderer, Primitive::Triangles, 0, 1)
                .map_err(js)?;
            d.end_scene().map_err(js)?;
            d.get_render_target_data(&mut self.renderer, &color, &read)
                .await
                .map_err(js)?;
            let sample = read
                .image()
                .try_read(|p| <[u8; 4]>::try_from(&p[..4]).unwrap())
                .map_err(js)?;
            if !sample.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 1) {
                return Err(js(format!(
                    "sampler address {address}, filter {filter}, u {u}, stage mip {first}, resource LOD {resource_lod}: {sample:?}, expected {expected:?}"
                )));
            }
        }
        Ok(())
    }
    pub async fn verify_clipped_point_and_mrt_clear(&mut self) -> Result<(), JsValue> {
        use d3d::programmed::{
            Factory, LockFlags, Pool, PresentationParameters, Primitive, SdkProfile, SurfaceKind,
        };
        let factory = Factory::for_renderer(SdkProfile::D3d9, Default::default(), &self.renderer);
        let mut d = factory
            .create_device(
                1,
                1,
                PresentationParameters::windowed(8, 8, PixelFormat::Argb8888),
            )
            .map_err(js)?;
        let first = d.back_buffer(0).map_err(js)?;
        let second = d
            .create_surface(
                8,
                8,
                PixelFormat::Argb8888,
                SurfaceKind::RenderTarget,
                Pool::Default,
                true,
            )
            .map_err(js)?;
        d.set_render_target(1, Some(&second)).map_err(js)?;
        d.clear(&mut self.renderer, &[], Some([0.; 4]), None, None)
            .map_err(js)?;
        d.set_render_state(174, 1).map_err(js)?;
        d.set_viewport([1, 1, 6, 5], [0., 1.]).map_err(js)?;
        d.set_scissor(Rect {
            left: 0,
            top: 2,
            right: 3,
            bottom: 8,
        })
        .map_err(js)?;
        d.clear(&mut self.renderer, &[], Some([1., 0., 0., 1.]), None, None)
            .map_err(js)?;
        let second_pixels = d
            .lock_surface(
                &mut self.renderer,
                &second,
                None,
                LockFlags(LockFlags::READ_ONLY),
            )
            .await
            .map_err(js)?;
        for (i, p) in second_pixels.bytes().chunks_exact(4).enumerate() {
            let red = (1..3).contains(&(i % 8)) && (2..6).contains(&(i / 8));
            if p != if red { [0, 0, 255, 255] } else { [0; 4] } {
                return Err(js(format!("second render target clear mismatch at {i}")));
            }
        }
        second_pixels.unlock().map_err(js)?;
        d.set_render_target(1, None).map_err(js)?;
        d.set_viewport([0, 0, 8, 8], [0., 1.]).map_err(js)?;
        for (k, v) in [
            (174, 0),
            (22, 1),
            (137, 0),
            (7, 0),
            (14, 0),
            (154, 1f32.to_bits()),
            (157, 1),
            (158, 4f32.to_bits()),
            (152, 1),
        ] {
            d.set_render_state(k, v).map_err(js)?;
        }
        d.set_clip_plane(0, [1., 0., 0., 0.]).map_err(js)?;
        d.set_fvf(0x42).map_err(js)?;
        let mut bytes: Vec<_> = [0f32, 0., 0.5]
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .collect();
        bytes.extend(u32::MAX.to_le_bytes());
        d.begin_scene().map_err(js)?;
        d.draw_primitive_up(&mut self.renderer, Primitive::Points, 1, &bytes, 16)
            .map_err(js)?;
        d.end_scene().map_err(js)?;
        let read = d
            .create_surface(
                8,
                8,
                PixelFormat::Argb8888,
                SurfaceKind::Plain,
                Pool::SystemMemory,
                true,
            )
            .map_err(js)?;
        d.get_render_target_data(&mut self.renderer, &first, &read)
            .await
            .map_err(js)?;
        let colors = read
            .image()
            .try_read(|p| {
                [1, 3, 5, 7]
                    .map(|x| <[u8; 4]>::try_from(&p[(4 * 8 + x) * 4..(4 * 8 + x + 1) * 4]).unwrap())
            })
            .map_err(js)?;
        if colors != [[0, 0, 255, 255], [0; 4], [255; 4], [0; 4]] {
            return Err(js(format!(
                "partial user clip plane or primary MRT clear mismatch: {colors:?}"
            )));
        }
        Ok(())
    }

    pub async fn verify_d3d9_depth_bias(&mut self) -> Result<(), JsValue> {
        use d3d::programmed::{
            Factory, Pool, PresentationParameters, Primitive, SurfaceKind, Version,
        };
        let mut d = Factory::new(Version::D3d9Ex)
            .create_device(
                1,
                1,
                PresentationParameters::windowed(2, 2, PixelFormat::Argb8888),
            )
            .map_err(js)?;
        let z = d
            .create_surface(
                2,
                2,
                PixelFormat::Z24S8,
                SurfaceKind::Depth,
                Pool::Default,
                false,
            )
            .map_err(js)?;
        let read = d
            .create_surface(
                2,
                2,
                PixelFormat::Z32FloatLockable,
                SurfaceKind::Plain,
                Pool::SystemMemory,
                true,
            )
            .map_err(js)?;
        d.set_depth_stencil(Some(&z)).map_err(js)?;
        d.set_fvf(0x44).map_err(js)?;
        for (k, v) in [(22, 1), (7, 1), (14, 1), (137, 0)] {
            d.set_render_state(k, v).map_err(js)?;
        }
        let mut vertices = Vec::new();
        for [x, y, z] in [[-1., -1., 0.1], [7., -1., 0.7], [-1., 7., 0.1]] {
            vertices.extend([x, y, z, 1.].into_iter().flat_map(f32::to_le_bytes));
            vertices.extend(u32::MAX.to_le_bytes());
        }
        let mut previous = 0.;
        for (bias, slope) in [(0.0f32, 0.0f32), (0.125, 2.)] {
            d.set_render_state(195, bias.to_bits()).map_err(js)?;
            d.set_render_state(175, slope.to_bits()).map_err(js)?;
            d.clear(&mut self.renderer, &[], None, Some(1.), None)
                .map_err(js)?;
            d.begin_scene().map_err(js)?;
            d.draw_primitive_up(&mut self.renderer, Primitive::Triangles, 1, &vertices, 20)
                .map_err(js)?;
            d.end_scene().map_err(js)?;
            d.update_surface(&mut self.renderer, &z, None, &read, [0, 0])
                .await
                .map_err(js)?;
            let z = read
                .image()
                .try_read(|p| f32::from_le_bytes(p[..4].try_into().unwrap()))
                .map_err(js)?;
            if bias != 0. && (z - previous - 0.275).abs() > 0.00002 {
                return Err(js(format!(
                    "depth bias expected 0.275, got {}",
                    z - previous
                )));
            }
            previous = z;
        }
        // The very same shader must compile both against an attached Z surface and without one.
        use ringdx::shaders::ShaderStage::Pixel;
        let shader = d
            .create_shader(
                Pixel,
                &shader_words(&[
                    0xffff0200, 0x02000001, 0x90010800, 0xa0000000, 0x02000001, 0x800f0800,
                    0xa0e40001, 0xffff,
                ]),
            )
            .map_err(js)?;
        d.set_shader(Pixel, Some(&shader)).map_err(js)?;
        d.set_render_state(23, 1).map_err(js)?; // NEVER rejects every fragment while Z is attached.
        let color = d.back_buffer(0).map_err(js)?;
        for target in [Some(&z), None, Some(&z)] {
            d.set_depth_stencil(target).map_err(js)?;
            d.set_float_constants(Pixel, 0, &[[0.25; 4], [1., 0., 0., 1.]])
                .map_err(js)?;
            d.clear(&mut self.renderer, &[], Some([0.; 4]), None, None)
                .map_err(js)?;
            d.begin_scene().map_err(js)?;
            d.draw_primitive_up(&mut self.renderer, Primitive::Triangles, 1, &vertices, 20)
                .map_err(js)?;
            d.end_scene().map_err(js)?;
            self.renderer.readback(color.image()).await.map_err(js)?;
            let expected = if target.is_some() {
                [0; 4]
            } else {
                [0, 0, 255, 255]
            };
            if !color
                .image()
                .try_read(|p| p.chunks_exact(4).all(|v| v == expected))
                .map_err(js)?
            {
                return Err(js(
                    "pixel shader depth output lost color after switching depth attachments",
                ));
            }
        }
        Ok(())
    }
}
