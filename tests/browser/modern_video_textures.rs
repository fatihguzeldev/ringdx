use ringdx::direct3d11::abi::{ContextMethod as VideoContext, DeviceMethod as VideoDevice};

const VIDEO_OUTPUT: u64 = 64;
const VIDEO_DESC: usize = 256;
const VIDEO_INIT: usize = 320;
const VIDEO_DATA: usize = 384;

#[wasm_bindgen]
impl Probe {
    pub async fn verify_d3d11_shared_video_planes(&mut self) -> Result<(), JsValue> {
        let mut guest = VideoTextureGuest::new(&mut self.renderer)?;
        let (producer, producer_context) = guest.create_device(16)?;
        let (consumer, context) = guest.create_device(32)?;
        let consumer = guest
            .interface(consumer, ringdx::direct3d11::abi::Interface::Device1)
            .await?;
        for (format, row, rows, chroma_rows, half_pitch) in [
            (100, 16, 4, 0, false), // AYUV
            (101, 16, 4, 0, false), // Y410
            (102, 32, 4, 0, false), // Y416
            (103, 4, 4, 2, false),  // NV12
            (104, 8, 4, 2, false),  // P010
            (105, 8, 4, 2, false),  // P016
            (107, 8, 4, 0, false),  // YUY2
            (108, 16, 4, 0, false), // Y210
            (109, 16, 4, 0, false), // Y216
            (110, 4, 4, 4, true),   // NV11
        ] {
            guest
                .roundtrip_shared(
                    producer,
                    consumer,
                    context,
                    format,
                    [row, rows, chroma_rows],
                    half_pitch,
                )
                .await
                .map_err(|error| js(format!("NT-shared video format {format}: {error:?}")))?;
        }
        guest
            .verify_video_processor(producer, producer_context)
            .await?;
        guest
            .verify_yuy2_gpu_view(producer, producer_context)
            .await?;
        guest
            .verify_ayuv_mips(producer, producer_context)
            .await
            .map_err(|error| js(format!("AYUV GenerateMips: {error:?}")))?;
        for format in [104, 105] {
            guest
                .verify_normalized_chroma(producer, producer_context, format)
                .await
                .map_err(|error| js(format!("Video format {format} RTV/SRV: {error:?}")))?;
        }
        verify_video12_output(guest.renderer).await
    }
}

async fn verify_video12_output(renderer: &mut Renderer) -> Result<(), JsValue> {
    use ringdx::{
        direct3d::d3d12::{Devices, QueueType, ResourceState as S, Transition},
        dxgi::{AdapterDesc, Factory},
        graphics::{PixelFormat, Rect, VideoField, VideoTransform},
    };
    let factory = Factory::new(vec![AdapterDesc::new(321)]).map_err(js)?;
    let d = Devices::default()
        .create(7, factory.enum_adapter(0).map_err(js)?, renderer)
        .map_err(js)?;
    let input = d
        .create_render_target(4, 2, PixelFormat::Abgr8888, S::RENDER_TARGET)
        .map_err(js)?;
    let output = d
        .create_render_target(6, 4, PixelFormat::Abgr8888, S::COMMON)
        .map_err(js)?;
    let direct = d
        .create_command_queue(QueueType::Direct, 0, 0)
        .map_err(js)?;
    let video = d
        .create_command_queue(QueueType::VideoProcess, 0, 0)
        .map_err(js)?;
    let done = d.create_fence(0, 0).map_err(js)?;
    let alloc = d.create_command_allocator(QueueType::Direct).map_err(js)?;
    let mut list = d.create_command_list(0, &alloc).map_err(js)?;
    list.clear_render_target(&input, [1., 0., 0., 1.]);
    list.transition_texture(&input, S::RENDER_TARGET, S::COMMON, Transition::Full);
    list.close().map_err(js)?;
    direct.execute_command_lists(&[&list]).map_err(js)?;
    direct.signal(&done, 1).map_err(js)?;
    d.submit(renderer).map_err(js)?;
    done.wait(1).map_err(js)?.wait().await.map_err(js)?;
    let reads = renderer.statistics().readbacks;
    let alloc = d
        .create_command_allocator(QueueType::VideoProcess)
        .map_err(js)?;
    let mut list = d.create_command_list(0, &alloc).map_err(js)?;
    list.transition_texture(&input, S::COMMON, S::VIDEO_PROCESS_READ, Transition::Full);
    list.transition_texture(&output, S::COMMON, S::VIDEO_PROCESS_WRITE, Transition::Full);
    list.process_video(
        &input,
        &output,
        VideoTransform {
            source: Rect {
                left: 0,
                top: 0,
                right: 4,
                bottom: 2,
            },
            destination: Rect {
                left: 1,
                top: 0,
                right: 5,
                bottom: 4,
            },
            background: [0., 0., 1., 1.],
            alpha: 1.,
            limited: false,
            bt709: false,
            field: VideoField::Progressive,
            frame: 1,
        },
    );
    list.transition_texture(&output, S::VIDEO_PROCESS_WRITE, S::COMMON, Transition::Full);
    list.close().map_err(js)?;
    video.execute_command_lists(&[&list]).map_err(js)?;
    video.signal(&done, 2).map_err(js)?;
    d.submit(renderer).map_err(js)?;
    done.wait(2).map_err(js)?.wait().await.map_err(js)?;
    if renderer.statistics().readbacks != reads {
        return Err(js("Video queue performed hidden readback"));
    }
    for (i, rgba) in output
        .read_pixels(renderer)
        .await
        .map_err(js)?
        .chunks_exact(4)
        .enumerate()
    {
        let expected = if matches!(i % 6, 0 | 5) {
            [0, 0, 255, 255]
        } else {
            [255, 0, 0, 255]
        };
        if rgba != expected {
            return Err(js(format!(
                "Video queue pixel {i} after signal was {rgba:?}"
            )));
        }
    }
    Ok(())
}

