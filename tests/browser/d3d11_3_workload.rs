use ringdx::direct3d11::{
    Error as GuestError, Result as GuestResult,
    abi::{
        ContextMethod as ContextSlot, Export as D3dExport, Host as GuestHost,
        Interface as GuestInterface, InterfaceRef as GuestInterfaceRef, Process as GuestProcess,
        ReturnValue as GuestReturn, Value as GuestValue, Write as GuestWrite,
    },
};
use std::sync::{Arc, Mutex};

const TRANSFER_ADDRESS: u64 = 2048;
const FLUSH_EVENT: u64 = 128;
const STATE_CREATES: u32 = 1024;

type FlushSignal = Arc<Mutex<Option<futures_channel::oneshot::Sender<()>>>>;

struct D3d11WorkloadHost {
    guest: FeatureLevelGuest,
    transfer: Vec<u8>,
    event: Arc<dyn Fn() + Send + Sync>,
}

impl D3d11WorkloadHost {
    fn new(transfer: usize, signal: FlushSignal) -> Self {
        Self {
            guest: FeatureLevelGuest {
                width: ringdx::graphics::PointerWidth::Bits64,
                memory: [0; 2048],
                interfaces: Vec::new(),
                window: None,
            },
            transfer: vec![0; transfer],
            event: Arc::new(move || {
                if let Some(signal) = signal.lock().unwrap().take() {
                    let _ = signal.send(());
                }
            }),
        }
    }

    fn transfer_span(&self, address: u64, len: usize) -> GuestResult<std::ops::Range<usize>> {
        let start = usize::try_from(address - TRANSFER_ADDRESS)
            .map_err(|_| GuestError::INVALID_ARGUMENT)?;
        let end = start
            .checked_add(len)
            .filter(|&end| end <= self.transfer.len())
            .ok_or(GuestError::INVALID_ARGUMENT)?;
        Ok(start..end)
    }
}

impl GuestHost for D3d11WorkloadHost {
    fn pointer_width(&self) -> ringdx::graphics::PointerWidth {
        self.guest.width
    }

    fn validate_read(&self, address: u64, len: usize) -> GuestResult<()> {
        if address < TRANSFER_ADDRESS {
            self.guest.validate_read(address, len)
        } else {
            self.transfer_span(address, len).map(drop)
        }
    }

    fn validate_write(&self, address: u64, len: usize) -> GuestResult<()> {
        self.validate_read(address, len)
    }

    fn read(&self, address: u64, bytes: &mut [u8]) -> GuestResult<()> {
        if address < TRANSFER_ADDRESS {
            self.guest.read(address, bytes)
        } else {
            bytes.copy_from_slice(&self.transfer[self.transfer_span(address, bytes.len())?]);
            Ok(())
        }
    }

    fn interface(&self, address: u64) -> GuestResult<GuestInterfaceRef> {
        self.guest.reference(address)
    }

