use super::*;
use crate::direct3d11::{BufferBind, BufferDesc, BufferUsage, ConstantStage};

#[test]
fn device1_and_context1_keep_identity_and_project_all_stage_ranges() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let backend = &mut Backend;
        let factory = factory();
        let device = Device::new(factory.enum_adapter(0).unwrap(), backend);
        let mut process = Process::new(factory);
        let first = host.base + 64;
        let second = host.base + 80;
        let third = host.base + 96;
        let offsets = host.base + 128;
        let counts = host.base + 144;
        process
            .output(
                &mut host,
                first,
                Object::Device(device.clone()),
                Interface::Device,
            )
            .unwrap();
        let base_device = memory::pointer(&host, first).unwrap();
        let iid = host.store(160, &Interface::Device1.iid());
        ready(process.invoke(&mut host, backend, base_device, 0, &[iid, second])).unwrap();
        let device1 = memory::pointer(&host, second).unwrap();
        assert_eq!(
            host.interface(base_device).unwrap().id,
            host.interface(device1).unwrap().id
        );
        ready(process.invoke(&mut host, backend, base_device, 40, &[first])).unwrap();
        ready(process.invoke(&mut host, backend, device1, 43, &[second])).unwrap();
        let base_context = memory::pointer(&host, first).unwrap();
        let context1 = memory::pointer(&host, second).unwrap();
        assert_eq!(
            host.interface(base_context).unwrap().id,
            host.interface(context1).unwrap().id
        );
        assert_eq!(
            host.interface(context1).unwrap().interface(),
            Interface::DeviceContext1
        );
        let buffer = device
            .create_buffer(
                BufferDesc {
                    byte_width: 65_792,
                    bind: BufferBind::CONSTANT,
                    usage: BufferUsage::Default,
                },
                None,
            )
            .unwrap();
        process
            .output(&mut host, first, Object::Buffer(buffer), Interface::Buffer)
            .unwrap();
        let guest_buffer = memory::pointer(&host, first).unwrap();
        for (stage, index) in [
            (ConstantStage::Vertex, 0),
            (ConstantStage::Hull, 1),
            (ConstantStage::Domain, 2),
            (ConstantStage::Geometry, 3),
            (ConstantStage::Pixel, 4),
            (ConstantStage::Compute, 5),
        ] {
            let first_constant: u32 = 4096 + 16 * index;
            host.store(128, &first_constant.to_le_bytes());
            host.store(144, &16u32.to_le_bytes());
            ready(process.invoke(
                &mut host,
                backend,
                context1,
                119 + index,
                &[3, 1, first, offsets, counts],
            ))
            .unwrap();
            let (bound, range) = device
                .immediate_context()
                .constant_buffer_range(stage, 3)
                .unwrap();
            assert!(bound.same_object(&process.buffer(&host, guest_buffer).unwrap().unwrap()));
            assert_eq!(range, [first_constant, 16]);
            ready(process.invoke(
                &mut host,
                backend,
                context1,
                125 + index,
                &[3, 1, third, offsets, counts],
            ))
            .unwrap();
            assert_eq!(memory::pointer(&host, third).unwrap(), guest_buffer);
            assert_eq!(
                memory::read::<4>(&host, offsets).unwrap(),
                first_constant.to_le_bytes()
            );
            assert_eq!(
                memory::read::<4>(&host, counts).unwrap(),
                16u32.to_le_bytes()
            );
        }
        host.store(144, &4097u32.to_le_bytes());
        assert_eq!(
            ready(process.invoke(
                &mut host,
                backend,
                context1,
                119,
                &[3, 1, first, offsets, counts]
            )),
            Err(Error::INVALID_ARGUMENT)
        );
        assert_eq!(
            device
                .immediate_context()
                .constant_buffer_range(ConstantStage::Vertex, 3)
                .unwrap()
                .1,
            [4096, 16]
        );
        ready(process.invoke(&mut host, backend, base_context, 7, &[3, 1, first])).unwrap();
        assert_eq!(
            device
                .immediate_context()
                .constant_buffer_range(ConstantStage::Vertex, 3)
                .unwrap()
                .1,
            [0, 4096]
        );
        ready(process.invoke(&mut host, backend, context1, 119, &[3, 1, 0, 0, 0])).unwrap();
        assert!(
            device
                .immediate_context()
                .constant_buffer_range(ConstantStage::Vertex, 3)
                .is_none()
        );
    }
}