struct VideoTextureGuest<'a> {
    renderer: &'a mut Renderer,
    host: FeatureLevelGuest,
    process: ringdx::direct3d11::abi::Process,
}

impl<'a> VideoTextureGuest<'a> {
    fn new(renderer: &'a mut Renderer) -> Result<Self, JsValue> {
        use ringdx::{
            dxgi::{AdapterDesc, Factory},
            graphics::PointerWidth,
        };
        let factory = Factory::new(vec![AdapterDesc::new(319)]).map_err(js)?;
        let mut host = FeatureLevelGuest {
            width: PointerWidth::Bits64,
            memory: [0; 2048],
            interfaces: Vec::new(),
            window: None,
        };
        host.words(8, &[0xb100]);
        Ok(Self {
            renderer,
            host,
            process: ringdx::direct3d11::abi::Process::new(factory),
        })
    }

    fn create_device(&mut self, output: u64) -> Result<(u64, u64), JsValue> {
        use ringdx::direct3d11::creation::{DRIVER_HARDWARE, SDK_VERSION};
        self.process
            .d3d11_create_device(
                &mut self.host,
                self.renderer,
                [
                    0,
                    DRIVER_HARDWARE.into(),
                    0,
                    0,
                    8,
                    1,
                    SDK_VERSION.into(),
                    output,
                    0,
                    output + 8,
                ],
            )
            .map_err(js)?;
        Ok((
            self.host.pointer(output).map_err(js)?,
            self.host.pointer(output + 8).map_err(js)?,
        ))
    }

    async fn call(&mut self, receiver: u64, slot: u32, args: &[u64]) -> Result<u64, JsValue> {
        self.process
            .invoke(&mut self.host, self.renderer, receiver, slot, args)
            .await
            .map_err(|error| js(format!("method {slot}: {error:?}")))
    }

    fn write_pointer(&mut self, address: usize, value: u64) {
        self.host.memory[address..address + 8].copy_from_slice(&value.to_le_bytes());
    }

    async fn interface(
        &mut self,
        object: u64,
        interface: ringdx::direct3d11::abi::Interface,
    ) -> Result<u64, JsValue> {
        self.host.memory[96..112].copy_from_slice(&interface.iid());
        self.call(object, 0, &[96, VIDEO_OUTPUT]).await?;
        self.host.pointer(VIDEO_OUTPUT).map_err(js)
    }

    async fn texture(
        &mut self,
        device: u64,
        format: u32,
        [width, height]: [u32; 2],
        bind: u32,
        shared: bool,
        initial: bool,
    ) -> Result<u64, JsValue> {
        let (usage, cpu) = if bind == 0 { (3, 0x20000) } else { (0, 0) };
        let misc = if shared { 0x900 } else { 0 };
        self.texture_descriptor(
            device,
            [width, height, 1, 1, format, 1, 0, usage, bind, cpu, misc],
            initial,
        )
        .await
    }

    async fn texture_descriptor(
        &mut self,
        device: u64,
        descriptor: [u32; 11],
        initial: bool,
    ) -> Result<u64, JsValue> {
        self.host.words(VIDEO_DESC, &descriptor);
        self.call(
            device,
            VideoDevice::CreateTexture2D as u32,
            &[
                VIDEO_DESC as u64,
                if initial { VIDEO_INIT as u64 } else { 0 },
                VIDEO_OUTPUT,
            ],
        )
        .await?;
        self.host.pointer(VIDEO_OUTPUT).map_err(js)
    }

    async fn map(&mut self, context: u64, resource: u64) -> Result<(usize, usize), JsValue> {
        self.map_subresource(context, resource, 0).await
    }

    async fn map_subresource(
        &mut self,
        context: u64,
        resource: u64,
        subresource: u64,
    ) -> Result<(usize, usize), JsValue> {
        self.call(
            context,
            VideoContext::Map as u32,
            &[resource, subresource, 1, 0, VIDEO_OUTPUT],
        )
        .await?;
        let data = self.host.pointer(VIDEO_OUTPUT).map_err(js)? as usize;
        let pitch = u32::from_le_bytes(self.host.memory[72..76].try_into().unwrap()) as usize;
        Ok((data, pitch))
    }

