use super::*;
use crate::{
    direct3d11::{
        BufferBind, BufferDesc, BufferLayout, BufferUnorderedAccessView, BufferUsage, CpuAccess,
        OutputUav, OutputUavSlot, Texture2DDesc, Texture3DDesc, TextureBind, TextureUsage,
    },
    graphics::{
        PixelFormat, TypedFormat,
        modern::{BufferMemory, TextureSupport},
    },
    shaders::dxbc::CounterMode,
};

struct OmBackend;
impl Renderer for OmBackend {
    fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }

    fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }

    fn modern_texture_support(&self, format: PixelFormat) -> TextureSupport {
        TextureSupport {
            texture_2d: true,
            texture_3d: true,
            render_target: true,
            depth_stencil: true,
            typed_uav_store: format == PixelFormat::Typed(TypedFormat::R32Uint),
            ..Default::default()
        }
    }

    fn copy_modern_buffer(
        &mut self,
        source: &BufferMemory,
        source_offset: u32,
        destination: &BufferMemory,
        destination_offset: u32,
        size: u32,
    ) -> std::result::Result<(), RenderError> {
        let input = source.cpu_contents().unwrap();
        let mut output = destination.cpu_contents().unwrap().to_vec();
        let source_range = source_offset as usize..(source_offset + size) as usize;
        let destination_range = destination_offset as usize..(destination_offset + size) as usize;
        output[destination_range].copy_from_slice(&input[source_range]);
        destination.replace_cpu_contents(output.into());
        Ok(())
    }
}

#[test]
fn volume_rtvs_track_slices_while_unordered_writes_use_the_mip_subresource() {
    let device = Device::new(factory().enum_adapter(0).unwrap(), &OmBackend);
    let texture = device
        .create_texture_3d(
            Texture3DDesc {
                width: 4,
                height: 4,
                depth: 8,
                mip_levels: 2,
                format: PixelFormat::Typed(TypedFormat::R32Uint),
                bind: TextureBind::RENDER_TARGET | TextureBind::UNORDERED_ACCESS,
                usage: TextureUsage::Default,
            },
            None,
        )
        .unwrap();
    let a = device
        .create_volume_render_target_view(&texture, 0, 0, 1)
        .unwrap();
    let b = device
        .create_volume_render_target_view(&texture, 0, 1, 1)
        .unwrap();
    let overlapping = device
        .create_volume_unordered_access_view(&texture, 0, 2, 1)
        .unwrap();
    let other = device
        .create_volume_unordered_access_view(&texture, 1, 0, 1)
        .unwrap();
    let context = device.immediate_context();
    assert_eq!(
        context.set_render_target_slots(&[Some(&a), Some(&a)], None),
        Err(Error::INVALID_ARGUMENT)
    );
    context
        .set_render_target_slots(&[Some(&a), Some(&b)], None)
        .unwrap();
    context
        .set_compute_texture_unordered_access_view(1, Some(&other))
        .unwrap();
    assert!(
        context
            .render_target()
            .is_some_and(|view| view.same_object(&a))
    );
    context
        .set_compute_texture_unordered_access_view(0, Some(&overlapping))
        .unwrap();
    assert!(context.render_target_slots().0.iter().all(Option::is_none));
    context
        .set_render_target_slots(&[Some(&a), Some(&b)], None)
        .unwrap();
    assert!(context.compute_texture_unordered_access_view(0).is_none());
    assert!(
        context
            .compute_texture_unordered_access_view(1)
            .is_some_and(|view| view.same_object(&other))
    );
}

fn counter(device: &Device) -> BufferUnorderedAccessView {
    let buffer = device
        .create_storage_buffer(
            BufferDesc {
                byte_width: 16,
                bind: BufferBind::UNORDERED_ACCESS | BufferBind::SHADER_RESOURCE,
                usage: BufferUsage::Default,
            },
            BufferLayout::Structured { stride: 4 },
            None,
        )
        .unwrap();
    device
        .create_buffer_unordered_access_view_with_counter(&buffer, 0..4, CounterMode::Counter)
        .unwrap()
}

