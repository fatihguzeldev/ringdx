use super::*;
use crate::direct3d11::{BufferBind, BufferDesc, BufferUsage};

#[test]
fn depth_only_clear_view_uses_admitted_depth_and_clips_guest_rects() {
    use crate::{
        direct3d11::{Texture2DDesc, TextureBind, TextureUsage, queries::FEATURE_D3D11_OPTIONS1},
        graphics::{Image, PixelFormat, Rect, modern::TextureSupport},
    };

    struct DepthBackend {
        enabled: bool,
        writes: Vec<(Option<f32>, Option<u8>, Vec<Rect>)>,
    }
    impl Renderer for DepthBackend {
        fn modern_texture_support(&self, format: PixelFormat) -> TextureSupport {
            Backend.modern_texture_support(format)
        }

        fn supports_versioned_transfers(&self) -> bool {
            self.enabled
        }

        fn clear_depth_stencil_rects(
            &mut self,
            _: &Image,
            depth: Option<f32>,
            stencil: Option<u8>,
            rects: &[Rect],
        ) -> std::result::Result<(), RenderError> {
            self.writes.push((depth, stencil, rects.to_vec()));
            Ok(())
        }

        fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }

        fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
    }

    for enabled in [false, true] {
        let mut host = Guest::new(PointerWidth::Bits64);
        let mut renderer = DepthBackend {
            enabled,
            writes: Vec::new(),
        };
        let factory = factory();
        let device = Device::new(factory.enum_adapter(0).unwrap(), &renderer);
        let mut options = [0; 16];
        device
            .check_feature_support(FEATURE_D3D11_OPTIONS1, &mut options)
            .unwrap();
        assert_eq!(memory::at_u32(&options, 8), u32::from(enabled));
        let texture = device
            .create_texture_2d(
                Texture2DDesc {
                    width: 4,
                    height: 3,
                    mip_levels: 1,
                    format: PixelFormat::Z16,
                    usage: TextureUsage::Default,
                    bind: TextureBind::DEPTH_STENCIL,
                },
                None,
            )
            .unwrap();
        let view = device.create_depth_stencil_view(&texture, 0).unwrap();
        let mut process = Process::new(factory);
        let context_out = host.base + 32;
        let view_out = host.base + 48;
        process
            .output(
                &mut host,
                context_out,
                Object::Immediate(device.immediate_context()),
                Interface::DeviceContext2,
            )
            .unwrap();
        process
            .output(
                &mut host,
                view_out,
                Object::DepthStencil(view),
                Interface::DepthStencilView,
            )
            .unwrap();
        let context = memory::pointer(&host, context_out).unwrap();
        let view = memory::pointer(&host, view_out).unwrap();
        let color = host.store(64, &[0.5f32, 37., 1., 0.].map(f32::to_le_bytes).concat());
        let rectangle = host.store(80, &[-1i32, 1, 3, 6].map(i32::to_le_bytes).concat());
        let result = ready(process.invoke(
            &mut host,
            &mut renderer,
            context,
            132,
            &[view, color, rectangle, 1],
        ));
        if enabled {
            assert_eq!(result, Ok(0));
            assert_eq!(
                renderer.writes,
                [(
                    Some(0.5),
                    None,
                    vec![Rect {
                        left: 0,
                        top: 1,
                        right: 3,
                        bottom: 3
                    }]
                )]
            );
        } else {
            assert_eq!(result, Err(Error::UNSUPPORTED));
            assert!(renderer.writes.is_empty());
        }
    }
}