    async fn verify_video_processor(&mut self, device: u64, context: u64) -> Result<(), JsValue> {
        use ringdx::direct3d11::abi::Interface;
        let video = self.interface(device, Interface::VideoDevice2).await?;
        let ctx = self.interface(context, Interface::VideoContext3).await?;
        if self.call(video, 11, &[]).await? != 0 {
            return Err(js("Unexpected video decoder profile"));
        }
        self.host.words(128, &[1, 30, 1, 4, 4, 30, 1, 4, 4, 0]);
        self.call(video, 10, &[128, VIDEO_OUTPUT]).await?;
        let enumeration = self.host.pointer(VIDEO_OUTPUT).map_err(js)?;
        self.call(video, 4, &[enumeration, 0, VIDEO_OUTPUT]).await?;
        let processor = self.host.pointer(VIDEO_OUTPUT).map_err(js)?;
        // The right half of each top field line is white. Deliberate
        // padding and black bottom fields expose wrong pitch or field parity.
        for (row, bytes) in self.host.memory[VIDEO_DATA..VIDEO_DATA + 48]
            .chunks_exact_mut(8)
            .enumerate()
        {
            bytes.fill(0xcd);
            bytes[..4].copy_from_slice(if row >= 4 {
                &[128; 4]
            } else if row % 2 == 0 {
                &[16, 16, 235, 235]
            } else {
                &[16; 4]
            });
        }
        self.write_pointer(VIDEO_INIT, VIDEO_DATA as u64);
        self.host.words(VIDEO_INIT + 8, &[8, 48]);
        let source = self.texture(device, 103, [4, 4], 8, false, true).await?;
        let output = self.texture(device, 28, [4, 4], 32, false, false).await?;
        let stage = self.texture(device, 28, [4, 4], 0, false, false).await?;
        self.host.words(128, &[0, 1, 0, 0]);
        self.call(video, 8, &[source, enumeration, 128, VIDEO_OUTPUT])
            .await?;
        let input_view = self.host.pointer(VIDEO_OUTPUT).map_err(js)?;
        self.host.words(128, &[1, 0, 0, 0]);
        self.call(video, 9, &[output, enumeration, 128, VIDEO_OUTPUT])
            .await?;
        let output_view = self.host.pointer(VIDEO_OUTPUT).map_err(js)?;
        self.host.words(128, &[2, 0, 4, 4]);
        self.call(ctx, 30, &[processor, 0, 1, 128]).await?;
        self.call(ctx, 32, &[processor, 0, 1, 0.5f32.to_bits().into()])
            .await?;
        self.host.memory[128..200].fill(0);
        self.host.words(128, &[1]);
        self.write_pointer(160, input_view);
        let reads = self.renderer.statistics().readbacks;
        self.call(ctx, 53, &[processor, output_view, 7, 1, 128])
            .await?;
        self.call(context, VideoContext::CopyResource as u32, &[stage, output])
            .await?;
        if self.renderer.statistics().readbacks != reads {
            return Err(js("Video processing read the input back"));
        }
        let (data, pitch) = self.map(context, stage).await?;
        for row in 0..4 {
            let start = data + pitch * row;
            if self.host.memory[start..start + 16]
                .chunks_exact(4)
                .any(|pixel| pixel[3] != 255 || pixel[..3].iter().any(|x| x.abs_diff(128) > 1))
            {
                return Err(js(
                    "Video processing: NV12 crop, bob, scale or blend mismatch",
                ));
            }
        }
        self.call(context, VideoContext::Unmap as u32, &[stage, 0])
            .await?;
        for object in [
            input_view,
            output_view,
            source,
            output,
            stage,
            processor,
            enumeration,
            ctx,
            video,
        ] {
            self.call(object, 2, &[]).await?;
        }
        Ok(())
    }

