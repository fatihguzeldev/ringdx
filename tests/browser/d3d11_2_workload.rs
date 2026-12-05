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