#[test]
fn tile_mapping_coordinates_default_to_single_tiles_when_sizes_are_null() {
    use crate::graphics::tiled::TILE_BYTES;

    #[derive(Default)]
    struct TileBackend(u32, u32, u32);
    impl Renderer for TileBackend {
        fn draw_modern(
            &mut self,
            draw: &crate::graphics::modern::Draw<'_>,
        ) -> std::result::Result<(), RenderError> {
            assert!(draw.indices.is_some());
            assert_eq!(draw.range, 0..3);
            self.1 += 1;
            Ok(())
        }
        fn tiled_resources_tier(&self) -> u32 {
            self.2
        }
        fn submit_pending(&mut self) -> std::result::Result<(), RenderError> {
            self.0 += 1;
            Ok(())
        }
        fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
        fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
    }

    for (width, tier) in [PointerWidth::Bits32, PointerWidth::Bits64]
        .into_iter()
        .flat_map(|width| [(width, 0), (width, 2)])
    {
        let factory = factory();
        let mut renderer = TileBackend(0, 0, tier);
        let device = Device::new(factory.enum_adapter(0).unwrap(), &renderer);
        let mut process = Process::new(factory);
        let mut host = Guest::new(width);
        use crate::{
            direct3d11::{
                BufferBind, BufferDesc, BufferUsage, Texture2DDesc, TextureBind, TextureUsage,
                test_dxbc,
            },
            graphics::{
                PixelFormat,
                modern::Viewport,
                programmable::{Assembly, IndexWidth},
            },
        };
        let ctx = device.immediate_context();
        let target = device
            .create_texture_2d(
                Texture2DDesc {
                    width: 2,
                    height: 2,
                    mip_levels: 1,
                    format: PixelFormat::Abgr8888,
                    bind: TextureBind::RENDER_TARGET,
                    usage: TextureUsage::Default,
                },
                None,
            )
            .unwrap();
        ctx.set_render_target(Some(&device.create_render_target_view(&target).unwrap()))
            .unwrap();
        let [vs, _] = test_dxbc::draw_auto_stream_shaders(2);
        ctx.set_vertex_shader(Some(&device.create_vertex_shader(&vs).unwrap()))
            .unwrap();
        ctx.set_pixel_shader(Some(
            &device
                .create_pixel_shader(&test_dxbc::flat_pixel_shader())
                .unwrap(),
        ))
        .unwrap();
        ctx.set_viewport(Some(Viewport {
            x: 0.,
            y: 0.,
            width: 2.,
            height: 2.,
            near: 0.,
            far: 1.,
        }))
        .unwrap();
        ctx.set_topology(Some(Assembly::Triangles)).unwrap();
        let index = device
            .create_buffer(
                BufferDesc {
                    byte_width: 6,
                    bind: BufferBind::INDEX,
                    usage: BufferUsage::Immutable,
                },
                Some(&[0, 0, 1, 0, 2, 0]),
            )
            .unwrap();
        ctx.set_index_buffer(Some(&index), IndexWidth::U16, 0)
            .unwrap();
        let device_out = host.base + 32;
        let context_out = host.base + 48;
        let tiled_out = host.base + 64;
        let pool_out = host.base + 80;
        process
            .output(
                &mut host,
                device_out,
                Object::Device(device),
                Interface::Device2,
            )
            .unwrap();
        let device = memory::pointer(&host, device_out).unwrap();
        macro_rules! call {
            ($object:expr, $slot:expr, $args:expr) => {
                ready(process.invoke(&mut host, &mut renderer, $object, $slot, $args))
            };
        }
        call!(device, 50, &[context_out]).unwrap();
        let context = memory::pointer(&host, context_out).unwrap();
        let tiled_desc = [3 * TILE_BYTES, 0, 0, 0, 0x40000, 0]
            .map(u32::to_le_bytes)
            .concat();
        let tiled_desc = host.store(128, &tiled_desc);
        let pool_desc = [3 * TILE_BYTES, 0, 0, 0, 0x20000, 0]
            .map(u32::to_le_bytes)
            .concat();
        let pool_desc = host.store(160, &pool_desc);
        if tier == 0 {
            host.store(64, &[0xcd; 8]);
            assert_eq!(
                call!(device, 3, &[tiled_desc, 0, tiled_out]),
                Err(Error::UNSUPPORTED)
            );
            assert_eq!(&host.memory[64..72], &[0xcd; 8]);
            call!(context, 12, &[3, 0, 0]).unwrap();
            assert_eq!(renderer.1, 1);
            continue;
        }
        call!(device, 3, &[tiled_desc, 0, tiled_out]).unwrap();
        call!(device, 3, &[pool_desc, 0, pool_out]).unwrap();
        let tiled = memory::pointer(&host, tiled_out).unwrap();
        let pool = memory::pointer(&host, pool_out).unwrap();
        let coordinates = [0u32, 0, 0, 0, 2, 0, 0, 0].map(u32::to_le_bytes).concat();
        let coordinates = host.store(192, &coordinates);
        let offsets = host.store(240, &1u32.to_le_bytes());
        let mut arguments = [tiled, 2, coordinates, 0, pool, 1, 0, offsets, 0, 0];
        call!(context, 134, &arguments).unwrap();
        assert_eq!(renderer.0, 1);
        arguments[9] = 1;
        call!(context, 134, &arguments).unwrap();
        assert_eq!(renderer.0, 1);
        let Object::Buffer(buffer) = process.get(&host, tiled, Interface::Buffer).unwrap() else {
            unreachable!()
        };
        let tiles = buffer.1.memory.tiled_resource().unwrap();
        assert!(
            tiles
                .accesses(0)
                .into_iter()
                .next()
                .unwrap()
                .memory
                .is_some()
        );
        assert!(
            tiles
                .accesses(1)
                .into_iter()
                .next()
                .unwrap()
                .memory
                .is_none()
        );
        assert!(
            tiles
                .accesses(2)
                .into_iter()
                .next()
                .unwrap()
                .memory
                .is_some()
        );
        assert_eq!(
            call!(context, 134, &[tiled, 2, 0, 0, pool, 1, 0, offsets, 0, 0]),
            Err(Error::INVALID_ARGUMENT)
        );
        let page = |index| {
            tiles
                .accesses(index)
                .into_iter()
                .next()
                .unwrap()
                .memory
                .unwrap()
                .id()
        };
        let input = [page(0), page(2)];
        let before = host.interfaces.len();
        arguments[4] = tiled;
        assert_eq!(
            call!(context, 134, &arguments),
            Err(Error::INVALID_ARGUMENT)
        );
        assert_eq!([page(0), page(2)], input);
        assert_eq!(host.interfaces.len(), before);
        assert_eq!(renderer.0, 1);
        assert_eq!(memory::pointer(&host, pool_out).unwrap(), pool);
        call!(context, 12, &[3, 0, 0]).unwrap();
        assert_eq!(renderer.1, 1);
        assert_eq!([page(0), page(2)], input);
        let offsets = host.store(240, [2u32, 1].map(u32::to_le_bytes).as_flattened());
        call!(
            context,
            134,
            &[tiled, 2, coordinates, 0, pool, 2, 0, offsets, 0, 0]
        )
        .unwrap();
        assert_eq!([page(0), page(2)], [input[1], input[0]]);
        assert_eq!(renderer.0, 2);
    }
}