    async fn roundtrip_shared(
        &mut self,
        producer: u64,
        consumer: u64,
        context: u64,
        format: u32,
        [row, rows, chroma_rows]: [usize; 3],
        half_pitch: bool,
    ) -> Result<(), JsValue> {
        use ringdx::direct3d11::abi::Interface;
        let chroma_pitch = if half_pitch { row / 2 } else { row };
        let active = row * rows + chroma_pitch * chroma_rows;
        let length = if half_pitch { row * rows * 2 } else { active };
        let expected: Vec<_> = (0..active).map(|byte| (byte * 13 + 37) as u8).collect();
        self.host.memory[VIDEO_DATA..VIDEO_DATA + length].fill(0xcc);
        self.host.memory[VIDEO_DATA..VIDEO_DATA + active].copy_from_slice(&expected);
        self.write_pointer(VIDEO_INIT, VIDEO_DATA as u64);
        self.host
            .words(VIDEO_INIT + 8, &[row as u32, length as u32]);
        let source = self
            .texture(producer, format, [4, 4], 0x8, true, true)
            .await?;
        let resource = self.interface(source, Interface::DxgiResource1).await?;
        self.call(resource, 13, &[0, 0x80000001, 0, VIDEO_OUTPUT])
            .await?;
        let handle = self.host.pointer(VIDEO_OUTPUT).map_err(js)?;
        self.host.memory[96..112].copy_from_slice(&Interface::Texture2D.iid());
        self.call(consumer, 48, &[handle, 96, VIDEO_OUTPUT]).await?;
        let alias = self.host.pointer(VIDEO_OUTPUT).map_err(js)?;
        if alias == source {
            return Err(js("Shared texture open reused the producer COM object"));
        }
        self.process.close_dxgi_shared_handle(handle).map_err(js)?;
        self.call(source, 2, &[]).await?;
        self.call(resource, 2, &[]).await?;
        self.call(alias, 10, &[VIDEO_DESC as u64]).await?;
        let descriptor = &self.host.memory[VIDEO_DESC..VIDEO_DESC + 44];
        if descriptor[16..20] != format.to_le_bytes()
            || descriptor[40..44] != 0x900u32.to_le_bytes()
        {
            return Err(js(
                "Opened video alias lost its DXGI format or shared flags",
            ));
        }
        let mutex = self.interface(alias, Interface::DxgiKeyedMutex).await?;
        self.call(mutex, 8, &[0, 0]).await?;
        if format == 103 {
            let d3 = self.interface(consumer, Interface::Device3).await?;
            let desc = [49, 4, 0, 1, 1, 0];
            self.host.words(VIDEO_DESC, &desc);
            self.call(d3, 57, &[alias, VIDEO_DESC as u64, VIDEO_OUTPUT])
                .await?;
            let chroma = self.host.pointer(VIDEO_OUTPUT).map_err(js)?;
            // R8G8 can only name the interleaved chroma plane. Failure
            // must preserve the old view and all data shared via NT.
            for bad in [
                [49, 4, 0, 1, 0, 0],
                [28, 4, 0, 1, 1, 0],
                [61, 4, 0, 1, 2, 0],
            ] {
                self.host.words(VIDEO_DESC, &bad);
                if self
                    .process
                    .invoke(
                        &mut self.host,
                        self.renderer,
                        d3,
                        57,
                        &[alias, VIDEO_DESC as u64, VIDEO_OUTPUT],
                    )
                    .await
                    != Err(ringdx::direct3d11::Error::INVALID_ARGUMENT)
                    || self.host.pointer(VIDEO_OUTPUT).map_err(js)? != chroma
                {
                    return Err(js(format!(
                        "Invalid NV12 conversion {bad:?} replaced alias view"
                    )));
                }
            }
            let base = self
                .interface(chroma, Interface::ShaderResourceView)
                .await?;
            for (view, slot, want) in [(base, 8, [49, 4, 0, 1, 0, 0]), (chroma, 9, desc)] {
                self.call(view, slot, &[VIDEO_DESC as u64]).await?;
                if self.host.memory[VIDEO_DESC..VIDEO_DESC + 16] != bytemuck::bytes_of(&want)[..16]
                    || (slot == 9
                        && self.host.memory[VIDEO_DESC + 16..VIDEO_DESC + 20] != 1u32.to_le_bytes())
                {
                    return Err(js(format!("NV12 getter {slot} lost its view")));
                }
            }
            for object in [base, chroma, d3] {
                self.call(object, 2, &[]).await?;
            }
        }
        let staging = self
            .texture(consumer, format, [4, 4], 0, false, false)
            .await?;
        let before = self.renderer.statistics().readbacks;
        self.call(
            context,
            VideoContext::CopyResource as u32,
            &[staging, alias],
        )
        .await?;
        self.call(mutex, 9, &[1]).await?;
        if self.renderer.statistics().readbacks != before {
            return Err(js(
                "Sharing and copying video read back a GPU plane internally",
            ));
        }
        let (data, pitch) = self.map(context, staging).await?;
        let mapped_chroma_pitch = if half_pitch { pitch / 2 } else { pitch };
        for (source, target, bytes, lines) in [
            ((data, pitch), (0, row), row, rows),
            (
                (data + pitch * rows, mapped_chroma_pitch),
                (row * rows, chroma_pitch),
                chroma_pitch,
                chroma_rows,
            ),
        ] {
            for line in 0..lines {
                let start = source.0 + line * source.1;
                let wanted = target.0 + line * target.1;
                if self.host.memory.get(start..start + bytes)
                    != expected.get(wanted..wanted + bytes)
                {
                    return Err(js(format!("Shared video bytes differ in row {line}")));
                }
            }
        }
        self.call(context, VideoContext::Unmap as u32, &[staging, 0])
            .await?;
        for object in [staging, mutex, alias] {
            self.call(object, 2, &[]).await?;
        }
        Ok(())
    }

    async fn buffer(&mut self, device: u64, desc: [u32; 6]) -> Result<u64, JsValue> {
        self.host.words(VIDEO_DESC, &desc);
        self.call(
            device,
            VideoDevice::CreateBuffer as u32,
            &[VIDEO_DESC as u64, 0, VIDEO_OUTPUT],
        )
        .await?;
        self.host.pointer(VIDEO_OUTPUT).map_err(js)
    }

    async fn view(
        &mut self,
        device: u64,
        resource: u64,
        method: VideoDevice,
        desc: [u32; 5],
    ) -> Result<u64, JsValue> {
        self.host.words(VIDEO_DESC, &desc);
        self.call(
            device,
            method as u32,
            &[resource, VIDEO_DESC as u64, VIDEO_OUTPUT],
        )
        .await?;
        self.host.pointer(VIDEO_OUTPUT).map_err(js)
    }

