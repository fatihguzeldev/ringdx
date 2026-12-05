use ringdx::direct3d11::abi::Host as Revision2Host;

struct Revision2WorkloadGuest {
    inner: FeatureLevelGuest,
    markers: bool,
    label_reads: std::cell::Cell<u32>,
}

impl Revision2Host for Revision2WorkloadGuest {
    fn pointer_width(&self) -> ringdx::graphics::PointerWidth {
        self.inner.width
    }

    fn d3d11_annotations_enabled(&self, _: ringdx::direct3d11::abi::InterfaceRef) -> bool {
        self.markers
    }

    fn read(&self, address: u64, bytes: &mut [u8]) -> ringdx::direct3d11::Result<()> {
        if (400..416).contains(&address) {
            self.label_reads.set(self.label_reads.get() + 1);
        }
        self.inner.read(address, bytes)
    }

    fn validate_read(&self, address: u64, len: usize) -> ringdx::direct3d11::Result<()> {
        self.inner.validate_read(address, len)
    }

    fn validate_write(&self, address: u64, len: usize) -> ringdx::direct3d11::Result<()> {
        self.inner.validate_write(address, len)
    }

    fn interface(
        &self,
        address: u64,
    ) -> ringdx::direct3d11::Result<ringdx::direct3d11::abi::InterfaceRef> {
        self.inner.interface(address)
    }