#[test]
fn annotations_skip_guest_memory_when_disabled_and_replay_in_order() {
    use crate::graphics::CommandAnnotation;

    #[derive(Default)]
    struct Trace(Vec<CommandAnnotation>);
    impl Renderer for Trace {
        fn annotate_commands(
            &mut self,
            annotation: &CommandAnnotation,
        ) -> std::result::Result<(), RenderError> {
            self.0.push(annotation.clone());
            Ok(())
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
        let mut renderer = Trace::default();
        let factory = factory();
        let device = Device::new(factory.enum_adapter(0).unwrap(), &renderer);
        let mut process = Process::new(factory);
        let device_out = host.base + 64;
        let immediate_out = host.base + 80;
        let deferred_out = host.base + 96;
        let commands_out = host.base + 112;
        process
            .output(
                &mut host,
                device_out,
                Object::Device(device),
                Interface::Device2,
            )
            .unwrap();
        let device = memory::pointer(&host, device_out).unwrap();
        macro_rules! call {
            ($object:expr, $slot:expr, $args:expr) => {
                ready(process.invoke(&mut host, &mut renderer, $object, $slot, $args)).unwrap()
            };
        }
        call!(device, 50, &[immediate_out]);
        call!(device, 51, &[0, deferred_out]);
        let immediate = memory::pointer(&host, immediate_out).unwrap();
        let deferred = memory::pointer(&host, deferred_out).unwrap();
        assert_eq!(call!(deferred, 140, &[]), 0);
        call!(deferred, 141, &[1, 7]);
        assert!(renderer.0.is_empty());

        let label = "draw #d"
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>();
        let label = host.store(160, &label);
        host.annotation_context = Some(host.interface(deferred).unwrap().id);
        assert_eq!(call!(immediate, 140, &[]), 0);
        assert_eq!(call!(deferred, 140, &[]), 1);
        call!(deferred, 143, &[]);
        call!(deferred, 142, &[label, 0xffff_fffe]);
        call!(deferred, 142, &[0, 17]);
        call!(deferred, 141, &[label, 18]);
        call!(deferred, 143, &[]);
        call!(
            deferred,
            ContextMethod::FinishCommandList as u32,
            &[0, commands_out]
        );
        assert!(renderer.0.is_empty());

        host.store(160, &[0; 16]);
        let commands = memory::pointer(&host, commands_out).unwrap();
        for _ in 0..2 {
            call!(
                immediate,
                ContextMethod::ExecuteCommandList as u32,
                &[commands, 0]
            );
        }
        let expected = [
            CommandAnnotation::Begin {
                label: "draw #d".into(),
                value: -2,
            },
            CommandAnnotation::Begin {
                label: "".into(),
                value: 17,
            },
            CommandAnnotation::Marker {
                label: "draw #d".into(),
                value: 18,
            },
            CommandAnnotation::End,
            CommandAnnotation::End,
        ];
        assert_eq!(&renderer.0[..expected.len()], &expected);
        assert_eq!(&renderer.0[expected.len()..], &expected);
    }
}

#[test]
fn device2_preserves_context_identity_and_initializes_dense_tiling_outputs() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let mut backend = Backend;
        let factory = factory();
        let device = Device::new(factory.enum_adapter(0).unwrap(), &backend);
        let mut process = Process::new(factory);
        let first = host.base + 64;
        let second = host.base + 80;
        let third = host.base + 96;
        process
            .output(
                &mut host,
                first,
                Object::Device(device.clone()),
                Interface::Device,
            )
            .unwrap();
        let base = memory::pointer(&host, first).unwrap();
        let iid = host.store(112, &Interface::Device2.iid());
        ready(process.invoke(&mut host, &mut backend, base, 0, &[iid, second])).unwrap();
        let device2 = memory::pointer(&host, second).unwrap();
        assert_eq!(
            host.interface(base).unwrap().id,
            host.interface(device2).unwrap().id
        );
        ready(process.invoke(&mut host, &mut backend, base, 40, &[first])).unwrap();
        ready(process.invoke(&mut host, &mut backend, device2, 50, &[second])).unwrap();
        let context = memory::pointer(&host, first).unwrap();
        let context2 = memory::pointer(&host, second).unwrap();
        assert_eq!(
            host.interface(context).unwrap().id,
            host.interface(context2).unwrap().id
        );
        assert_eq!(
            host.interface(context2).unwrap().interface(),
            Interface::DeviceContext2
        );
        ready(process.invoke(&mut host, &mut backend, device2, 51, &[0, third])).unwrap();
        let deferred = memory::pointer(&host, third).unwrap();
        assert_ne!(
            host.interface(context2).unwrap().id,
            host.interface(deferred).unwrap().id
        );
        let buffer = device
            .create_buffer(
                BufferDesc {
                    byte_width: 16,
                    bind: BufferBind::VERTEX,
                    usage: BufferUsage::Default,
                },
                None,
            )
            .unwrap();
        process
            .output(&mut host, first, Object::Buffer(buffer), Interface::Buffer)
            .unwrap();
        let buffer = memory::pointer(&host, first).unwrap();
        let outputs = host.store(160, &[255; 40]);
        ready(process.invoke(
            &mut host,
            &mut backend,
            device2,
            52,
            &[
                buffer,
                outputs,
                outputs + 4,
                outputs + 16,
                outputs + 28,
                7,
                outputs + 32,
            ],
        ))
        .unwrap();
        assert_eq!(memory::read::<32>(&host, outputs).unwrap(), [0; 32]);
        assert_eq!(memory::read::<8>(&host, outputs + 32).unwrap(), [255; 8]);
    }
}