    async fn verify_yuy2_gpu_view(&mut self, device: u64, context: u64) -> Result<(), JsValue> {
        let packed = self
            .texture(device, 107, [4, 2], 0x88, false, false)
            .await?;
        let writable = self
            .view(
                device,
                packed,
                VideoDevice::CreateUnorderedAccessView,
                [42, 4, 0, 0, 0],
            )
            .await?;
        let sampled = self
            .view(
                device,
                packed,
                VideoDevice::CreateShaderResourceView,
                [68, 4, 0, 1, 0],
            )
            .await?;
        let before = self.renderer.statistics().readbacks;
        self.host.words(
            VIDEO_DESC,
            &[u32::from_le_bytes([17, 33, 65, 129]), 0, 0, 0],
        );
        self.call(
            context,
            VideoContext::ClearUnorderedAccessViewUint as u32,
            &[writable, VIDEO_DESC as u64],
        )
        .await?;
        if self.renderer.statistics().readbacks != before {
            return Err(js("Writing YUY2 performed a hidden readback"));
        }
        let observed = self
            .compute_video_view(
                device,
                context,
                sampled,
                &modern_shader_bytes::compute_texture_load_at([1, 0, 0, 0]),
                None,
            )
            .await?;
        expect_video_sample(
            observed,
            [17, 129, 65, 255].map(|value| value as f32 / 255.),
        )
    }