    fn publish(
        &mut self,
        writes: &[ringdx::direct3d11::abi::Write<'_>],
    ) -> ringdx::direct3d11::Result<()> {
        self.inner.publish(writes)
    }

    fn allocate_mapping(&mut self, bytes: &[u8], _: bool) -> ringdx::direct3d11::Result<u64> {
        self.inner.allocate_mapping(bytes, false)
    }
}

fn revision2_workload_time(clock: &js_sys::Function) -> Result<f64, JsValue> {
    clock
        .call0(&JsValue::UNDEFINED)?
        .as_f64()
        .ok_or_else(|| js("invalid clock"))
}

#[wasm_bindgen]
impl Probe {
    pub async fn measure_d3d11_2_guest(
        &mut self,
        workload: u32,
        clock: &js_sys::Function,
    ) -> Result<Vec<f64>, JsValue> {
        use ringdx::{
            direct3d11::{
                abi::{ContextMethod, DeviceMethod, Export, Interface, Process, ReturnValue},
                creation::{DRIVER_HARDWARE, SDK_VERSION},
                queries::FEATURE_D3D11_OPTIONS1,
            },
            dxgi::{AdapterDesc, Factory},
            graphics::PointerWidth,
        };
        let renderer = &mut self.renderer;
        let mut host = Revision2WorkloadGuest {
            inner: FeatureLevelGuest {
                width: PointerWidth::Bits64,
                memory: [0; 2048],
                interfaces: Vec::new(),
                window: None,
            },
            markers: workload == 1,
            label_reads: Default::default(),
        };
        let mut process = Process::new(Factory::new(vec![AdapterDesc::new(312)]).map_err(js)?);
        host.inner.words(8, &[0xb100]);
        let frame =
            host.inner
                .export_frame(&[0, DRIVER_HARDWARE, 0, 0, 8, 1, SDK_VERSION, 24, 40, 48]);
        let created = process
            .invoke_export(&mut host, renderer, Export::D3D11CreateDevice, frame)
            .await
            .map_err(js)?;
        if created.value != ReturnValue::HResult(0) {
            return Err(js(format!("11.2 workload device: {created:?}")));
        }
        let device = host.inner.pointer(24).map_err(js)?;
        let immediate = host.inner.pointer(48).map_err(js)?;
        macro_rules! call {
            ($object:expr, $slot:expr, $args:expr) => {
                process
                    .invoke(&mut host, renderer, $object, $slot, $args)
                    .await
                    .map_err(js)?
            };
        }
        host.inner.memory[256..272].copy_from_slice(&Interface::DeviceContext2.iid());
        call!(immediate, 0, &[256, 64]);
        let context = host.inner.pointer(64).map_err(js)?;
        host.inner.memory[400..410].copy_from_slice(bytemuck::bytes_of(&[100u16, 114, 97, 119, 0]));
        let mut default_uav = None;
        if workload == 3 {
            host.inner.words(320, &[256, 0, 0x80, 0x30000, 0, 0]);
            call!(device, DeviceMethod::CreateBuffer as u32, &[320, 0, 96]);
            let buffer = host.inner.pointer(96).map_err(js)?;
            host.inner.words(344, &[42, 1, 0, 32, 0]);
            call!(
                device,
                DeviceMethod::CreateUnorderedAccessView as u32,
                &[buffer, 344, 104]
            );
            default_uav = Some((buffer, host.inner.pointer(104).map_err(js)?));
            host.inner.words(384, &[0x6c6c_6c6c; 4]);
        }
        let before = renderer.statistics().readbacks;
        let start = revision2_workload_time(clock)?;
        match workload {
            0 | 1 => {
                for marker in 0..10_000 {
                    call!(context, 141, &[400, marker]);
                }
            }
            2 => {
                for _ in 0..10_000 {
                    call!(
                        device,
                        DeviceMethod::CheckFeatureSupport as u32,
                        &[u64::from(FEATURE_D3D11_OPTIONS1), 352, 16]
                    );
                }
            }
            3 => {
                let (buffer, view) = default_uav.unwrap();
                call!(context, ContextMethod::Map as u32, &[buffer, 0, 2, 0, 464]);
                let mapped = host.inner.pointer(464).map_err(js)? as usize;
                host.inner.memory[mapped..mapped + 256].fill(0xa7);
                call!(context, ContextMethod::Unmap as u32, &[buffer, 0]);
                call!(
                    context,
                    ContextMethod::ClearUnorderedAccessViewUint as u32,
                    &[view, 384]
                );
                call!(context, ContextMethod::Map as u32, &[buffer, 0, 1, 0, 464]);
                let mapped = host.inner.pointer(464).map_err(js)? as usize;
                if host.inner.memory[mapped..mapped + 128] != [0x6c; 128]
                    || host.inner.memory[mapped + 128..mapped + 256] != [0xa7; 128]
                {
                    return Err(js("Default-buffer Map lost the staged bytes"));
                }
                call!(context, ContextMethod::Unmap as u32, &[buffer, 0]);
            }
            _ => return Err(js("unknown 11.2 workload")),
        }
        let recorded = revision2_workload_time(clock)?;
        renderer.flush().map_err(js)?;
        let submitted = revision2_workload_time(clock)?;
        renderer.wait().await.map_err(js)?;
        let completed = revision2_workload_time(clock)?;
        let reads = renderer.statistics().readbacks - before;
        if (host.label_reads.get() != 0) != host.markers || reads != u64::from(workload == 3) {
            return Err(js(format!(
                "11.2 workload {workload} issued {} guest label reads and {reads} GPU readbacks",
                host.label_reads.get()
            )));
        }
        process.retire(&mut host);
        Ok(vec![
            recorded - start,
            submitted - recorded,
            completed - submitted,
            f64::from(host.label_reads.get()),
            reads as f64,
        ])
    }