#[test]
fn context1_clear_clips_signed_rectangles_and_captures_deferred_arguments() {
    use crate::{
        direct3d11::{Texture2DDesc, TextureBind, TextureUsage},
        graphics::{PixelFormat, Rect},
    };
    #[derive(Default)]
    struct Observe(Vec<(Vec<Rect>, [f32; 4])>);
    impl Renderer for Observe {
        fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }

        fn clear(&mut self, clear: Clear<'_>) -> std::result::Result<(), RenderError> {
            self.0.push((clear.rects.to_vec(), clear.color.unwrap()));
            Ok(())
        }
    }
    let backend = &mut Observe::default();
    let mut host = Guest::new(PointerWidth::Bits64);
    let factory = factory();
    let device = Device::new(factory.enum_adapter(0).unwrap(), backend);
    let mut process = Process::new(factory);
    let texture = device
        .create_texture_2d(
            Texture2DDesc {
                width: 7,
                height: 5,
                mip_levels: 1,
                format: PixelFormat::Abgr8888,
                usage: TextureUsage::Default,
                bind: TextureBind::RENDER_TARGET,
            },
            None,
        )
        .unwrap();
    let target = device.create_render_target_view(&texture).unwrap();
    let target_out = host.base + 64;
    let context_out = host.base + 80;
    process
        .output(
            &mut host,
            target_out,
            Object::RenderTarget(target),
            Interface::RenderTargetView,
        )
        .unwrap();
    let deferred = Rc::new(RefCell::new(device.create_deferred_context().unwrap()));
    process
        .output(
            &mut host,
            context_out,
            Object::Deferred(deferred.clone()),
            Interface::DeviceContext1,
        )
        .unwrap();
    let context = memory::pointer(&host, context_out).unwrap();
    let target = memory::pointer(&host, target_out).unwrap();
    let color = [0., 0.5f32, 1., 1.];
    let color_address = host.store(128, &color.map(f32::to_le_bytes).concat());
    let rect_bytes = [-5i32, 2, 3, 8, 7, 0, 7, 5].map(i32::to_le_bytes).concat();
    let rect_address = host.store(160, &rect_bytes);
    ready(process.invoke(
        &mut host,
        backend,
        context,
        132,
        &[target, color_address, rect_address, 2],
    ))
    .unwrap();
    host.store(128, &[0; 16]);
    host.store(160, &[0; 32]);
    let list = deferred
        .borrow_mut()
        .finish_command_list_with_state(false)
        .unwrap();
    device
        .immediate_context()
        .execute_command_list_with_state(backend, &list, false)
        .unwrap();
    assert_eq!(
        backend.0,
        [(
            vec![Rect {
                left: 0,
                top: 2,
                right: 3,
                bottom: 5
            }],
            color
        )]
    );
}

#[test]
fn context1_output_state_interfaces_use_native_descriptor_sizes() {
    use crate::graphics::programmable::LogicOp;
    struct LogicBackend;
    impl Renderer for LogicBackend {
        fn supports_output_logic(&self) -> bool {
            true
        }

        fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }

        fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
    }
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let backend = &mut LogicBackend;
        let factory = factory();
        let device = Device::new(factory.enum_adapter(0).unwrap(), backend);
        let mut process = Process::new(factory);
        let device_out = host.base + 64;
        let state_out = host.base + 96;
        let base_out = host.base + 112;
        let descriptor_out = host.base + 512;
        process
            .output(
                &mut host,
                device_out,
                Object::Device(device),
                Interface::Device1,
            )
            .unwrap();
        let device = memory::pointer(&host, device_out).unwrap();
        let mut blend = [0u8; 328];
        blend[12..16].copy_from_slice(&1u32.to_le_bytes());
        blend[40..44].copy_from_slice(&(LogicOp::Xor as u32).to_le_bytes());
        blend[44] = 5;
        let desc = host.store(128, &blend);
        ready(process.invoke(&mut host, backend, device, 45, &[desc, state_out])).unwrap();
        let blend1 = memory::pointer(&host, state_out).unwrap();
        ready(process.invoke(&mut host, backend, device, 45, &[desc, base_out])).unwrap();
        let again = memory::pointer(&host, base_out).unwrap();
        assert_eq!(again, blend1);
        ready(process.invoke(&mut host, backend, again, 2, &[])).unwrap();
        ready(process.invoke(&mut host, backend, blend1, 8, &[descriptor_out])).unwrap();
        let observed = memory::read::<328>(&host, descriptor_out).unwrap();
        assert_eq!(&observed[12..16], &1u32.to_le_bytes());
        assert_eq!(&observed[40..44], &(LogicOp::Xor as u32).to_le_bytes());
        assert_eq!(observed[44], 5);
        let iid = host.store(864, &Interface::BlendState.iid());
        ready(process.invoke(&mut host, backend, blend1, 0, &[iid, base_out])).unwrap();
        let base = memory::pointer(&host, base_out).unwrap();
        assert_eq!(
            host.interface(base).unwrap().id,
            host.interface(blend1).unwrap().id
        );
        ready(process.invoke(&mut host, backend, base, 7, &[descriptor_out])).unwrap();
        assert_eq!(memory::read::<264>(&host, descriptor_out).unwrap()[36], 5);

        let mut raster = [0u8; 44];
        raster[0..4].copy_from_slice(&3u32.to_le_bytes());
        raster[4..8].copy_from_slice(&1u32.to_le_bytes());
        raster[24..28].copy_from_slice(&1u32.to_le_bytes());
        let desc = host.store(128, &raster);
        ready(process.invoke(&mut host, backend, device, 46, &[desc, state_out])).unwrap();
        let rasterizer = memory::pointer(&host, state_out).unwrap();
        ready(process.invoke(&mut host, backend, device, 46, &[desc, base_out])).unwrap();
        let again = memory::pointer(&host, base_out).unwrap();
        assert_eq!(again, rasterizer);
        ready(process.invoke(&mut host, backend, again, 2, &[])).unwrap();
        ready(process.invoke(&mut host, backend, rasterizer, 8, &[descriptor_out])).unwrap();
        assert_eq!(memory::read::<44>(&host, descriptor_out).unwrap(), raster);
        host.store(168, &4u32.to_le_bytes());
        assert_eq!(
            ready(process.invoke(&mut host, backend, device, 46, &[desc, state_out])),
            Err(Error::UNSUPPORTED)
        );
        assert_eq!(memory::pointer(&host, state_out).unwrap(), rasterizer);
    }
}