    async fn compute_video_view(
        &mut self,
        device: u64,
        context: u64,
        sampled: u64,
        code: &[u8],
        sampler: Option<u64>,
    ) -> Result<[f32; 4], JsValue> {
        let output = self.buffer(device, [16, 0, 0x80, 0, 0x40, 16]).await?;
        let destination = self
            .view(
                device,
                output,
                VideoDevice::CreateUnorderedAccessView,
                [0, 1, 0, 1, 0],
            )
            .await?;
        let staging = self.buffer(device, [16, 3, 0, 0x20000, 0, 0]).await?;
        self.host.memory[768..768 + code.len()].copy_from_slice(code);
        self.call(
            device,
            VideoDevice::CreateComputeShader as u32,
            &[768, code.len() as u64, 0, VIDEO_OUTPUT],
        )
        .await?;
        let shader = self.host.pointer(VIDEO_OUTPUT).map_err(js)?;
        let before = self.renderer.statistics().readbacks;
        self.write_pointer(272, sampled);
        self.write_pointer(280, destination);
        if let Some(sampler) = sampler {
            self.write_pointer(288, sampler);
            self.call(context, VideoContext::CSSetSamplers as u32, &[2, 1, 288])
                .await?;
        }
        self.call(
            context,
            VideoContext::CSSetShaderResources as u32,
            &[4, 1, 272],
        )
        .await?;
        self.call(
            context,
            VideoContext::CSSetUnorderedAccessViews as u32,
            &[0, 1, 280, 0],
        )
        .await?;
        self.call(context, VideoContext::CSSetShader as u32, &[shader, 0, 0])
            .await?;
        self.call(context, VideoContext::Dispatch as u32, &[1, 1, 1])
            .await?;
        self.call(
            context,
            VideoContext::CopyResource as u32,
            &[staging, output],
        )
        .await?;
        if self.renderer.statistics().readbacks != before {
            return Err(js(
                "Sampling a GPU-written video plane performed a hidden readback",
            ));
        }
        let (address, _) = self.map(context, staging).await?;
        let bytes = &self.host.memory[address..address + 16];
        let result = std::array::from_fn(|i| {
            f32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap())
        });
        self.call(context, VideoContext::Unmap as u32, &[staging, 0])
            .await?;
        for object in [staging, output, destination, shader] {
            self.call(object, 2, &[]).await?;
        }
        Ok(result)
    }

    async fn verify_ayuv_mips(&mut self, device: u64, context: u64) -> Result<(), JsValue> {
        use ringdx::direct3d11::abi::Interface;
        let source = self
            .texture_descriptor(device, [4, 4, 3, 1, 100, 1, 0, 0, 0x28, 0, 1], false)
            .await?;
        let rtv = self
            .view(
                device,
                source,
                VideoDevice::CreateRenderTargetView,
                [28, 4, 0, 0, 0],
            )
            .await?;
        let srv = self
            .view(
                device,
                source,
                VideoDevice::CreateShaderResourceView,
                [28, 4, 0, 3, 0],
            )
            .await?;
        let staging = self
            .texture_descriptor(device, [4, 4, 3, 1, 100, 1, 0, 3, 0, 0x20000, 0], false)
            .await?;
        let context1 = self.interface(context, Interface::DeviceContext1).await?;
        let left = [16u8, 40, 48, 80];
        let right = [240u8, 200, 208, 240];
        let before = self.renderer.statistics().readbacks;
        self.host.words(
            VIDEO_DESC,
            &left.map(|byte| (f32::from(byte) / 255.).to_bits()),
        );
        self.call(
            context,
            VideoContext::ClearRenderTargetView as u32,
            &[rtv, VIDEO_DESC as u64],
        )
        .await?;
        self.host.words(
            VIDEO_DESC,
            &right.map(|byte| (f32::from(byte) / 255.).to_bits()),
        );
        self.host.words(VIDEO_DESC + 16, &[2, 0, 4, 4]);
        self.call(
            context1,
            132,
            &[rtv, VIDEO_DESC as u64, VIDEO_DESC as u64 + 16, 1],
        )
        .await?;
        self.call(context, VideoContext::GenerateMips as u32, &[srv])
            .await?;
        self.call(
            context,
            VideoContext::CopyResource as u32,
            &[staging, source],
        )
        .await?;
        if self.renderer.statistics().readbacks != before {
            return Err(js("Generating AYUV mips performed a hidden readback"));
        }
        let (data, pitch) = self.map_subresource(context, staging, 0).await?;
        for y in 0..4 {
            for x in 0..4 {
                let offset = data + y * pitch + x * 4;
                let expected = if x < 2 { left } else { right };
                if self.host.memory[offset..offset + 4] != expected {
                    return Err(js(format!(
                        "AYUV mip 0 pixel [{x}, {y}] differs from {expected:?}"
                    )));
                }
            }
        }
        self.call(context, VideoContext::Unmap as u32, &[staging, 0])
            .await?;
        let (data, _) = self.map_subresource(context, staging, 2).await?;
        if self.host.memory[data..data + 4] != [128, 120, 128, 160] {
            return Err(js(format!(
                "AYUV last mip bytes were {:?}",
                &self.host.memory[data..data + 4]
            )));
        }
        self.call(context, VideoContext::Unmap as u32, &[staging, 2])
            .await?;
        for object in [context1, staging, rtv, srv, source] {
            self.call(object, 2, &[]).await?;
        }
        Ok(())
    }

    async fn verify_normalized_chroma(
        &mut self,
        device: u64,
        context: u64,
        format: u32,
    ) -> Result<(), JsValue> {
        let luma = 0x2345u16.to_le_bytes();
        for pixel in self.host.memory[VIDEO_DATA..VIDEO_DATA + 32].chunks_exact_mut(2) {
            pixel.copy_from_slice(&luma);
        }
        self.host.memory[VIDEO_DATA + 32..VIDEO_DATA + 48].fill(0);
        self.write_pointer(VIDEO_INIT, VIDEO_DATA as u64);
        self.host.words(VIDEO_INIT + 8, &[8, 48]);
        let source = self
            .texture(device, format, [4, 4], 0x28, false, true)
            .await?;
        let rtv = self
            .view(
                device,
                source,
                VideoDevice::CreateRenderTargetView,
                [35, 4, 0, 0, 0],
            )
            .await?;
        let srv = self
            .view(
                device,
                source,
                VideoDevice::CreateShaderResourceView,
                [35, 4, 0, 1, 0],
            )
            .await?;
        let stage = self
            .texture(device, format, [4, 4], 0, false, false)
            .await?;
        self.host.words(
            VIDEO_DESC,
            &[0x15, 3, 3, 3, 0, 1, 1, 0, 0, 0, 0, 0, f32::MAX.to_bits()],
        );
        self.call(
            device,
            VideoDevice::CreateSamplerState as u32,
            &[VIDEO_DESC as u64, VIDEO_OUTPUT],
        )
        .await?;
        let sampler = self.host.pointer(VIDEO_OUTPUT).map_err(js)?;
        let before = self.renderer.statistics().readbacks;
        self.host.words(
            VIDEO_DESC,
            &[0.25f32.to_bits(), 0.75f32.to_bits(), 0, 1f32.to_bits()],
        );
        self.call(
            context,
            VideoContext::ClearRenderTargetView as u32,
            &[rtv, VIDEO_DESC as u64],
        )
        .await?;
        if self.renderer.statistics().readbacks != before {
            return Err(js(format!(
                "Writing format {format} chroma performed a hidden readback"
            )));
        }
        let observed = self
            .compute_video_view(
                device,
                context,
                srv,
                &modern_shader_bytes::compute_texture_shader(true),
                Some(sampler),
            )
            .await?;
        expect_video_sample(observed, [16384. / 65535., 49151. / 65535., 0., 1.])?;
        let before = self.renderer.statistics().readbacks;
        self.call(context, VideoContext::CopyResource as u32, &[stage, source])
            .await?;
        if self.renderer.statistics().readbacks != before {
            return Err(js("Copying video planes performed a hidden readback"));
        }
        let (data, pitch) = self.map(context, stage).await?;
        for row in 0..4 {
            let start = data + row * pitch;
            if self.host.memory[start..start + 8]
                .chunks_exact(2)
                .any(|pixel| pixel != luma)
            {
                return Err(js(format!(
                    "Writing format {format} chroma changed luma row {row}"
                )));
            }
        }
        for row in 0..2 {
            let start = data + (4 + row) * pitch;
            if self.host.memory[start..start + 8] != [0, 64, 255, 191, 0, 64, 255, 191] {
                return Err(js(format!(
                    "Writing format {format} chroma produced invalid packed words"
                )));
            }
        }
        self.call(context, VideoContext::Unmap as u32, &[stage, 0])
            .await?;
        for object in [sampler, stage, rtv, srv, source] {
            self.call(object, 2, &[]).await?;
        }
        Ok(())
    }
}