    pub async fn measure_d3d11_2_remaps(
        &mut self,
        texture: bool,
        clock: &js_sys::Function,
    ) -> Result<Vec<f64>, JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferUsage, Device, Texture2DDesc, TextureBind,
                TextureResource, TextureUsage, TileCommand, TileCoordinate, TileCopyDirection,
                TileRange, TileRangeKind, TileRegion,
            },
            dxgi::{AdapterDesc, Factory},
            graphics::tiled::TILE_BYTES,
        };
        const REMAPS: u32 = 64;
        let renderer = &mut self.renderer;
        let adapter = Factory::new(vec![AdapterDesc::new(316)])
            .map_err(js)?
            .enum_adapter(0)
            .map_err(js)?;
        let device = Device::new(adapter, renderer);
        let immediate = device.immediate_context();
        let page_bytes = TILE_BYTES;
        let buffer_desc = |pages| BufferDesc {
            byte_width: pages * page_bytes,
            bind: BufferBind(0),
            usage: BufferUsage::Default,
        };
        let resource = if texture {
            let mut texture = device
                .create_texture_2d(
                    Texture2DDesc {
                        width: 256,
                        height: 128,
                        mip_levels: 1,
                        format: PixelFormat::Abgr8888,
                        bind: TextureBind::SHADER_RESOURCE,
                        usage: TextureUsage::Default,
                    },
                    None,
                )
                .map_err(js)?;
            device.make_tiled_texture_2d(&mut texture).map_err(js)?;
            TextureResource::Texture2D(texture)
        } else {
            TextureResource::Buffer(
                device
                    .create_tiled_buffer(buffer_desc(2), None, false)
                    .map_err(js)?,
            )
        };
        let pool = device.create_tile_pool(buffer_desc(2)).map_err(js)?;
        let output = device
            .create_buffer(
                BufferDesc {
                    bind: BufferBind::SHADER_RESOURCE,
                    ..buffer_desc(1)
                },
                None,
            )
            .map_err(js)?;
        let tile = TileCoordinate::default();
        let one = TileRegion {
            tiles: 1,
            box_size: None,
        };
        let remap = |offset| TileCommand::UpdateMappings {
            resource: resource.clone(),
            pool: Some(pool.clone()),
            regions: vec![(tile, one)],
            ranges: vec![TileRange {
                count: 1,
                kind: TileRangeKind::Reuse { tile: offset },
            }],
            no_overwrite: false,
        };
        for offset in 0..2 {
            immediate
                .execute_tile_command(renderer, &remap(offset))
                .map_err(js)?;
            immediate
                .execute_tile_command(
                    renderer,
                    &TileCommand::UpdateTiles {
                        resource: resource.clone(),
                        start: tile,
                        region: one,
                        data: vec![offset as u8 + 3; TILE_BYTES as usize].into(),
                        no_overwrite: false,
                    },
                )
                .map_err(js)?;
        }
        renderer.wait().await.map_err(js)?;
        let reads = renderer.statistics().readbacks;
        let mut deferred = device.create_deferred_context().map_err(js)?;
        let start = revision2_workload_time(clock)?;
        for i in 0..REMAPS {
            deferred.record_tile_command(remap(i % 2)).map_err(js)?;
            deferred
                .record_tile_command(TileCommand::CopyTiles {
                    resource: resource.clone(),
                    start: tile,
                    region: one,
                    buffer: output.clone(),
                    buffer_offset: 0,
                    direction: TileCopyDirection::TilesToBuffer,
                    no_overwrite: false,
                })
                .map_err(js)?;
        }
        let commands = deferred.finish_command_list().map_err(js)?;
        let recorded = revision2_workload_time(clock)?;
        immediate
            .execute_command_list(renderer, &commands)
            .map_err(js)?;
        renderer.flush().map_err(js)?;
        let submitted = revision2_workload_time(clock)?;
        renderer.wait().await.map_err(js)?;
        let completed = revision2_workload_time(clock)?;
        immediate
            .execute_command_list(renderer, &commands)
            .map_err(js)?;
        renderer.wait().await.map_err(js)?;
        let repeated = revision2_workload_time(clock)?;
        if renderer.statistics().readbacks != reads {
            return Err(js("11.2 deferred remap and copy read back GPU data"));
        }
        Ok(vec![
            recorded - start,
            submitted - recorded,
            completed - submitted,
            repeated - completed,
            f64::from(REMAPS * page_bytes),
        ])
    }
}