fn staging(device: &Device) -> Buffer {
    device
        .create_buffer(
            BufferDesc {
                byte_width: 4,
                bind: BufferBind(0),
                usage: BufferUsage::Staging(CpuAccess::Read),
            },
            None,
        )
        .unwrap()
}

fn read_counter(
    context: &ImmediateContext,
    backend: &mut OmBackend,
    staging: &Buffer,
    uav: &BufferUnorderedAccessView,
) -> u32 {
    context
        .copy_structure_count(backend, staging, 0, uav)
        .unwrap();
    u32::from_le_bytes(
        staging.1.memory.cpu_contents().unwrap()[..4]
            .try_into()
            .unwrap(),
    )
}

fn publish(process: &mut Process, guest: &mut Guest, object: Object) -> u64 {
    let address = guest.base + 32;
    let interface = object.primary();
    process.output(guest, address, object, interface).unwrap();
    memory::pointer(guest, address).unwrap()
}

fn pointer_array(guest: &mut Guest, offset: usize, objects: &[u64]) -> u64 {
    let width = memory::pointer_bytes(guest);
    let raw = objects
        .iter()
        .flat_map(|object| object.to_le_bytes().into_iter().take(width))
        .collect::<Vec<_>>();
    guest.store(offset, &raw)
}

#[test]
fn guest_om_sets_and_gets_all_views_and_counters_atomically() {
    let keep = u64::from(u32::MAX);
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let mut process = Process::new(factory());
        let mut backend = OmBackend;
        let device = Device::new(factory().enum_adapter(0).unwrap(), &backend);
        let context = device.immediate_context();
        let ctx = publish(&mut process, &mut host, Object::Immediate(context.clone()));
        let size = memory::pointer_bytes(&host) as u64;
        let staging = staging(&device);
        let tex = Texture2DDesc {
            width: 2,
            height: 2,
            mip_levels: 1,
            format: PixelFormat::Typed(TypedFormat::R32Uint),
            bind: TextureBind::RENDER_TARGET | TextureBind::UNORDERED_ACCESS,
            usage: TextureUsage::Default,
        };
        let texture = device.create_texture_2d(tex, None).unwrap();
        let texture_uav = device
            .create_texture_unordered_access_view(&texture, 0)
            .unwrap();
        let target0 = device.create_render_target_view(&texture).unwrap();
        let target1 = device
            .create_render_target_view(&device.create_texture_2d(tex, None).unwrap())
            .unwrap();
        let depth = device
            .create_texture_2d(
                Texture2DDesc {
                    format: PixelFormat::Z16,
                    bind: TextureBind::DEPTH_STENCIL,
                    ..tex
                },
                None,
            )
            .unwrap();
        let depth = device.create_depth_stencil_view(&depth, 0).unwrap();
        let rt0 = publish(&mut process, &mut host, Object::RenderTarget(target0));
        let rt1 = publish(&mut process, &mut host, Object::RenderTarget(target1));
        let dsv = publish(&mut process, &mut host, Object::DepthStencil(depth));
        let texture_uav = publish(&mut process, &mut host, Object::TextureUav(texture_uav));
        let first = counter(&device);
        let second = counter(&device);
        let uav0 = publish(&mut process, &mut host, Object::BufferUav(first.clone()));
        let uav1 = publish(&mut process, &mut host, Object::BufferUav(second.clone()));
        let set = ContextMethod::OMSetRenderTargetsAndUnorderedAccessViews as u32;
        let get = ContextMethod::OMGetRenderTargetsAndUnorderedAccessViews as u32;
        let invalid = host.base + 8192;
        let read_rt = host.base + 192;
        let read_ds = host.base + 256;
        let read_uav = host.base + 288;
        let rts = pointer_array(&mut host, 384, &[rt0, 0, rt1]);
        let uavs = pointer_array(&mut host, 448, &[uav0, 0, 0, 0, uav1]);
        let counts = host.store(544, &[7u32, 0, 0, 0, 9].map(u32::to_le_bytes).concat());
        context
            .set_compute_unordered_access_view_with_initial_count(2, Some(&first), 4)
            .unwrap();
        let set_frame = frame(
            &mut host,
            704,
            &[ctx, 3, rts, dsv, 3, 5, uavs, counts],
            None,
        );
        let result = ready(process.invoke_frame(&mut host, &mut backend, set, set_frame)).unwrap();
        assert_eq!(result.value, ReturnValue::Void);
        assert_eq!(
            result.x86_stack_argument_bytes,
            if width == PointerWidth::Bits32 { 32 } else { 0 }
        );
        assert!(context.compute_unordered_access_view(2).is_none());
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, uav0, 2, &[])),
            Ok(0)
        );
        let get_frame = frame(
            &mut host,
            704,
            &[ctx, 3, read_rt, read_ds, 0, 8, read_uav],
            None,
        );
        let result = ready(process.invoke_frame(&mut host, &mut backend, get, get_frame)).unwrap();
        assert_eq!(result.value, ReturnValue::Void);
        assert_eq!(
            result.x86_stack_argument_bytes,
            if width == PointerWidth::Bits32 { 28 } else { 0 }
        );
        assert_eq!(memory::pointer(&host, read_rt).unwrap(), rt0);
        assert_eq!(memory::pointer(&host, read_rt + size).unwrap(), 0);
        assert_eq!(memory::pointer(&host, read_rt + 2 * size).unwrap(), rt1);
        assert_eq!(memory::pointer(&host, read_ds).unwrap(), dsv);
        assert_eq!(memory::pointer(&host, read_uav + 3 * size).unwrap(), uav0);
        assert_eq!(memory::pointer(&host, read_uav + 7 * size).unwrap(), uav1);
        assert_eq!(read_counter(&context, &mut backend, &staging, &first), 7);
        assert_eq!(read_counter(&context, &mut backend, &staging, &second), 9);

        let duplicate = pointer_array(&mut host, 448, &[uav0, uav0]);
        let counts = host.store(544, &[100u32, 200].map(u32::to_le_bytes).concat());
        ready(process.invoke(
            &mut host,
            &mut backend,
            ctx,
            set,
            &[keep, invalid, invalid, 3, 2, duplicate, counts],
        ))
        .unwrap();
        assert_eq!(read_counter(&context, &mut backend, &staging, &first), 7);
        assert!(
            context
                .output_buffer_unordered_access_view(7)
                .unwrap()
                .same_object(&second)
        );
        let conflicting = pointer_array(&mut host, 448, &[texture_uav]);
        ready(process.invoke(
            &mut host,
            &mut backend,
            ctx,
            set,
            &[3, rts, dsv, 3, 1, conflicting, invalid],
        ))
        .unwrap();
        assert!(context.render_target().is_some());
        assert!(
            context
                .output_buffer_unordered_access_view(3)
                .unwrap()
                .same_object(&first)
        );

        let rts = pointer_array(&mut host, 384, &[rt0, 0, rt1, 0]);
        ready(process.invoke(
            &mut host,
            &mut backend,
            ctx,
            set,
            &[4, rts, dsv, keep, keep, invalid, invalid],
        ))
        .unwrap();
        assert!(context.output_buffer_unordered_access_view(3).is_none());
        assert!(
            context
                .output_buffer_unordered_access_view(7)
                .unwrap()
                .same_object(&second)
        );
        ready(process.invoke(
            &mut host,
            &mut backend,
            ctx,
            set,
            &[keep, invalid, invalid, 1, 1, conflicting, invalid],
        ))
        .unwrap();
        ready(process.invoke(
            &mut host,
            &mut backend,
            ctx,
            get,
            &[3, read_rt, read_ds, 1, 1, read_uav],
        ))
        .unwrap();
        assert_eq!(memory::pointer(&host, read_rt).unwrap(), 0);
        assert_eq!(memory::pointer(&host, read_rt + 2 * size).unwrap(), 0);
        assert_eq!(memory::pointer(&host, read_ds).unwrap(), dsv);
        assert_eq!(memory::pointer(&host, read_uav).unwrap(), texture_uav);
        assert!(context.output_buffer_unordered_access_view(7).is_none());

        let original = memory::pointer(&host, read_rt).unwrap();
        assert_eq!(
            ready(process.invoke(
                &mut host,
                &mut backend,
                ctx,
                get,
                &[1, read_rt, 0, 1, 1, invalid]
            )),
            Err(POINTER)
        );
        assert_eq!(memory::pointer(&host, read_rt).unwrap(), original);
        ready(process.invoke(
            &mut host,
            &mut backend,
            ctx,
            set,
            &[keep, invalid, invalid, keep, keep, invalid, invalid],
        ))
        .unwrap();
        assert!(context.output_texture_unordered_access_view(1).is_some());
    }
}