fn expect_video_sample(observed: [f32; 4], expected: [f32; 4]) -> Result<(), JsValue> {
    if observed
        .into_iter()
        .zip(expected)
        .any(|(a, b)| !a.is_finite() || (a - b).abs() > 0.000001)
    {
        return Err(js(format!(
            "Sampled video plane was {observed:?}, expected {expected:?}"
        )));
    }
    Ok(())
}

const VIDEO_WINDOW: u64 = 1731;

#[wasm_bindgen]
impl Probe {
    // All frames share the same renderer, wrapper, explicit queue and DXGI
    // history. A new call after a decoder reset creates a fresh generation.
    pub async fn verify_webcodecs_batch(
        &mut self,
        canvas: web_sys::HtmlCanvasElement,
        data: Vec<u8>,
        pitch: u32,
        flags: u32,
        timestamps: Vec<u32>,
        capture: &js_sys::Function,
    ) -> Result<(), JsValue> {
        let extent = [canvas.width(), canvas.height()];
        let r = &mut self.renderer;
        r.register_present_window_with_range(
            VIDEO_WINDOW,
            canvas,
            ringdx::webgpu::CanvasRange::ExtendedSrgb,
        )
        .map_err(js)?;
        let result = run_video_batch(r, extent, data, pitch, flags, &timestamps, capture).await;
        let unregister = r.unregister_present_window(VIDEO_WINDOW).map_err(js);
        if r.canvas_range(Some(VIDEO_WINDOW)).is_some() {
            return Err(js("video canvas survived reset"));
        }
        result.and(unregister)
    }
}

fn decoded_video_format(
    extent: [u32; 2],
    pitch: u32,
    flags: u32,
    bytes: &mut [u8],
) -> Result<PixelFormat, JsValue> {
    use ringdx::graphics::{ChromaLayout, VideoFormat};
    if flags & 8 != 0 {
        if flags != 12
            || pitch / 4 < extent[0]
            || u64::from(pitch) * u64::from(extent[1]) != bytes.len() as u64
        {
            return Err(js("invalid BGRX pitch or color space"));
        }
        return Ok(PixelFormat::Argb8888);
    }
    let layout = if flags & 1 == 0 {
        ChromaLayout::I420
    } else {
        ChromaLayout::Nv12
    };
    layout.convert_to_nv12(extent, pitch, bytes).map_err(js)?;
    Ok(PixelFormat::Video(VideoFormat::Nv12))
}