#[wasm_bindgen]
impl Probe {
    pub async fn measure_d3d11_2_streaming(
        &mut self,
        sparse: bool,
        frames: u32,
        clock: &js_sys::Function,
    ) -> Result<Vec<f64>, JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferUsage, CpuAccess, Device, InputElement, MapMode,
                SamplerDesc, Texture2DDesc, TextureBind, TextureResource, TextureUsage,
                TileCommand, TileCoordinate, TileRange, TileRangeKind, TileRegion,
            },
            dxgi::{AdapterDesc, Factory},
            graphics::{
                AddressMode, Cull,
                modern::{Filter, VertexFormat, Viewport},
                programmable::Assembly,
                tiled::TILE_BYTES,
            },
            shaders::ShaderStage,
        };
        const EXTENT: u32 = 16_384;
        const TILE: u32 = 128;
        const COLUMNS: u32 = EXTENT / TILE;
        const VERTICES: u32 = 24;
        if frames == 0 || frames > EXTENT {
            return Err(js("invalid streaming frame count"));
        }
        let clock = |frame: Option<u32>| {
            clock
                .call1(
                    &JsValue::UNDEFINED,
                    &frame.map_or(JsValue::NULL, JsValue::from),
                )?
                .as_f64()
                .ok_or_else(|| js("invalid streaming clock"))
        };
        let renderer = &mut self.renderer;
        let adapter = Factory::new(vec![AdapterDesc::new(317)])
            .map_err(js)?
            .enum_adapter(0)
            .map_err(js)?;
        let device = Device::new(adapter, renderer);
        let context = device.immediate_context();
        let desc = Texture2DDesc {
            width: EXTENT,
            height: EXTENT,
            mip_levels: 1,
            format: PixelFormat::Argb8888,
            bind: TextureBind::SHADER_RESOURCE,
            usage: TextureUsage::Default,
        };
        let (width, height) = if sparse {
            (EXTENT, EXTENT)
        } else {
            (3 * TILE, TILE)
        };
        let mut source = device
            .create_texture_2d(
                Texture2DDesc {
                    width,
                    height,
                    ..desc
                },
                None,
            )
            .map_err(js)?;
        let pool = if sparse {
            device.make_tiled_texture_2d(&mut source).map_err(js)?;
            Some(
                device
                    .create_tile_pool(BufferDesc {
                        byte_width: 2 * TILE_BYTES,
                        bind: BufferBind(0),
                        usage: BufferUsage::Default,
                    })
                    .map_err(js)?,
            )
        } else {
            None
        };
        let resource = TextureResource::Texture2D(source.clone());
        if sparse {
            let tiling = device.resource_tiling(&resource).map_err(js)?.unwrap();
            if tiling.tile_shape() != [TILE, TILE, 1] || tiling.total_tiles() != COLUMNS * COLUMNS {
                return Err(js("unexpected 16K texture layout"));
            }
        }
        let writer = device
            .create_texture_2d(
                Texture2DDesc {
                    width: TILE,
                    height: TILE,
                    bind: TextureBind::RENDER_TARGET,
                    ..desc
                },
                None,
            )
            .map_err(js)?;
        let writer_view = device.create_render_target_view(&writer).map_err(js)?;
        let output_desc = Texture2DDesc {
            width: 4,
            height: frames,
            bind: TextureBind::RENDER_TARGET,
            ..desc
        };
        let output = device.create_texture_2d(output_desc, None).map_err(js)?;
        let target = device.create_render_target_view(&output).map_err(js)?;
        let source_view = device
            .create_shader_resource_view(&source, 0, 1)
            .map_err(js)?;
        let sampler = device
            .create_sampler_state(SamplerDesc {
                min: Filter::Linear,
                mag: Filter::Linear,
                mip: Filter::Point,
                u: AddressMode::Clamp,
                v: AddressMode::Clamp,
                w: AddressMode::Clamp,
                lod_min: 0.,
                lod_max: 0.,
            })
            .map_err(js)?;
        let vertex = device
            .create_vertex_shader(&modern_shader_bytes::vertex_shader())
            .map_err(js)?;
        let pixel = device
            .create_pixel_shader(&modern_shader_bytes::streaming_filter_pixel_shader())
            .map_err(js)?;
        let element = |semantic, offset| InputElement {
            semantic,
            semantic_index: 0,
            slot: 0,
            offset,
            format: VertexFormat::Float4,
            per_instance: false,
        };
        let layout = device
            .create_input_layout(&[element("POSITION", 0), element("COLOR", 16)], &vertex)
            .map_err(js)?;
        context.set_render_target(Some(&target)).map_err(js)?;
        context.set_vertex_shader(Some(&vertex)).map_err(js)?;
        context.set_pixel_shader(Some(&pixel)).map_err(js)?;
        context.set_input_layout(Some(&layout)).map_err(js)?;
        context
            .set_shader_resource(ShaderStage::Pixel, 4, Some(&source_view))
            .map_err(js)?;
        context
            .set_sampler(ShaderStage::Pixel, 2, Some(&sampler))
            .map_err(js)?;
        context
            .set_topology(Some(Assembly::Triangles))
            .map_err(js)?;
        context.set_cull_mode(Cull::None).map_err(js)?;
        let page = |x, y| TileCoordinate {
            x,
            y,
            ..Default::default()
        };
        let windows_per_row = COLUMNS - 1;
        // Start just before a row boundary so short cases exercise wraparound.
        let window = |frame| COLUMNS - 3 + frame;
        let pages = |frame: u32| {
            if !sparse {
                return [page(0, 0), page(1, 0)];
            }
            let position = window(frame);
            let x = position % windows_per_row;
            let y = (position / windows_per_row * 37 + 115) % COLUMNS;
            [page(x, y), page(x + 1, y)]
        };
        let channels = |index: u32| [17, 29, 43].map(|step| (32 + (index * step % 107) * 2) as u8);
        let rgba = |index| {
            let [r, g, b] = channels(index);
            [r, g, b, 255]
        };
        let mut vertices = Vec::with_capacity((frames * VERTICES) as usize);
        let mut rows = Vec::with_capacity(frames as usize);
        let mut previous = None;
        for frame in 0..frames {
            let [left, right] = pages(frame);
            let old = if sparse {
                previous.map_or(page(0, 0), |old: [TileCoordinate; 2]| old[0])
            } else {
                page(2, 0)
            };
            let u = |x| x as f32 / width as f32;
            let v = |y| (y * TILE + TILE / 2) as f32 / height as f32;
            let mut coords = [
                [u(left.x * TILE + TILE / 2), v(left.y)],
                [u(right.x * TILE), v(left.y)],
                [u(right.x * TILE + TILE / 2), v(right.y)],
                [u(old.x * TILE + TILE / 2), v(old.y)],
            ];
            if !sparse && frame % 2 != 0 {
                coords.swap(0, 2);
            }
            for (column, [u, v]) in coords.into_iter().enumerate() {
                let x0 = column as f32 * 0.5 - 1.;
                let x1 = x0 + 0.5;
                for [x, y] in [
                    [x0, 1.],
                    [x1, 1.],
                    [x0, -1.],
                    [x1, 1.],
                    [x1, -1.],
                    [x0, -1.],
                ] {
                    vertices.push([x, y, 0.5, 1., u, v, 0., 1.]);
                }
            }
            let first = rgba(frame);
            let second = rgba(frame + 1);
            let blended =
                std::array::from_fn(|i| ((u16::from(first[i]) + u16::from(second[i])) / 2) as u8);
            rows.push([first, blended, second, [0; 4]]);
            previous = Some([left, right]);
        }
        let stream = device
            .create_buffer(
                BufferDesc {
                    byte_width: size_of_val(vertices.as_slice()) as u32,
                    bind: BufferBind::VERTEX,
                    usage: BufferUsage::Immutable,
                },
                Some(bytemuck::cast_slice(&vertices)),
            )
            .map_err(js)?;
        context
            .set_vertex_buffer(0, Some(&stream), 32, 0)
            .map_err(js)?;
        let mut timings = Vec::with_capacity(frames as usize * 4);
        let readbacks = renderer.statistics().readbacks;
        let mut previous: Option<[TileCoordinate; 2]> = None;
        for frame in 0..frames {
            let start = clock(Some(frame))?;
            let next = pages(frame);
            let mut resident = next;
            if !sparse && frame % 2 != 0 {
                resident.swap(0, 1);
            }
            // Both controls write the same number of tiles, including virtual row resets.
            let writes = if frame == 0 || window(frame).is_multiple_of(windows_per_row) {
                0..2
            } else {
                1..2
            };
            if let Some(pool) = &pool {
                let mut changes: Vec<_> = previous
                    .iter()
                    .flatten()
                    .filter(|page| !next.contains(page))
                    .map(|page| (*page, TileRangeKind::Null))
                    .collect();
                changes.extend(writes.clone().map(|slot| {
                    (
                        resident[slot],
                        TileRangeKind::Reuse {
                            tile: (frame + slot as u32) % 2,
                        },
                    )
                }));
                let (regions, ranges) = changes
                    .into_iter()
                    .map(|(address, kind)| {
                        (
                            (
                                address,
                                TileRegion {
                                    tiles: 1,
                                    box_size: None,
                                },
                            ),
                            TileRange { count: 1, kind },
                        )
                    })
                    .unzip();
                context
                    .execute_tile_command(
                        renderer,
                        &TileCommand::UpdateMappings {
                            resource: resource.clone(),
                            pool: Some(pool.clone()),
                            regions,
                            ranges,
                            no_overwrite: false,
                        },
                    )
                    .map_err(js)?;
            }
            let mapped = clock(Some(frame))?;
            for slot in writes {
                let page = resident[slot];
                let color = rgba(frame + slot as u32).map(|v| f32::from(v) / 255.);
                context
                    .clear_render_target_view(renderer, &writer_view, color)
                    .map_err(js)?;
                context
                    .copy_texture_region(
                        renderer,
                        (&source, 0, [page.x * TILE, page.y * TILE]),
                        (&writer, 0, None),
                    )
                    .map_err(js)?;
            }
            let written = clock(Some(frame))?;
            context
                .set_viewport(Some(Viewport {
                    x: 0.,
                    y: frame as f32,
                    width: 4.,
                    height: 1.,
                    near: 0.,
                    far: 1.,
                }))
                .map_err(js)?;
            context
                .draw(renderer, VERTICES, frame * VERTICES)
                .map_err(js)?;
            renderer.flush().map_err(js)?;
            let complete = clock(Some(frame))?;
            timings.extend([
                mapped - start,
                written - mapped,
                complete - written,
                complete - start,
            ]);
            previous = Some(next);
        }
        clock(None)?;
        if renderer.statistics().readbacks != readbacks {
            return Err(js("streaming initiated a hidden GPU readback"));
        }
        let staging = device
            .create_texture_2d(
                Texture2DDesc {
                    bind: TextureBind(0),
                    usage: TextureUsage::Staging(CpuAccess::Read),
                    ..output_desc
                },
                None,
            )
            .map_err(js)?;
        context
            .copy_texture_2d(renderer, &staging, &output)
            .map_err(js)?;
        let map = context
            .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
            .await
            .map_err(js)?;
        let pitch = map.row_pitch() as usize;
        let bytes = map.bytes().unwrap();
        for (i, expected) in rows.iter().enumerate() {
            let actual = &bytes[i * pitch..i * pitch + 16];
            let expected = expected.map(|[r, g, b, a]| [b, g, r, a]);
            if actual != bytemuck::bytes_of(&expected) {
                return Err(js(format!(
                    "streaming sparse={sparse} row={i} pixels={actual:?} expected={expected:?}"
                )));
            }
        }
        map.unmap().map_err(js)?;
        if renderer.statistics().readbacks != readbacks + 1 {
            return Err(js(
                "streaming observation must use exactly one GPU readback",
            ));
        }
        Ok(timings)
    }
}