    fn publish(&mut self, writes: &[GuestWrite<'_>]) -> GuestResult<()> {
        for write in writes {
            match write.value {
                GuestValue::Bytes(bytes) => self.validate_write(write.address, bytes.len())?,
                GuestValue::Interface(_) => self.guest.validate_write(write.address, 8)?,
            }
        }
        for write in writes {
            if let GuestValue::Bytes(bytes) = write.value
                && write.address >= TRANSFER_ADDRESS
            {
                let range = self.transfer_span(write.address, bytes.len())?;
                self.transfer[range].copy_from_slice(bytes);
            } else {
                self.guest.publish(std::slice::from_ref(write))?;
            }
        }
        Ok(())
    }

    fn dxgi_retain_queue_event(&self, handle: u64) -> GuestResult<Arc<dyn Fn() + Send + Sync>> {
        if handle == FLUSH_EVENT {
            Ok(self.event.clone())
        } else {
            Err(GuestError::INVALID_ARGUMENT)
        }
    }
}

async fn d3d11_workload_guest(
    renderer: &mut Renderer,
    host: &mut D3d11WorkloadHost,
) -> Result<(GuestProcess, u64, u64), JsValue> {
    use ringdx::{
        direct3d11::creation::{DRIVER_HARDWARE, SDK_VERSION},
        dxgi::{AdapterDesc, Factory},
    };
    let factory = Factory::new(vec![AdapterDesc::new(319)]).map_err(js)?;
    let mut process = GuestProcess::new(factory);
    host.guest.words(8, &[0xb100]);
    let frame = host
        .guest
        .export_frame(&[0, DRIVER_HARDWARE, 0, 0, 8, 1, SDK_VERSION, 24, 40, 0]);
    let created = process
        .invoke_export(host, renderer, D3dExport::D3D11CreateDevice, frame)
        .await
        .map_err(js)?;
    if created.value != GuestReturn::HResult(0) {
        return Err(js(format!(
            "Creating the FL11_1 workload device: {created:?}"
        )));
    }
    host.guest.memory[256..272].copy_from_slice(&GuestInterface::Device3.iid());
    let base = host.guest.pointer(24).map_err(js)?;
    process
        .invoke(host, renderer, base, 0, &[256, 64])
        .await
        .map_err(js)?;
    let device = host.guest.pointer(64).map_err(js)?;
    process
        .invoke(host, renderer, device, 61, &[80])
        .await
        .map_err(js)?;
    let context = host.guest.pointer(80).map_err(js)?;
    Ok((process, device, context))
}

#[wasm_bindgen]
impl Probe {
    pub async fn measure_d3d11_3_transfer(
        &mut self,
        bytes: u32,
        mode: u8,
        samples: u32,
        clock: &js_sys::Function,
    ) -> Result<Vec<f64>, JsValue> {
        if !((64 << 10)..=(16 << 20)).contains(&bytes) || samples == 0 {
            return Err(js("Invalid versioned texture transfer workload"));
        }
        let (planar, gpu_luma) = match mode {
            0 => (false, false),
            1 => (true, false),
            2 => (true, true),
            _ => return Err(js("Invalid versioned texture transfer path")),
        };
        let renderer = &mut self.renderer;
        let width = if bytes > 1 << 20 { 2048 } else { 256 };
        let row_pitch = if planar { width } else { width * 4 };
        let rows = if planar {
            (bytes / (width + width / 2)) & !1
        } else {
            bytes / row_pitch
        };
        let len = (row_pitch * if planar { rows + rows / 2 } else { rows }) as usize;
        let output_address = TRANSFER_ADDRESS + len as u64;
        let mut host = D3d11WorkloadHost::new(2 * len, Arc::new(Mutex::new(None)));
        for (index, byte) in host.transfer[..len].iter_mut().enumerate() {
            *byte = index.wrapping_mul(17).wrapping_add(index / 256) as u8;
        }
        let (mut process, device, context) = d3d11_workload_guest(renderer, &mut host).await?;
        macro_rules! call {
            ($object:expr, $slot:expr, $args:expr) => {
                process
                    .invoke(&mut host, renderer, $object, $slot, $args)
                    .await
                    .map_err(js)?
            };
        }
        let format = if planar { 103 } else { 28 };
        host.guest
            .words(288, &[width, rows, 1, 1, format, 1, 0, 0, 0, 0x30000, 0, 0]);
        call!(device, 54, &[288, 0, 96]);
        call!(device, 54, &[288, 0, 104]);
        let source = host.guest.pointer(96).map_err(js)?;
        let dest = host.guest.pointer(104).map_err(js)?;
        let luma_value = 85u8;
        let luma_bytes = (row_pitch * rows) as usize;
        let gpu_luma = if gpu_luma {
            host.guest
                .words(352, &[width, rows, 1, 1, format, 1, 0, 0, 0x20, 0, 0, 0]);
            call!(device, 54, &[352, 0, 112]);
            let surface = host.guest.pointer(112).map_err(js)?;
            host.guest.words(400, &[61, 4, 0, 0, 0, 0]);
            call!(device, 59, &[surface, 400, 120]);
            let view = host.guest.pointer(120).map_err(js)?;
            host.guest.words(
                432,
                &[
                    (f32::from(luma_value) / 255.).to_bits(),
                    0,
                    0,
                    1f32.to_bits(),
                ],
            );
            Some((surface, view))
        } else {
            None
        };
        let mut output = Vec::with_capacity(samples as usize * 6);
        for sample in 0..samples {
            host.transfer[0] = sample as u8;
            let reads = renderer.statistics().readbacks;
            let start = revision_clock(clock)?;
            call!(context, ContextSlot::Map as u32, &[source, 0, 2, 0, 0]);
            call!(
                device,
                63,
                &[source, 0, 0, TRANSFER_ADDRESS, u64::from(row_pitch), 0]
            );
            call!(context, ContextSlot::Unmap as u32, &[source, 0]);
            let written = revision_clock(clock)?;
            let copy_source = if let Some((surface, view)) = gpu_luma {
                call!(
                    context,
                    ContextSlot::CopyResource as u32,
                    &[surface, source]
                );
                call!(
                    context,
                    ContextSlot::ClearRenderTargetView as u32,
                    &[view, 432]
                );
                surface
            } else {
                source
            };
            call!(
                context,
                ContextSlot::CopyResource as u32,
                &[dest, copy_source]
            );
            let submitted = revision_clock(clock)?;
            if renderer.statistics().readbacks != reads {
                return Err(js(
                    "Versioned texture transfer read back before the requested map",
                ));
            }
            call!(context, ContextSlot::Map as u32, &[dest, 0, 1, 0, 0]);
            call!(
                device,
                64,
                &[output_address, u64::from(row_pitch), 0, dest, 0, 0]
            );
            call!(context, ContextSlot::Unmap as u32, &[dest, 0]);
            let finished = revision_clock(clock)?;
            let (expected, actual) = host.transfer.split_at(len);
            let final_sample = sample + 1 == samples;
            let valid = if gpu_luma.is_some() {
                let (luma, chroma) = actual.split_at(luma_bytes);
                luma[0] == luma_value
                    && luma[luma_bytes - 1] == luma_value
                    && actual[len - 1] == expected[len - 1]
                    && (!final_sample
                        || luma.iter().all(|&byte| byte == luma_value)
                            && chroma == &expected[luma_bytes..])
            } else {
                actual[0] == expected[0]
                    && actual[len - 1] == expected[len - 1]
                    && (!final_sample || actual == expected)
            };
            if !valid {
                return Err(js(format!(
                    "Versioned transfer mode {mode} changed {format} payload bytes"
                )));
            }
            output.extend([
                written - start,
                submitted - written,
                finished - submitted,
                finished - start,
                len as f64,
                (renderer.statistics().readbacks - reads) as f64,
            ]);
        }
        process.retire(&mut host);
        Ok(output)
    }