#[test]
fn om_deferred_counter_reset_is_replayed_in_order_and_keeps_contexts_isolated() {
    let mut backend = OmBackend;
    let device = Device::new(factory().enum_adapter(0).unwrap(), &backend);
    let context = device.immediate_context();
    let view = counter(&device);
    let dest = staging(&device);
    let buffer = view.resource();
    let input = device
        .create_buffer_shader_resource_view(&buffer, 0..4)
        .unwrap();
    context
        .set_compute_shader_resource(4, Some(&input))
        .unwrap();
    let vertex = device
        .create_storage_buffer(
            BufferDesc {
                byte_width: 16,
                bind: BufferBind::UNORDERED_ACCESS | BufferBind::VERTEX | BufferBind::STREAM_OUTPUT,
                usage: BufferUsage::Default,
            },
            BufferLayout::Raw,
            None,
        )
        .unwrap();
    let write_vertex = device
        .create_buffer_unordered_access_view(&vertex, 0..4)
        .unwrap();
    let vertex_slot = [OutputUavSlot {
        view: Some(OutputUav::Buffer(&write_vertex)),
        initial_count: u32::MAX,
    }];
    context.set_vertex_buffer(0, Some(&vertex), 4, 0).unwrap();
    context
        .set_output_merger(None, Some((1, &vertex_slot)))
        .unwrap();
    assert!(context.vertex_buffer(0).is_none());
    let stream = [Some(crate::direct3d11::StreamOutputTarget {
        buffer: &vertex,
        offset: 0,
    })];
    context.set_stream_output_targets(&stream).unwrap();
    assert!(context.output_buffer_unordered_access_view(1).is_none());
    context
        .set_output_merger(None, Some((1, &vertex_slot)))
        .unwrap();
    assert!(context.stream_output_targets()[0].is_none());
    let output = |initial_count| {
        [OutputUavSlot {
            view: Some(OutputUav::Buffer(&view)),
            initial_count,
        }]
    };
    context
        .set_output_merger(None, Some((2, &output(7))))
        .unwrap();
    assert!(context.vertex_buffer(0).is_none());
    assert!(context.compute_shader_resource(4).is_none());
    context
        .set_compute_shader_resource(4, Some(&input))
        .unwrap();
    assert!(context.compute_shader_resource(4).is_none());
    let mut deferred = device.create_deferred_context().unwrap();
    deferred
        .set_output_merger(None, Some((0, &output(11))))
        .unwrap();
    deferred.copy_structure_count(&dest, 0, &view).unwrap();
    deferred
        .set_output_merger(None, Some((0, &output(17))))
        .unwrap();
    let commands = deferred.finish_command_list().unwrap();
    assert_eq!(read_counter(&context, &mut backend, &dest, &view), 7);
    context
        .execute_command_list_with_state(&mut backend, &commands, true)
        .unwrap();
    assert_eq!(
        u32::from_le_bytes(
            dest.1.memory.cpu_contents().unwrap()[..4]
                .try_into()
                .unwrap()
        ),
        11
    );
    assert_eq!(read_counter(&context, &mut backend, &dest, &view), 17);
    assert!(context.output_buffer_unordered_access_view(2).is_some());
    assert!(context.output_buffer_unordered_access_view(0).is_none());

    context
        .set_compute_unordered_access_view(4, Some(&view))
        .unwrap();
    assert!(context.output_buffer_unordered_access_view(2).is_none());
    assert!(context.compute_unordered_access_view(4).is_some());
}