#[test]
fn default_buffer_map_obeys_declared_access_and_reuses_the_allocation() {
    use crate::direct3d11::queries::FEATURE_D3D11_OPTIONS1;

    let mut host = Guest::new(PointerWidth::Bits64);
    let mut backend = Backend;
    let factory = factory();
    let device = Device::new(factory.enum_adapter(0).unwrap(), &backend);
    let mut options = [0; 16];
    device
        .check_feature_support(FEATURE_D3D11_OPTIONS1, &mut options)
        .unwrap();
    assert_eq!(&options[12..], &1u32.to_le_bytes());
    let mut process = Process::new(factory);
    let device_out = host.base + 64;
    let buffer_out = host.base + 80;
    let context_out = host.base + 96;
    let desc = host.store(
        112,
        &[16u32, 0, BufferBind::SHADER_RESOURCE.0, 0x30000, 0, 0]
            .map(u32::to_le_bytes)
            .concat(),
    );
    let mapped = host.base + 192;
    process
        .output(
            &mut host,
            device_out,
            Object::Device(device),
            Interface::Device,
        )
        .unwrap();
    let device = memory::pointer(&host, device_out).unwrap();
    ready(process.invoke(&mut host, &mut backend, device, 40, &[context_out])).unwrap();
    let context = memory::pointer(&host, context_out).unwrap();
    ready(process.invoke(&mut host, &mut backend, device, 3, &[desc, 0, buffer_out])).unwrap();
    let buffer = memory::pointer(&host, buffer_out).unwrap();
    ready(process.invoke(&mut host, &mut backend, buffer, 10, &[buffer_out + 128])).unwrap();
    assert_eq!(
        memory::read::<24>(&host, buffer_out + 128).unwrap(),
        memory::read::<24>(&host, desc).unwrap()
    );
    assert_eq!(
        ready(process.invoke(
            &mut host,
            &mut backend,
            context,
            14,
            &[buffer, 0, 4, 0, mapped]
        )),
        Err(Error::INVALID_ARGUMENT)
    );
    ready(process.invoke(
        &mut host,
        &mut backend,
        context,
        14,
        &[buffer, 0, 3, 0, mapped],
    ))
    .unwrap();
    let data = memory::pointer(&host, mapped).unwrap();
    memory::bytes(&mut host, data + 4, &[17, 19, 23, 29]).unwrap();
    ready(process.invoke(&mut host, &mut backend, context, 15, &[buffer, 0])).unwrap();
    ready(process.invoke(
        &mut host,
        &mut backend,
        context,
        14,
        &[buffer, 0, 1, 0, mapped],
    ))
    .unwrap();
    let data = memory::pointer(&host, mapped).unwrap();
    assert_eq!(
        memory::read::<16>(&host, data).unwrap(),
        [0, 0, 0, 0, 17, 19, 23, 29, 0, 0, 0, 0, 0, 0, 0, 0]
    );
    ready(process.invoke(&mut host, &mut backend, context, 15, &[buffer, 0])).unwrap();
}