    pub async fn measure_d3d11_3_state_and_flush(
        &mut self,
        samples: u32,
        clock: &js_sys::Function,
    ) -> Result<Vec<f64>, JsValue> {
        let renderer = &mut self.renderer;
        let signal = Arc::new(Mutex::new(None));
        let mut host = D3d11WorkloadHost::new(0, signal.clone());
        let (mut process, device, context) = d3d11_workload_guest(renderer, &mut host).await?;
        macro_rules! call {
            ($object:expr, $slot:expr, $args:expr) => {
                process
                    .invoke(&mut host, renderer, $object, $slot, $args)
                    .await
                    .map_err(js)?
            };
        }
        host.guest.words(288, &[3, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1]);
        call!(device, 56, &[288, 96]);
        let state = host.guest.pointer(96).map_err(js)?;
        host.guest
            .words(336, &[4, 4, 1, 1, 28, 1, 0, 0, 0x20, 0, 0, 0]);
        call!(device, 54, &[336, 0, 104]);
        let target = host.guest.pointer(104).map_err(js)?;
        call!(device, 59, &[target, 0, 112]);
        let view = host.guest.pointer(112).map_err(js)?;
        let reads = renderer.statistics().readbacks;
        let mut output = Vec::with_capacity(samples as usize * 3);
        for sample in 0..samples {
            let start = revision_clock(clock)?;
            for _ in 0..STATE_CREATES {
                call!(device, 56, &[288, 96]);
            }
            let state_end = revision_clock(clock)?;
            if host.guest.pointer(96).map_err(js)? != state {
                return Err(js("Repeated CreateRasterizerState2 changed state identity"));
            }
            let (sender, received) = futures_channel::oneshot::channel();
            *signal.lock().unwrap() = Some(sender);
            host.guest.words(
                384,
                &[
                    (sample as f32 / samples as f32).to_bits(),
                    0,
                    0,
                    1f32.to_bits(),
                ],
            );
            call!(
                context,
                ContextSlot::ClearRenderTargetView as u32,
                &[view, 384]
            );
            let flush_start = revision_clock(clock)?;
            call!(context, 144, &[0, FLUSH_EVENT]);
            let sent = revision_clock(clock)?;
            received.await.map_err(js)?;
            let retired = revision_clock(clock)?;
            output.extend([state_end - start, sent - flush_start, retired - flush_start]);
        }
        if renderer.statistics().readbacks != reads {
            return Err(js("Versioned state or Flush1 performed a GPU readback"));
        }
        process.retire(&mut host);
        Ok(output)
    }

