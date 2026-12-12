#[wasm_bindgen]
impl Probe {
    /// A headless D3D9 present after one D3D12 point-sized quad. Read only
    /// the presented pixels, after all transfer and serial assertions.
    pub async fn verify_d3d9on12(&mut self, clock: &js_sys::Function) -> Result<Vec<f64>, JsValue> {
        use ringdx::{
            direct3d::{
                d3d12::{Devices, HeapType, QueueType, ResourceState as S, Transition},
                programmed::{
                    PresentationParameters, ResourceRef,
                    on12::{Override, Session, Underlying},
                },
            },
            dxgi::{AdapterDesc, Factory},
            graphics::{
                modern::{VertexAttribute, VertexFormat},
                programmable::Assembly,
            },
        };
        let now = || {
            clock
                .call0(&JsValue::UNDEFINED)?
                .as_f64()
                .ok_or_else(|| js("clock"))
        };
        let renderer = &mut self.renderer;
        let adapters = Factory::new(vec![AdapterDesc::new(1)]).map_err(js)?;
        let devices = Devices::default();
        let gpu = devices
            .create(9, adapters.enum_adapter(0).map_err(js)?, renderer)
            .map_err(js)?;
        let queue = gpu
            .create_command_queue(QueueType::Direct, 0, 0)
            .map_err(js)?;
        let options = Override {
            enabled: true,
            device: Some(gpu.clone()),
            queue: Some(queue.clone()),
            node_mask: 1,
        };
        let session = Session {
            adapters: &adapters,
            devices: &devices,
            process: 9,
        };
        let factory = session
            .direct3d_create9_on12_ex(32, Default::default(), renderer, &[options])
            .map_err(js)?;
        let pipeline = gpu
            .create_graphics_pipeline(
                &modern_shader_bytes::position_only_vertex_shader(),
                &modern_shader_bytes::color_target_pixel_shader([0., 0., 1., 1.]),
                Assembly::Triangles,
                &[VertexAttribute {
                    location: 0,
                    offset: 0,
                    format: VertexFormat::Float4,
                }],
            )
            .map_err(js)?;
        let mut samples = Vec::new();
        for size in [64, 2048] {
            let mut device = factory
                .create_device(
                    1,
                    9,
                    PresentationParameters::windowed(size, size, PixelFormat::Argb8888),
                )
                .map_err(js)?;
            let back = device.back_buffer(0).map_err(js)?;
            let resource = ResourceRef::Surface(&back);
            let done = gpu.create_fence(0, 0).map_err(js)?;
            let s = 2. / size as f32;
            let vertices = [
                [-1f32, 1. - s, 0., 1.],
                [-1., 1., 0., 1.],
                [s - 1., 1. - s, 0., 1.],
                [s - 1., 1. - s, 0., 1.],
                [-1., 1., 0., 1.],
                [s - 1., 1., 0., 1.],
            ];
            let quad = gpu
                .create_buffer(HeapType::Upload, 96, S::GENERIC_READ)
                .map_err(js)?;
            quad.write(0, bytemuck::cast_slice(&vertices)).map_err(js)?;
            device
                .clear(renderer, &[], Some([1., 0., 0., 1.]), None, None)
                .map_err(js)?;
            let unwrap = |r: &mut Renderer| {
                let Underlying::Texture(t) = device
                    .unwrap_underlying_resource(r, resource, &queue)
                    .map_err(js)?
                else {
                    return Err(js("texture expected"));
                };
                Ok(t)
            };
            let first = unwrap(renderer)?;
            device
                .return_underlying_resource(renderer, resource, &[])
                .map_err(js)?;
            let mut gets = Vec::new();
            let mut returns = Vec::new();
            let stats = renderer.statistics();
            for _ in 0..100 {
                let start = now()?;
                let view = unwrap(renderer)?;
                let mid = now()?;
                device
                    .return_underlying_resource(renderer, resource, &[(&done, 0)])
                    .map_err(js)?;
                let end = now()?;
                if !first.same_object(&view) {
                    return Err(js("checkout replaced the D3D9 backing"));
                }
                gets.push(1000. * (mid - start));
                returns.push(1000. * (end - mid));
            }
            gets.sort_by(f64::total_cmp);
            returns.sort_by(f64::total_cmp);
            let frame = now()?;
            let texture = unwrap(renderer)?;
            let allocator = gpu
                .create_command_allocator(QueueType::Direct)
                .map_err(js)?;
            let mut list = gpu.create_command_list(0, &allocator).map_err(js)?;
            list.transition_texture(&texture, S::COMMON, S::RENDER_TARGET, Transition::Full);
            list.set_render_target(&texture);
            list.set_vertex_buffer(&quad, 0, 16);
            list.set_graphics_pipeline(&pipeline);
            list.draw_instanced(0..6, 0..1);
            list.transition_texture(&texture, S::RENDER_TARGET, S::COMMON, Transition::Full);
            list.close().map_err(js)?;
            queue.execute_command_lists(&[&list]).map_err(js)?;
            queue.signal(&done, 1).map_err(js)?;
            gpu.submit(renderer).map_err(js)?;
            device
                .return_underlying_resource(renderer, resource, &[(&done, 1)])
                .map_err(js)?;
            let wait = now()?;
            done.wait(1).map_err(js)?.wait().await.map_err(js)?;
            let waited = now()? - wait;
            device.prepare_9on12(renderer).map_err(js)?;
            let presented = device
                .present_with(
                    Default::default(),
                    |_, _, _| Ok(renderer.blit_completion()?),
                )
                .map_err(js)?;
            let elapsed = now()? - frame;
            let after = renderer.statistics();
            if presented.image.id() != back.image().id()
                || stats.readbacks != after.readbacks
                || stats.texture_bytes_uploaded != after.texture_bytes_uploaded
            {
                return Err(js(
                    "D3D9On12 transfer or present allocated another surface, uploaded or read pixels",
                ));
            }
            renderer
                .synchronize_image(&presented.image)
                .await
                .map_err(js)?;
            let good = presented
                .image
                .try_read(|pixels| {
                    pixels.len() == (size * size * 4) as usize
                        && pixels[..4] == [255, 0, 0, 255]
                        && pixels[4..].chunks_exact(4).all(|p| p == [0, 0, 255, 255])
                })
                .map_err(js)?;
            if !good {
                return Err(js(format!(
                    "D3D9On12 {size} did not preserve the red background and blue corner"
                )));
            }
            samples.extend([
                f64::from(size),
                gets[94],
                returns[94],
                waited,
                elapsed,
                (after.texture_bytes_uploaded - stats.texture_bytes_uploaded) as f64,
            ]);
        }
        Ok(samples)
    }
}