#[test]
fn discard_view1_captures_clipped_regions_and_resolves_each_replay() {
    use crate::{
        direct3d11::{Texture2DDesc, TextureBind, TextureUsage},
        graphics::{
            Image, PixelFormat, Rect,
            modern::{DepthReadOnly, TextureAspect, TextureSupport},
        },
    };
    #[derive(Default)]
    struct Probe(Vec<(u64, u64, Option<TextureAspect>, Rect)>);
    impl Renderer for Probe {
        fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
        fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
        fn modern_texture_support(&self, f: PixelFormat) -> TextureSupport {
            TextureSupport {
                mip: true,
                ..Backend.modern_texture_support(f)
            }
        }
        fn discard_image_region(&mut self, image: &Image, aspect: Option<TextureAspect>, r: Rect) {
            self.0.push((image.id(), image.revision(), aspect, r));
        }
    }
    let mut host = Guest::new(PointerWidth::Bits64);
    let factory = factory();
    let mut backend = Probe::default();
    let device = Device::new(factory.enum_adapter(0).unwrap(), &backend);
    let mut process = Process::new(factory);
    let desc = Texture2DDesc {
        width: 8,
        height: 8,
        mip_levels: 2,
        usage: TextureUsage::Default,
        bind: TextureBind::RENDER_TARGET,
        format: PixelFormat::Abgr8888,
    };
    let texture = device.create_texture_2d_array(desc, 2, None).unwrap();
    let view = device
        .create_render_target_view_at_layer(&texture, 1, 1)
        .unwrap();
    let selected = texture.storage.subresource(1, 1).unwrap();
    let address = host.base + 64;
    process
        .output(
            &mut host,
            address,
            Object::RenderTarget(view),
            Interface::RenderTargetView,
        )
        .unwrap();
    let pointer = memory::pointer(&host, address).unwrap();
    let args = [pointer, host.base + 96, 2];
    for (i, word) in [-2i32, 1, 2, 5, 12, 12, 14, 14].into_iter().enumerate() {
        host.store(96 + i * 4, &word.to_le_bytes());
    }
    let immediate = device.immediate_context();
    let deferred = Rc::new(RefCell::new(device.create_deferred_context().unwrap()));
    for context in [
        Object::Immediate(immediate.clone()),
        Object::Deferred(deferred.clone()),
    ] {
        process
            .context1_call(
                &mut host,
                &mut backend,
                context,
                133,
                memory::Arguments::new(&args),
            )
            .unwrap();
    }
    let expected = Rect {
        left: 0,
        top: 1,
        right: 2,
        bottom: 4,
    };
    assert_eq!(
        backend.0,
        [(
            selected.id(),
            selected.revision(),
            Some(TextureAspect::Color),
            expected
        )]
    );
    let list = deferred.borrow_mut().finish_command_list().unwrap();
    host.memory[96..128].fill(0);
    for byte in [7, 9] {
        selected.replace_bytes(&[byte; 64]).unwrap();
        let version = selected.revision();
        immediate.execute_command_list(&mut backend, &list).unwrap();
        assert_eq!(
            backend.0.last(),
            Some(&(selected.id(), version, Some(TextureAspect::Color), expected))
        );
        selected
            .try_read(|data| assert_eq!(&data[..16], &[byte; 16]))
            .unwrap();
    }
    assert_eq!(backend.0.len(), 3);
    let depth = device
        .create_texture_2d(
            Texture2DDesc {
                format: PixelFormat::Z24S8,
                bind: TextureBind::DEPTH_STENCIL,
                mip_levels: 1,
                ..desc
            },
            None,
        )
        .unwrap();
    let view = device
        .create_depth_stencil_view_at_layer(&depth, 0, 0, DepthReadOnly::DEPTH)
        .unwrap();
    crate::direct3d11::revision1_discard::DiscardTarget::Depth(view)
        .execute(&device, &mut backend, None)
        .unwrap();
    assert_eq!(backend.0.len(), 4);
    assert_eq!(backend.0[3].2, Some(TextureAspect::Stencil));
}