    pub async fn measure_d3d11_3_typed_loads(
        &mut self,
        narrow: bool,
        samples: u32,
        dispatches: u32,
        clock: &js_sys::Function,
    ) -> Result<Vec<f64>, JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, MapMode,
                Texture2DDesc, TextureBind, TextureUsage,
            },
            dxgi::{AdapterDesc, Factory},
            graphics::TypedFormat,
        };
        if samples == 0 || !matches!(dispatches, 1 | 32) {
            return Err(js("Invalid typed UAV workload"));
        }
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(320)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let context = device.immediate_context();
        let format = if narrow {
            TypedFormat::R8Uint
        } else {
            TypedFormat::R32Uint
        };
        let texture = device
            .create_texture_2d(
                Texture2DDesc {
                    width: 2,
                    height: 1,
                    mip_levels: 1,
                    format: PixelFormat::Typed(format),
                    bind: TextureBind::UNORDERED_ACCESS,
                    usage: TextureUsage::Default,
                },
                None,
            )
            .map_err(js)?;
        let input = device
            .create_texture_unordered_access_view(&texture, 0)
            .map_err(js)?;
        let desc = BufferDesc {
            byte_width: 32,
            bind: BufferBind::UNORDERED_ACCESS,
            usage: BufferUsage::Default,
        };
        let result = device
            .create_storage_buffer(desc, BufferLayout::Structured { stride: 16 }, None)
            .map_err(js)?;
        let view = device
            .create_buffer_unordered_access_view(&result, 0..2)
            .map_err(js)?;
        let shader = device
            .create_compute_shader(&modern_shader_bytes::compute_typed_uav_shader(
                0x4444, 15, true,
            ))
            .map_err(js)?;
        context.set_compute_shader(Some(&shader)).map_err(js)?;
        context
            .set_compute_unordered_access_view(0, Some(&view))
            .map_err(js)?;
        context
            .set_compute_texture_unordered_access_view(3, Some(&input))
            .map_err(js)?;
        let mut output = Vec::with_capacity(samples as usize * 2);
        for _ in 0..samples {
            let reads = renderer.statistics().readbacks;
            let start = revision_clock(clock)?;
            for _ in 0..dispatches {
                context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
            }
            renderer.flush().map_err(js)?;
            let submitted = revision_clock(clock)?;
            renderer.wait().await.map_err(js)?;
            let completed = revision_clock(clock)?;
            if renderer.statistics().readbacks != reads {
                return Err(js("Typed UAV workload read GPU data before observation"));
            }
            output.extend([submitted - start, completed - start]);
        }
        let staging = device
            .create_buffer(
                BufferDesc {
                    bind: BufferBind(0),
                    usage: BufferUsage::Staging(CpuAccess::Read),
                    ..desc
                },
                None,
            )
            .map_err(js)?;
        context
            .copy_buffer_with_renderer(renderer, &staging, &result)
            .map_err(js)?;
        let map = context
            .map_buffer_with_renderer(renderer, &staging, MapMode::Read)
            .await
            .map_err(js)?;
        let first = if narrow { 255 } else { 0x3f40_0000 };
        if map.bytes().unwrap() != bytemuck::bytes_of(&[first, 0u32, 0, 1, 0, 0, 0, 1]) {
            return Err(js("Typed UAV workload emitted incorrect output"));
        }
        map.unmap().map_err(js)?;
        Ok(output)
    }
}
