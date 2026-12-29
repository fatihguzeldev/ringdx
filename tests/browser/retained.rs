mod retained_guest {
    include!("../support/retained_host.rs");
}

#[wasm_bindgen]
impl Probe {
    pub async fn verify_retained(&mut self) -> Result<(), JsValue> {
        use d3d::retained::{self as rm, xfile};
        struct Files(Vec<u8>);
        impl xfile::Files for Files {
            fn open(&mut self, source: xfile::Source<'_>) -> rm::Result<Box<dyn std::io::Read>> {
                if !matches!(source, xfile::Source::File("triangle.x")) {
                    return Err(rm::Error::FILE_NOT_FOUND);
                }
                Ok(Box::new(std::io::Cursor::new(std::mem::take(&mut self.0))))
            }
        }
        let factory = rm::Direct3DRMCreate()
            .map_err(js)?
            .query_interface(rm::Class::Factory.iids()[2])
            .map_err(js)?;
        let root = factory.create_frame(None).map_err(js)?;
        let node = factory.create_frame(Some(&root)).map_err(js)?;
        node.set_name("Node").map_err(js)?;
        let mesh = factory.create_mesh_builder().map_err(js)?;
        mesh.add_vertices(&[[-1., -1., 2.], [0., 1., 2.], [1., -1., 2.]])
            .map_err(js)?;
        let material = factory
            .create_material(d3d::Material {
                diffuse: [1., 0., 0., 1.],
                ..Default::default()
            })
            .map_err(js)?;
        let corners = [0, 1, 2].map(|vertex| rm::Corner {
            vertex,
            normal: Some([0., 0., -1.]),
            uv: [[0., 0.], [0.5, 1.], [1., 0.]][vertex],
        });
        mesh.add_face(
            &corners,
            rm::Appearance {
                material: Some(material),
                texture: None,
            },
        )
        .map_err(js)?;
        node.add_visual(rm::Visual::Mesh(mesh)).map_err(js)?;
        let mut roots = vec![root.clone()];
        for format in [
            xfile::Format::Text,
            xfile::Format::Binary,
            xfile::Format::Compressed,
        ] {
            let mut file = Files(Vec::new());
            root.save_x(format, 15, &mut file.0).map_err(js)?;
            let scene = factory
                .load(
                    xfile::Source::File("triangle.x"),
                    xfile::Selection::All,
                    0,
                    &mut file,
                )
                .map_err(js)?;
            roots.push(scene.root);
        }
        let dd = dd::DirectDraw::new(dd::Version::V7);
        dd.set_cooperative_level(dd::CooperativeLevel::Exclusive { window: 1 })
            .map_err(js)?;
        verify_guest_texture_mips(&mut self.renderer, &dd).await?;
        let front = dd
            .create_surface(dd::SurfaceDesc::flip_chain(
                32,
                32,
                PixelFormat::Argb8888,
                1,
            ))
            .map_err(js)?;
        let back = front.back_buffer(0).map_err(js)?;
        let device = factory.device_from_surface(&back).map_err(js)?;
        let camera = factory.create_frame(None).map_err(js)?;
        let view = factory
            .create_viewport(&device, &camera, d3d::Viewport::full(32, 32))
            .map_err(js)?;
        let mut guest_source = Vec::new();
        root.save_x(xfile::Format::Compressed, 15, &mut guest_source)
            .map_err(js)?;
        let mut expected = None;
        for (source, root) in roots.into_iter().enumerate() {
            let before = self.renderer.statistics().readbacks;
            let first = back.render_image().map_err(js)?.id();
            let mut face = None;
            for (step, background) in [0xff00_ff00u32, 0xff00_00ff].into_iter().enumerate() {
                let center = 16. + 6. * step as f32;
                root.set_position([0.75 * step as f32, 0., 0.])
                    .map_err(js)?;
                root.set_background(background);
                view.clear(&mut self.renderer, &root, 7).map_err(js)?;
                let stats = view.render(&mut self.renderer, &root).map_err(js)?;
                device.update().map_err(js)?;
                let hits = view.pick(&root, center, 16., 28).map_err(js)?;
                let [hit] = hits.as_slice() else {
                    return Err(js(format!("retained hits {hits:?}")));
                };
                let id = hit
                    .face
                    .as_ref()
                    .ok_or_else(|| js("missing picked face"))?
                    .id();
                if stats.triangles != 1
                    || stats.draws != 1
                    || hit.frame.name() != "Node"
                    || hit.color != Some([1., 0., 0., 1.])
                    || hit.normal != Some([0., 0., -1.])
                    || !hit
                        .uv
                        .is_some_and(|uv| uv.iter().all(|v| (v - 0.5).abs() < 0.0001))
                    || face.replace(id).is_some_and(|old| old != id)
                    || !view
                        .pick(&root, 38. - center, 16., 0)
                        .map_err(js)?
                        .is_empty()
                {
                    return Err(js(format!(
                        "retained scene {source} step {step} {stats:?} {hit:?}"
                    )));
                }
                if step == 0
                    && (front.flip(None).map_err(js)?.id() != first
                        || back.render_image().map_err(js)?.id() == first)
                {
                    return Err(js("retained flip did not rotate the bound back buffer"));
                }
            }
            if self.renderer.statistics().readbacks != before {
                return Err(js("retained pick or flip read back GPU pixels"));
            }
            let mut frames = Vec::new();
            for (surface, center, background) in
                [(&front, 16usize, 0xff00_ff00u32), (&back, 22, 0xff00_00ff)]
            {
                let image = surface.backing_image().map_err(js)?;
                self.renderer.readback(&image).await.map_err(js)?;
                let pixels = image
                    .try_read(|bytes| {
                        bytes
                            .chunks_exact(image.pitch() as usize)
                            .take(32)
                            .flat_map(|row| {
                                row[..128]
                                    .chunks_exact(4)
                                    .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
                            })
                            .collect::<Vec<_>>()
                    })
                    .map_err(js)?;
                for y in 15..=17 {
                    for (x, color) in [
                        (center, 0xffff0000),
                        (38 - center, background),
                        (0, background),
                        (31, background),
                    ] {
                        if pixels[y * 32 + x] != color {
                            return Err(js(format!(
                                "retained scene {source} ({x},{y}) got {:08x} expected {color:08x}",
                                pixels[y * 32 + x]
                            )));
                        }
                    }
                }
                frames.extend(pixels);
            }
            if expected.get_or_insert_with(|| frames.clone()) != &frames {
                return Err(js(format!(
                    "retained .x scene {source} changed the rendered frames"
                )));
            }
        }
        let expected = expected.unwrap();
        use ringdx::graphics::PointerWidth::{Bits32, Bits64};
        for (width, mode) in [
            (Bits32, Some(2)), (Bits64, Some(0)), (Bits32, Some(1)), (Bits64, Some(4)),
            (Bits32, None), (Bits64, None),
        ] {
            let reads = self.renderer.statistics().readbacks;
            retained_guest::draw_scene(
                &mut self.renderer,
                &front,
                &back,
                &guest_source,
                width,
                mode,
            )
            .map_err(js)?;
            if self.renderer.statistics().readbacks != reads {
                return Err(js("retained guest performed an internal readback"));
            }
            for (surface, pixels) in [(&front, &expected[..1024]), (&back, &expected[1024..])] {
                let image = surface.backing_image().map_err(js)?;
                self.renderer.readback(&image).await.map_err(js)?;
                let equal = image
                    .try_read(|bytes| {
                        bytes
                            .chunks_exact(image.pitch() as usize)
                            .take(32)
                            .zip(pixels.chunks_exact(32))
                            .all(|(row, expected)| &row[..128] == bytemuck::cast_slice(expected))
                    })
                    .map_err(js)?;
                if !equal {
                    return Err(js(format!(
                        "Retained guest {width:?} source {mode:?} mismatch"
                    )));
                }
            }
        }
        Ok(())
    }
}