async fn run_video_batch(
    r: &mut Renderer,
    [width, height]: [u32; 2],
    mut data: Vec<u8>,
    pitch: u32,
    flags: u32,
    timestamps: &[u32],
    capture: &js_sys::Function,
) -> Result<(), JsValue> {
    use ringdx::{
        direct3d::d3d12::{Devices, QueueType, ResourceState as S, Transition},
        direct3d11::{
            Device, Texture2DDesc, TextureBind, TextureData, TextureResource, TextureUsage,
        },
        dxgi::{self, AdapterDesc, Factory, PresentParameters, PresentScroll},
        graphics::{VideoField, VideoTransform},
        webgpu::CanvasRange,
    };
    if timestamps.is_empty()
        || data.is_empty()
        || !data.len().is_multiple_of(timestamps.len())
        || timestamps.windows(2).any(|p| p[0] >= p[1])
    {
        return Err(js("malformed video batch"));
    }
    let stride = data.len() / timestamps.len();
    let factory = Factory::new(vec![AdapterDesc::new(322)]).map_err(js)?;
    let native = Devices::default()
        .create(7, factory.enum_adapter(0).map_err(js)?, r)
        .map_err(js)?;
    let direct = native
        .create_command_queue(QueueType::Direct, 0, 0)
        .map_err(js)?;
    let video = native
        .create_command_queue(QueueType::VideoProcess, 0, 0)
        .map_err(js)?;
    let done = native.create_fence(0, 0).map_err(js)?;
    let device = Device::bind_on12(&native, r, std::slice::from_ref(&direct), 0).map_err(js)?;
    let context = device.immediate_context();
    let mut chain = factory
        .create_swap_chain_for_queue(
            &direct,
            r,
            dxgi::SwapChainDesc {
                width,
                height,
                format: PixelFormat::Abgr8888,
                buffer_count: 2,
                effect: dxgi::SwapEffect::FlipSequential,
                output: dxgi::Output::Window {
                    handle: VIDEO_WINDOW,
                    extent: [width, height],
                },
            },
        )
        .await
        .map_err(js)?;
    let shared = native
        .create_render_target(width, height, PixelFormat::Abgr8888, S::COMMON)
        .map_err(js)?;
    let wrapped = device
        .create_wrapped_texture(&shared, Default::default(), S::RENDER_TARGET, S::COMMON)
        .map_err(js)?;
    let intermediate = wrapped.video_view(true, 0, 0).map_err(js)?;
    let resources = [TextureResource::Texture2D(wrapped)];
    let full = Rect {
        left: 0,
        top: 0,
        right: width,
        bottom: height,
    };
    for (index, (bytes, &timestamp)) in data.chunks_exact_mut(stride).zip(timestamps).enumerate() {
        let before = r.statistics();
        let format = decoded_video_format([width, height], pitch, flags, bytes)?;
        let planes = if format == PixelFormat::Argb8888 {
            1
        } else {
            2
        };
        let texture = device
            .create_texture_2d(
                Texture2DDesc {
                    width,
                    height,
                    mip_levels: 1,
                    usage: TextureUsage::Default,
                    format,
                    bind: TextureBind::SHADER_RESOURCE,
                },
                Some(&[TextureData {
                    bytes,
                    row_pitch: pitch,
                }]),
            )
            .map_err(js)?;
        let input = texture.video_view(false, 0, 0).map_err(js)?;
        if index != 0 {
            device.acquire_wrapped_resources(&resources).map_err(js)?;
        }
        let operation = VideoTransform {
            source: full,
            destination: full,
            field: VideoField::Progressive,
            bt709: flags & 2 != 0,
            limited: flags & 4 == 0,
            alpha: 1.,
            background: [0., 0., 0., 1.],
            frame: timestamp.into(),
        };
        context
            .process_video(r, &input, &intermediate, operation)
            .map_err(js)?;
        device
            .release_wrapped_resources(Some(&resources))
            .map_err(js)?;
        context.flush(r).map_err(js)?;
        let ready = 2 * index as u64 + 1;
        let published = ready + 1;
        direct.signal(&done, ready).map_err(js)?;
        video.wait(&done, ready).map_err(js)?;
        let slot = chain.current_back_buffer_index();
        let output = native
            .texture_from_back_buffer(chain.get_buffer(slot).map_err(js)?)
            .map_err(js)?;
        let alloc = native
            .create_command_allocator(QueueType::VideoProcess)
            .map_err(js)?;
        let mut list = native.create_command_list(0, &alloc).map_err(js)?;
        list.transition_texture(&shared, S::COMMON, S::VIDEO_PROCESS_READ, Transition::Full);
        list.transition_texture(
            &output,
            S::PRESENT,
            S::VIDEO_PROCESS_WRITE,
            Transition::Full,
        );
        list.process_video(
            &shared,
            &output,
            VideoTransform {
                alpha: 0.5,
                background: [if index == 1 { 1. } else { 0. }, 0., 0., 1.],
                limited: false,
                ..operation
            },
        );
        list.transition_texture(&shared, S::VIDEO_PROCESS_READ, S::COMMON, Transition::Full);
        list.transition_texture(
            &output,
            S::VIDEO_PROCESS_WRITE,
            S::PRESENT,
            Transition::Full,
        );
        list.close().map_err(js)?;
        video.execute_command_lists(&[&list]).map_err(js)?;
        video.signal(&done, published).map_err(js)?;
        native.submit(r).map_err(js)?;
        if done.completed_value() >= published {
            return Err(js("video fence advanced before GPU retirement"));
        }
        done.wait(ready).map_err(js)?.wait().await.map_err(js)?;
        native.submit(r).map_err(js)?;
        done.wait(published).map_err(js)?.wait().await.map_err(js)?;
        if output.state() != S::PRESENT
            || shared.state() != S::COMMON
            || done.completed_value() != published
        {
            return Err(js("video surface state not visible at fence"));
        }
        // Scroll the red half over the first half on frame 3. New dirty
        // pixels must overwrite the overlap, leaving just one red quarter.
        let dirty = [Rect {
            left: match index {
                1 => width / 2,
                2 => width / 4,
                _ => 0,
            },
            ..full
        }];
        let params = PresentParameters {
            dirty: &dirty,
            scroll: (index == 2).then_some(PresentScroll {
                destination: Rect {
                    right: width / 2,
                    ..full
                },
                offset: [-(width as i32 / 2), 0],
            }),
        };
        if index == 2 {
            let invalid = [
                dirty[0],
                Rect {
                    right: width + 1,
                    ..full
                },
            ];
            if chain
                .present1(
                    r,
                    1,
                    0,
                    PresentParameters {
                        dirty: &invalid,
                        ..params
                    },
                )
                .await
                != Err(dxgi::Error::INVALID_CALL)
            {
                return Err(js("invalid final video rectangle was admitted"));
            }
        }
        chain
            .present1(r, 1, dxgi::PRESENT_TEST, params)
            .await
            .map_err(js)?;
        if chain.current_back_buffer_index() != slot || chain.present_count() != index as u32 {
            return Err(js("test or rejected video present advanced history"));
        }
        chain.present1(r, 1, 0, params).await.map_err(js)?;
        wait_for_flip_canvas(r, VIDEO_WINDOW).await?;
        let after = r.statistics();
        if after.readbacks != before.readbacks
            || after.texture_uploads - before.texture_uploads != planes
            || chain.present_count() != index as u32 + 1
            || chain.current_back_buffer_index() == slot
        {
            return Err(js(format!(
                "video import {index} expected {planes} plane uploads, no readback and one flip, uploads {}",
                after.texture_uploads - before.texture_uploads
            )));
        }
        let range = r
            .canvas_range(Some(VIDEO_WINDOW))
            .ok_or_else(|| js("no selected video canvas range"))?;
        capture.call4(
            &JsValue::UNDEFINED,
            &timestamp.into(),
            &(range == CanvasRange::ExtendedSrgb).into(),
            &(published as u32).into(),
            &slot.into(),
        )?;
    }
    Ok(())
}