#[test]
fn guest_accepts_unmodified_fxc_linkage_and_rejects_truncated_container() {
    let bytes = include_bytes!("../../../tests/support/dxbc_fxc/interface1.dxbc");
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        h.memory.resize(256 + bytes.len(), 0);
        let mut p = Process::new(factory());
        let device = Device::new(factory().enum_adapter(0).unwrap(), &Backend);
        let out = h.base + 64;
        p.output(&mut h, out, Object::Device(device), Interface::Device)
            .unwrap();
        let device = memory::pointer(&h, out).unwrap();
        ready(p.invoke(
            &mut h,
            &mut Backend,
            device,
            DeviceMethod::CreateClassLinkage as u32,
            &[out],
        ))
        .unwrap();
        let linkage = memory::pointer(&h, out).unwrap();
        let blob = h.store(256, bytes);
        let create = DeviceMethod::CreatePixelShader as u32;
        let length = bytes.len() as u64;
        assert_eq!(
            ready(p.invoke(
                &mut h,
                &mut Backend,
                device,
                create,
                &[blob, length - 1, linkage, out]
            )),
            Err(Error::INVALID_ARGUMENT)
        );
        assert_eq!(memory::pointer(&h, out).unwrap(), linkage);
        ready(p.invoke(
            &mut h,
            &mut Backend,
            device,
            create,
            &[blob, length, linkage, out],
        ))
        .unwrap();
        let shader = memory::pointer(&h, out).unwrap();
        assert_eq!(
            h.interface(shader).unwrap().interface(),
            Interface::PixelShader
        );
    }
}