async fn verify_guest_texture_mips(
    renderer: &mut Renderer,
    draw: &dd::DirectDraw,
) -> Result<(), JsValue> {
    use d3d::retained::{Class, abi};
    use ringdx::graphics::PointerWidth;
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut desc = dd::SurfaceDesc::texture(4, 4, PixelFormat::Argb8888);
        desc.mip_levels = 3;
        let surface = draw.create_surface(desc).map_err(js)?;
        let last = surface
            .mip_level(2)
            .map_err(js)?
            .texture_image()
            .map_err(js)?;
        let mut host = retained_guest::Guest::new(width);
        host.surface = Some(surface.clone());
        let process = abi::Process::default();
        process.direct3drm_create(&mut host, 64).map_err(js)?;
        let base = host.pointer(64);
        let mut iid = Class::Factory.iids()[2].to_be_bytes();
        iid[..4].reverse();
        iid[4..6].reverse();
        iid[6..8].reverse();
        host.memory[80..96].copy_from_slice(&iid);
        macro_rules! call {
            ($object:expr,$slot:expr,$args:expr) => {
                process
                    .invoke(&mut host, renderer, $object, $slot, $args)
                    .map_err(js)?
            };
        }
        call!(base, 0, &[80, 64]);
        let factory = host.pointer(64);
        call!(factory, 18, &[528, 64]);
        let texture = host.pointer(64);
        for red in [57, 149] {
            let mut lock = surface.lock(None, dd::Access::DiscardWrite).map_err(js)?;
            for (i, pixel) in lock
                .bytes_mut()
                .map_err(js)?
                .chunks_exact_mut(4)
                .enumerate()
            {
                let blue = [0, 64, 128, 192][(i % 2) + 2 * ((i / 4) % 2)];
                pixel.copy_from_slice(&[blue, 35, red, 255]);
            }
            lock.unlock().map_err(js)?;
            let reads = renderer.statistics().readbacks;
            let stale = last.revision();
            if red == 57 {
                call!(texture, 32, &[0]);
            } else {
                call!(texture, 14, &[64, 0, 0]);
            }
            let generated = last.revision();
            call!(texture, 32, &[0]);
            if generated == stale
                || generated != last.revision()
                || renderer.statistics().readbacks != reads
            {
                return Err(js("retained mip generation, reuse or readback mismatch"));
            }
            renderer.readback(&last).await.map_err(js)?;
            let actual = last.try_read(|p| p[..4].to_vec()).map_err(js)?;
            if actual != [96, 35, red, 255] {
                return Err(js(format!(
                    "retained guest {width:?} mip {actual:?} red {red}"
                )));
            }
        }
        for object in [texture, factory, base] {
            call!(object, 2, &[]);
        }
    }
    Ok(())
}
