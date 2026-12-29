use super::super::{CommandAllocator, Devices, HeapType, Transition};
use super::*;
use crate::{
    dxgi,
    graphics::{
        Draw, PixelFormat, RenderError,
        modern::{self, VertexAttribute, VertexFormat},
        programmable::{Assembly, IndexWidth},
    },
    test_dxbc as dxbc,
};

#[derive(Default)]
struct Gpu {
    feedback: Vec<([u32; 2], u32, bool)>,
    feedback_limit: Option<u32>,
    copies: Vec<(u64, u32, u64, u32, u32)>,
    deliveries: std::collections::VecDeque<Box<dyn FnOnce()>>,
    clears: Vec<[f32; 4]>,
    resolves: usize,
    fail_after: Option<usize>,
    fail_dispatch: Option<usize>,
    dispatches: Vec<(u64, u32, u32)>,
    shader_inputs: Vec<[usize; 3]>,
    draws: Vec<(bool, i32, u32, u32)>,
    draw_inputs: Vec<[usize; 3]>,
    counted: Vec<(bool, u32, u32, u32, u32)>,
}

impl Renderer for Gpu {
    fn supports_feedback_transcode(&self, plane: modern::FeedbackPlane) -> bool {
        plane.byte_ranges().is_some_and(|ranges| {
            ranges
                .iter()
                .all(|r| r.end - r.start <= self.feedback_limit.unwrap_or(u32::MAX))
        })
    }
    fn transcode_feedback(
        &mut self,
        r: modern::FeedbackTranscode<'_>,
        _: Option<&modern::Predicate>,
    ) -> std::result::Result<(), RenderError> {
        self.feedback
            .push((r.plane.extent, r.plane.map_word, r.encode));
        Ok(())
    }

    fn modern_texture_support(&self, format: PixelFormat) -> modern::TextureSupport {
        modern::TextureSupport {
            texture_2d: matches!(format, PixelFormat::Abgr8888 | PixelFormat::Z24S8),
            depth_stencil: format == PixelFormat::Z24S8,
            render_target: format == PixelFormat::Abgr8888,
            sample_count_four: format == PixelFormat::Abgr8888,
            multisample_resolve: format == PixelFormat::Abgr8888,
            mip: matches!(format, PixelFormat::Abgr8888 | PixelFormat::Z24S8),
            ..Default::default()
        }
    }

    fn draw_modern(&mut self, draw: &modern::Draw<'_>) -> std::result::Result<(), RenderError> {
        self.draw_inputs.push([
            draw.constants[0].iter().flatten().count(),
            draw.textures[1].iter().flatten().count(),
            draw.samplers[1].iter().flatten().count(),
        ]);
        self.draws.push((
            draw.indices.is_some(),
            draw.base_vertex,
            draw.range.start,
            draw.instances.start,
        ));
        Ok(())
    }

    fn draw_modern_indirect(
        &mut self,
        draw: &modern::Draw<'_>,
        _: &BufferMemory,
        offset: u32,
        _: &[BufferMemory],
    ) -> std::result::Result<(), RenderError> {
        self.draws.push((draw.indices.is_some(), 0, offset, 0));
        Ok(())
    }

    fn addressed_indirect_limit(&self) -> u64 {
        1 << 24
    }

    fn draw_modern_addressed(
        &mut self,
        draw: &modern::Draw<'_>,
        span: crate::graphics::CountedIndirect<'_>,
        scopes: &[BufferMemory],
    ) -> std::result::Result<(), RenderError> {
        let bytes = span.source.cpu_contents().unwrap();
        assert_eq!(&bytes[..4], &1u32.to_le_bytes());
        assert_eq!(&bytes[33 * 4..34 * 4], &4u32.to_le_bytes());
        self.draw_modern_counted(draw, span, scopes)
    }

    fn draw_modern_counted(
        &mut self,
        draw: &modern::Draw<'_>,
        span: crate::graphics::CountedIndirect<'_>,
        _: &[BufferMemory],
    ) -> std::result::Result<(), RenderError> {
        self.counted.push((
            draw.indices.is_some(),
            span.records,
            span.width,
            span.stride,
            span.offset,
        ));
        Ok(())
    }

    fn dispatch_modern(
        &mut self,
        dispatch: &crate::graphics::modern::Dispatch<'_>,
    ) -> std::result::Result<(), RenderError> {
        if self.fail_dispatch == Some(self.dispatches.len()) {
            return Err(RenderError::OutOfMemory);
        }
        self.shader_inputs.push([
            dispatch.shader_resources.iter().flatten().count(),
            dispatch.textures.iter().flatten().count(),
            dispatch.samplers.iter().flatten().count(),
        ]);
        let output = dispatch.unordered_access[0].as_ref().unwrap();
        self.dispatches
            .push((output.buffer.id(), output.offset, output.size));
        Ok(())
    }

    fn copy_modern_buffer(
        &mut self,
        src: &BufferMemory,
        from: u32,
        dst: &BufferMemory,
        to: u32,
        n: u32,
    ) -> std::result::Result<(), RenderError> {
        self.copies.push((src.id(), from, dst.id(), to, n));
        if let Some(bytes) = src.cpu_contents() {
            dst.write_upload(to as usize, &bytes[from as usize..(from + n) as usize])?;
        }
        Ok(())
    }
    fn publish_buffer_range(
        &mut self,
        memory: &BufferMemory,
        range: std::ops::Range<u32>,
        after: Option<BlitCompletion>,
        publish: impl FnOnce(std::result::Result<&[u8], RenderError>) + 'static,
    ) -> std::result::Result<BlitCompletion, RenderError> {
        let bytes = memory.cpu_contents().unwrap();
        let done = BlitCompletion::default();
        let signal = done.clone();
        self.deliveries.push_back(Box::new(move || {
            assert!(after.is_none_or(|m| m.is_complete()));
            publish(Ok(&bytes[range.start as usize..range.end as usize]));
            signal.complete();
        }));
        Ok(done)
    }

    fn resolve_color(
        &mut self,
        source: &crate::graphics::Image,
        dst: &crate::graphics::Image,
    ) -> std::result::Result<(), RenderError> {
        assert_eq!((source.sample_count(), dst.sample_count()), (4, 1));
        self.resolves += 1;
        Ok(())
    }

    fn clear(&mut self, clear: Clear<'_>) -> std::result::Result<(), RenderError> {
        if self.fail_after == Some(self.clears.len()) {
            return Err(RenderError::OutOfMemory);
        }
        self.clears.push(clear.color.unwrap());
        Ok(())
    }
    fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }
}

fn setup() -> (Gpu, Device, CommandAllocator) {
    let gpu = Gpu::default();
    let adapter = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(1)])
        .unwrap()
        .enum_adapter(0)
        .unwrap();
    let device = Devices::default().create(1, adapter, &gpu).unwrap();
    let allocator = device.create_command_allocator(QueueType::Direct).unwrap();
    (gpu, device, allocator)
}

#[test]
fn allocator_exclusivity_and_in_flight_generation_survive_reset() {
    let (mut gpu, device, allocator) = setup();
    let mut list = device.create_command_list(1, &allocator).unwrap();
    assert_eq!(allocator.reset(), Err(Error::FAIL));
    assert!(device.create_command_list(0, &allocator).is_err());
    assert!(Group::accept(&device, QueueType::Direct, 1, &[&list]).is_err());
    let src = device
        .create_buffer(HeapType::Upload, 32, S::GENERIC_READ)
        .unwrap();
    let dst = device
        .create_buffer(HeapType::Readback, 8, S::COPY_DEST)
        .unwrap();
    list.copy_buffer_region(&dst, 2, &src, 11, 5);
    list.close().unwrap();
    let old = Group::accept(&device, QueueType::Direct, 1, &[&list]).unwrap();
    assert!(Group::accept(&device, QueueType::Copy, 1, &[&list]).is_err());
    allocator.reset().unwrap();
    assert!(Group::accept(&device, QueueType::Direct, 1, &[&list]).is_err());
    list.reset(&allocator).unwrap();
    drop(list);
    drop(allocator);
    let expected = (src.memory().id(), 11, dst.memory().id(), 2, 5);
    drop((src, dst));
    old.execute(&mut gpu).unwrap();
    assert_eq!(gpu.copies, [expected]);
}

#[test]
fn deferred_error_and_abandoned_recording_release_the_allocator() {
    let (_, device, allocator) = setup();
    let mut list = device.create_command_list(0, &allocator).unwrap();
    let src = device
        .create_buffer(HeapType::Upload, 32, S::GENERIC_READ)
        .unwrap();
    let dst = device
        .create_buffer(HeapType::Default, 8, S::COMMON)
        .unwrap();
    list.copy_buffer_region(&dst, 6, &src, 0, 4);
    assert_eq!(list.close(), Err(Error::INVALID_ARGUMENT));
    assert_eq!(list.reset(&allocator), Err(Error::INVALID_ARGUMENT));
    allocator.reset().unwrap();
    drop(device.create_command_list(1, &allocator).unwrap());
    allocator.reset().unwrap();
    assert!(device.create_command_list(2, &allocator).is_err());
}

#[test]
fn one_group_validates_all_lists_before_any_backend_effect_or_state_publication() {
    let (mut gpu, device, allocator) = setup();
    let target = device
        .create_render_target(4, 4, PixelFormat::Abgr8888, S::PRESENT)
        .unwrap();
    let buffer = device
        .create_buffer(HeapType::Default, 8, S::COMMON)
        .unwrap();
    let upload = device
        .create_buffer(HeapType::Upload, 8, S::GENERIC_READ)
        .unwrap();
    let readback = device
        .create_buffer(HeapType::Readback, 8, S::COPY_DEST)
        .unwrap();
    let mut first = device.create_command_list(0, &allocator).unwrap();
    first.transition_texture(&target, S::PRESENT, S::RENDER_TARGET, Transition::Full);
    first.clear_render_target(&target, [1., 0., 0., 1.]);
    first.copy_buffer_region(&buffer, 0, &upload, 0, 8);
    first.close().unwrap();
    let mut second = device.create_command_list(0, &allocator).unwrap();
    second.copy_buffer_region(&readback, 0, &buffer, 0, 8);
    second.close().unwrap();
    let accept =
        |lists: &[&CommandList]| Group::accept(&device, QueueType::Direct, 1, lists).unwrap();
    assert_eq!(
        accept(&[&first, &second]).execute(&mut gpu),
        Err(Error::INVALID_ARGUMENT)
    );
    assert!(gpu.copies.is_empty() && gpu.clears.is_empty());
    assert_eq!(target.state(), S::PRESENT);
    accept(&[&first]).execute(&mut gpu).unwrap();
    assert_eq!(target.state(), S::RENDER_TARGET);
    assert_eq!(buffer.state(), S::COMMON);
    accept(&[&second]).execute(&mut gpu).unwrap();
    assert_eq!(gpu.clears, [[1., 0., 0., 1.]]);
    assert_eq!(gpu.copies.len(), 2);
}

#[test]
fn volatile_descriptors_are_captured_on_acceptance_and_isolated_across_replay() {
    let (mut gpu, device, allocator) = setup();
    let pipeline = device
        .create_compute_pipeline(&dxbc::compute_fill_shader())
        .unwrap();
    let table = pipeline.create_table().unwrap();
    let first = device
        .create_buffer(HeapType::Default, 32, S::COMMON)
        .unwrap();
    let second = device
        .create_buffer(HeapType::Default, 32, S::COMMON)
        .unwrap();
    let write = |buffer, range| table.write_uav(0, Some((buffer, range)));
    write(&first, 0..16).unwrap();
    let mut list = device.create_command_list(0, &allocator).unwrap();
    list.set_compute_table(&table);
    list.dispatch([1, 1, 1]);
    list.uav_barrier(None);
    list.close().unwrap();
    write(&second, 4..20).unwrap();
    assert_eq!(write(&first, 1..17), Err(Error::INVALID_ARGUMENT));
    let accept = || Group::accept(&device, QueueType::Direct, 1, &[&list]).unwrap();
    let first_group = accept();
    write(&first, 0..16).unwrap();
    let second_group = accept();
    table.write_uav(0, None).unwrap();
    first_group.execute(&mut gpu).unwrap();
    second_group.execute(&mut gpu).unwrap();
    assert_eq!(
        gpu.dispatches,
        [(second.memory().id(), 4, 16), (first.memory().id(), 0, 16)]
    );
}

#[test]
fn indirect_extents_fail_before_the_group_or_backend_observe_any_records() {
    use super::super::IndirectOperation::Dispatch;
    let (_, device, allocator) = setup();
    assert!(device.create_command_signature(Dispatch, 8, 1).is_err());
    assert!(device.create_command_signature(Dispatch, 14, 1).is_err());
    let signature = device.create_command_signature(Dispatch, 16, 1).unwrap();
    let args = device
        .create_buffer(HeapType::Default, 36, S::COMMON)
        .unwrap();
    for (max, offset, count, valid) in [
        (2, 4, Some(32), true),
        (2, 8, None, false),
        (1, 2, None, false),
        (1, 0, Some(36), false),
        (1, 0, Some(1), false),
        (u32::MAX, 0, None, false),
    ] {
        let mut list = device.create_command_list(0, &allocator).unwrap();
        list.execute_indirect(&signature, max, &args, offset, count.map(|n| (&args, n)));
        assert_eq!(list.close().is_ok(), valid);
    }
}

#[test]
fn mesh_scheduling_follows_live_strides_and_forgets_unproved_writes() {
    let (_, device, allocator) = setup();
    let signature = device
        .create_command_signature(IndirectOperation::DispatchMesh, 16, 1)
        .unwrap();
    let upload = device
        .create_buffer(HeapType::Upload, 36, S::GENERIC_READ)
        .unwrap();
    let gpu = device
        .create_buffer(HeapType::Default, 36, S::COMMON)
        .unwrap();
    let counter = device
        .create_buffer(HeapType::Default, 8, S::COMMON)
        .unwrap();
    assert!(!gpu.memory().tracks_indirect_words());
    assert!(!counter.memory().tracks_indirect_words());
    let mut list = device.create_command_list(0, &allocator).unwrap();
    for (args, count) in [(&upload, &upload), (&gpu, &upload), (&upload, &counter)] {
        list.execute_indirect(&signature, 2, args, 4, Some((count, 0)));
    }
    list.close().unwrap();
    let stream = list
        .stream(device.dxgi_device(), QueueType::Direct)
        .unwrap();
    let [
        Command::Indirect(cpu),
        Command::Indirect(args),
        Command::Indirect(count),
    ] = &stream.commands[..]
    else {
        panic!()
    };
    for cmd in [cpu, args, count] {
        assert_eq!(cmd.mesh_record_count(), Some(0));
    }
    upload
        .write(
            0,
            [1u32, 2, 3, 4, 99, 5, 6, 7, 99]
                .map(u32::to_le_bytes)
                .as_flattened(),
        )
        .unwrap();
    assert_eq!(cpu.mesh_record_count(), Some(1));
    // Untouched dense storage is all zero, regardless of the count word.
    assert_eq!(args.mesh_record_count(), Some(0));
    assert_eq!(count.mesh_record_count(), Some(0));
    assert!(args.uploaded_mesh().is_none());
    assert!(gpu.memory().tracks_indirect_words());
    assert!(counter.memory().tracks_indirect_words());
    assert!(!upload.memory().tracks_indirect_words());
    gpu.memory().mark_gpu_word_copy(upload.memory(), 0, 0, 36);
    counter
        .memory()
        .mark_gpu_word_copy(upload.memory(), 0, 0, 4);
    assert_eq!(args.mesh_record_count(), Some(1));
    assert_eq!(count.mesh_record_count(), Some(1));
    assert!(count.uploaded_mesh().unwrap().eq([[2, 3, 4]]));
    counter.memory().mark_gpu_word_writes([(0, u32::MAX)]);
    assert_eq!(count.mesh_record_count(), Some(2));
    assert_eq!(args.known_mesh_grid(0), Some([2, 3, 4]));
    assert_eq!(args.known_mesh_grid(1), Some([5, 6, 7]));
    assert_eq!(args.known_mesh_grid(2), None);
    gpu.memory().mark_gpu_word_writes([(24, 10)]);
    assert_eq!(args.known_mesh_grid(1), Some([5, 10, 7]));
    gpu.memory().mark_gpu_write();
    counter.memory().mark_gpu_write();
    assert_eq!(args.known_mesh_grid(1), None);
    gpu.memory().mark_gpu_word_copy(upload.memory(), 4, 20, 8);
    assert_eq!(args.known_mesh_grid(1), None);
    assert_eq!(count.mesh_uploads(), (true, false));
    assert!(count.uploaded_mesh().unwrap().eq([[2, 3, 4], [5, 6, 7]]));
    assert!(cpu.uploaded_mesh().unwrap().eq([[2, 3, 4]]));
    upload.write(0, &u32::MAX.to_le_bytes()).unwrap();
    assert!(cpu.uploaded_mesh().unwrap().eq([[2, 3, 4], [5, 6, 7]]));
    upload.write(0, &0u32.to_le_bytes()).unwrap();
    assert_eq!(cpu.uploaded_mesh().unwrap().next(), None);
    assert_eq!(args.mesh_record_count(), Some(0));
    assert_eq!(count.mesh_record_count(), None);
}

#[test]
fn resident_dispatch_stream_preserves_shader_inputs_and_workgroup_barriers() {
    use crate::shaders::dxbc::ComputeShader;
    for bytes in [
        dxbc::compute_fill_shader(),
        dxbc::compute_workgroup_exchange_shader(),
        dxbc::compute_structured_atomic_shader(),
    ] {
        let shader =
            ComputeShader::dispatch_stream(&bytes, 16, crate::shaders::dxbc::BindingModel::Linked)
                .unwrap();
        let module = naga::front::wgsl::parse_str(shader.source()).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap();
    }
}

#[test]
fn opaque_dispatch_count_uses_one_physical_packet_even_with_65537_records() {
    for records in [65_535, 65_536, 65_537] {
        let (mut gpu, device, allocator) = setup();
        let args = device
            .create_buffer(HeapType::Default, records * 16 + 4, S::COMMON)
            .unwrap();
        args.memory().mark_gpu_write();
        let result = device
            .create_buffer(HeapType::Default, 16, S::UNORDERED_ACCESS)
            .unwrap();
        let table = device
            .create_compute_pipeline(&dxbc::compute_fill_shader())
            .unwrap()
            .create_table()
            .unwrap();
        table.write_uav(0, Some((&result, 0..16))).unwrap();
        let signature = device
            .create_command_signature(IndirectOperation::Dispatch, 16, 1)
            .unwrap();
        let mut list = device.create_command_list(1, &allocator).unwrap();
        let color = device
            .create_texture_2d([4, 4], PixelFormat::Abgr8888, 4, 1, S::RENDER_TARGET)
            .unwrap();
        let resolved = device
            .create_render_target(4, 4, PixelFormat::Abgr8888, S::RESOLVE_DEST)
            .unwrap();
        let copy = device
            .create_buffer(HeapType::Default, 16, S::COPY_DEST)
            .unwrap();
        list.clear_render_target(&color, [0.25; 4]);
        list.set_compute_table(&table);
        list.execute_indirect(&signature, records, &args, 4, Some((&args, 0)));
        list.transition_buffer(
            &result,
            S::UNORDERED_ACCESS,
            S::COPY_SOURCE,
            Transition::Full,
        );
        list.copy_buffer_region(&copy, 0, &result, 0, 16);
        list.transition_texture(
            &color,
            S::RENDER_TARGET,
            S::RESOLVE_SOURCE,
            Transition::Full,
        );
        list.resolve_subresource(&resolved, &color);
        list.close().unwrap();
        Group::accept(&device, QueueType::Direct, 1, &[&list])
            .unwrap()
            .execute(&mut gpu)
            .unwrap();
        assert_eq!(gpu.dispatches, [(result.memory().id(), 0, 16)]);
        assert!(args.memory().cpu_contents().is_none());
        assert_eq!(gpu.clears, [[0.25; 4]]);
        assert_eq!(gpu.resolves, 1);
        assert_eq!(
            gpu.copies,
            [(result.memory().id(), 0, copy.memory().id(), 0, 16)]
        );
    }
}

#[test]
fn an_encoder_failure_after_a_visible_prefix_retires_the_device() {
    let (mut gpu, device, allocator) = setup();
    let target = device
        .create_render_target(1, 1, PixelFormat::Abgr8888, S::PRESENT)
        .unwrap();
    let mut list = device.create_command_list(0, &allocator).unwrap();
    list.transition_texture(&target, S::PRESENT, S::RENDER_TARGET, Transition::Full);
    list.clear_render_target(&target, [1.; 4]);
    list.clear_render_target(&target, [0.; 4]);
    list.close().unwrap();
    let queue = device
        .create_command_queue(QueueType::Direct, 0, 0)
        .unwrap();
    queue.execute_command_lists(&[&list]).unwrap();
    gpu.fail_after = Some(1);
    assert_eq!(device.submit(&mut gpu), Err(Error::DEVICE_REMOVED));
    assert_eq!(device.check_live(), Err(Error::DEVICE_REMOVED));
    assert_eq!(
        device.removal_reason(),
        Err(dxgi::Error::DRIVER_INTERNAL_ERROR.into())
    );
    assert_eq!(gpu.clears, [[1.; 4]]);
    assert_eq!(target.state(), S::PRESENT);
}

fn graphics_pipeline(device: &Device) -> super::super::GraphicsPipeline {
    device
        .create_graphics_pipeline(
            &dxbc::position_only_vertex_shader(),
            &dxbc::color_target_pixel_shader([0., 1., 0., 1.]),
            Assembly::Triangles,
            &[VertexAttribute {
                location: 0,
                format: VertexFormat::Float4,
                offset: 0,
            }],
        )
        .unwrap()
}

#[test]
fn indexed_draws_keep_signed_vertex_offsets_and_indirect_byte_strides() {
    let (mut gpu, device, allocator) = setup();
    let target = device
        .create_render_target(8, 8, PixelFormat::Abgr8888, S::RENDER_TARGET)
        .unwrap();
    let vertices = device
        .create_buffer(HeapType::Upload, 64, S::GENERIC_READ)
        .unwrap();
    let indices = device
        .create_buffer(HeapType::Upload, 16, S::GENERIC_READ)
        .unwrap();
    let arguments = device
        .create_buffer(HeapType::Default, 52, S::COMMON)
        .unwrap();
    let signature = device
        .create_command_signature(IndirectOperation::DrawIndexed, 24, 0)
        .unwrap();
    let mut list = device.create_command_list(0, &allocator).unwrap();
    list.set_graphics_pipeline(&graphics_pipeline(&device));
    list.set_vertex_buffer(&vertices, 0, 16);
    list.set_index_buffer(&indices, 0, IndexWidth::U16);
    list.set_render_target(&target);
    list.draw_indexed_instanced(1..4, 7..9, -3);
    list.execute_indirect(&signature, 2, &arguments, 4, None);
    list.close().unwrap();
    Group::accept(&device, QueueType::Direct, 1, &[&list])
        .unwrap()
        .execute(&mut gpu)
        .unwrap();
    assert_eq!(
        gpu.draws,
        [(true, -3, 1, 7), (true, 0, 4, 0), (true, 0, 28, 0)]
    );
}

#[test]
fn gpu_counted_draws_retain_indexed_and_nonindexed_streams_without_packet_expansion() {
    let (mut gpu, device, allocator) = setup();
    const RECORDS: u32 = 65537;
    let target = device
        .create_render_target(4, 4, PixelFormat::Abgr8888, S::RENDER_TARGET)
        .unwrap();
    let vertices = device
        .create_buffer(HeapType::Upload, 64, S::GENERIC_READ)
        .unwrap();
    let indices = device
        .create_buffer(HeapType::Upload, 16, S::GENERIC_READ)
        .unwrap();
    let args = device
        .create_buffer(HeapType::Default, 4 + 24 * RECORDS, S::COMMON)
        .unwrap();
    args.memory().mark_gpu_write();
    let mut list = device.create_command_list(0, &allocator).unwrap();
    list.set_graphics_pipeline(&graphics_pipeline(&device));
    list.set_vertex_buffer(&vertices, 0, 16);
    list.set_index_buffer(&indices, 0, IndexWidth::U16);
    list.set_render_target(&target);
    for operation in [IndirectOperation::Draw, IndirectOperation::DrawIndexed] {
        let signature = device.create_command_signature(operation, 24, 0).unwrap();
        list.execute_indirect(&signature, RECORDS, &args, 4, Some((&args, 0)));
    }
    list.close().unwrap();
    Group::accept(&device, QueueType::Direct, 1, &[&list])
        .unwrap()
        .execute(&mut gpu)
        .unwrap();
    assert_eq!(
        gpu.counted,
        [(false, RECORDS, 16, 24, 4), (true, RECORDS, 20, 24, 4)]
    );
    assert!(gpu.draws.is_empty() && args.memory().cpu_contents().is_none());
}

#[test]
fn bundle_state_flows_in_both_directions_and_retains_accepted_generations() {
    let (mut gpu, device, direct) = setup();
    let allocator = device.create_command_allocator(QueueType::Bundle).unwrap();
    let mut bundle = device.create_command_list(0, &allocator).unwrap();
    bundle.set_graphics_pipeline(&graphics_pipeline(&device));
    bundle.draw_instanced(0..3, 0..1);
    bundle.close().unwrap();
    let mut list = device.create_command_list(0, &direct).unwrap();
    let target = device
        .create_render_target(2, 2, PixelFormat::Abgr8888, S::RENDER_TARGET)
        .unwrap();
    let vertices = device
        .create_buffer(HeapType::Upload, 48, S::GENERIC_READ)
        .unwrap();
    list.set_render_target(&target);
    list.set_vertex_buffer(&vertices, 0, 16);
    list.execute_bundle(&bundle);
    list.draw_instanced(0..3, 4..5);
    list.close().unwrap();
    let group = Group::accept(&device, QueueType::Direct, 1, &[&list]).unwrap();
    allocator.reset().unwrap();
    assert!(Group::accept(&device, QueueType::Direct, 1, &[&list]).is_err());
    group.execute(&mut gpu).unwrap();
    assert_eq!(gpu.draws, [(false, 0, 0, 0), (false, 0, 0, 4)]);
}

#[test]
fn clear_state_drops_draw_bindings_and_fails_bundle_close() {
    let (mut gpu, device, direct) = setup();
    let allocator = device.create_command_allocator(QueueType::Bundle).unwrap();
    let mut bundle = device.create_command_list(0, &allocator).unwrap();
    bundle.clear_state();
    assert_eq!(bundle.close(), Err(Error::FAIL));

    let target = device
        .create_render_target(2, 2, PixelFormat::Abgr8888, S::RENDER_TARGET)
        .unwrap();
    let vertices = device
        .create_buffer(HeapType::Upload, 48, S::GENERIC_READ)
        .unwrap();
    let mut list = device.create_command_list(0, &direct).unwrap();
    list.set_graphics_pipeline(&graphics_pipeline(&device));
    list.set_render_target(&target);
    list.set_vertex_buffer(&vertices, 0, 16);
    list.draw_instanced(0..3, 0..1);
    list.clear_state();
    list.set_graphics_pipeline(&graphics_pipeline(&device));
    list.draw_instanced(0..3, 0..1);
    list.close().unwrap();
    let group = Group::accept(&device, QueueType::Direct, 1, &[&list]).unwrap();
    assert_eq!(group.execute(&mut gpu), Err(Error::INVALID_ARGUMENT));
    assert!(gpu.draws.is_empty());
}

#[test]
fn split_barrier_cannot_be_ended_by_another_direct_queue() {
    let (mut gpu, device, allocator) = setup();
    let first = device
        .create_command_queue(QueueType::Direct, 0, 0)
        .unwrap();
    let peer = device
        .create_command_queue(QueueType::Direct, 0, 0)
        .unwrap();
    let target = device
        .create_render_target(4, 4, PixelFormat::Abgr8888, S::PRESENT)
        .unwrap();
    let record = |transition| {
        let mut list = device.create_command_list(0, &allocator).unwrap();
        list.transition_texture(&target, S::PRESENT, S::RENDER_TARGET, transition);
        list.close().unwrap();
        list
    };
    let begin = record(Transition::Begin);
    let end = record(Transition::End);
    first.execute_command_lists(&[&begin]).unwrap();
    peer.execute_command_lists(&[&end]).unwrap();
    assert_eq!(device.submit(&mut gpu), Err(Error::INVALID_ARGUMENT));
    assert_eq!(target.state(), S::PRESENT);
    first.execute_command_lists(&[&end]).unwrap();
    device.submit(&mut gpu).unwrap();
    assert_eq!(target.state(), S::RENDER_TARGET);
}

#[test]
fn indirect_storage_conflicts_fail_before_issuing_a_group_prefix() {
    let (mut gpu, device, allocator) = setup();
    let heap = device
        .create_buffer_heap(HeapType::Default, 131072)
        .unwrap();
    let first = device
        .create_placed_buffer(&heap, 0, 32, S::COMMON)
        .unwrap();
    let second = device
        .create_placed_buffer(&heap, 65536, 32, S::COMMON)
        .unwrap();
    let other = device
        .create_buffer(HeapType::Default, 32, S::COMMON)
        .unwrap();
    let table = device
        .create_compute_pipeline(&dxbc::extended_uav_shader(false, &[0, 1], 10))
        .unwrap()
        .create_table()
        .unwrap();
    table.write_uav(0, Some((&first, 0..16))).unwrap();
    table.write_uav(1, Some((&second, 0..16))).unwrap();
    let signature = device
        .create_command_signature(IndirectOperation::Dispatch, 16, 1)
        .unwrap();
    let mut list = device.create_command_list(1, &allocator).unwrap();
    list.set_compute_table(&table);
    list.dispatch([1; 3]);
    list.execute_indirect(&signature, 2, &second, 0, Some((&other, 0)));
    list.close().unwrap();
    let execute = |gpu: &mut Gpu| {
        Group::accept(&device, QueueType::Direct, 1, &[&list])
            .unwrap()
            .execute(gpu)
    };
    // Disjoint UAVs in one allocation are valid. The second resource
    // still needs a UAV-to-indirect transition before argument access.
    assert_eq!(execute(&mut gpu), Err(Error::INVALID_ARGUMENT));
    table.write_uav(1, None).unwrap();
    assert_eq!(execute(&mut gpu), Err(Error::UNSUPPORTED));
    assert!(gpu.dispatches.is_empty());
    device.check_live().unwrap();
}

#[test]
fn placed_texture_barriers_order_the_complete_group_before_issuing_clears() {
    let (mut gpu, device, allocator) = setup();
    let heap = super::super::TextureHeap::new(&device, 65536, 65536, 0x84).unwrap();
    let place = || {
        heap.place_2d(
            &device,
            0,
            [4, 4],
            PixelFormat::Abgr8888,
            1,
            S::RENDER_TARGET,
        )
        .unwrap()
    };
    let first = place();
    let second = place();
    let mut a = device.create_command_list(1, &allocator).unwrap();
    a.clear_render_target(&first, [0.; 4]);
    a.close().unwrap();
    let mut run = |barrier| {
        let mut b = device.create_command_list(1, &allocator).unwrap();
        if let Some((before, after)) = barrier {
            b.texture_aliasing_barrier(before, after);
        }
        b.clear_render_target(&second, [1.; 4]);
        b.close()?;
        Group::accept(&device, QueueType::Direct, 1, &[&a, &b])?.execute(&mut gpu)
    };
    assert_eq!(run(None), Err(Error::INVALID_ARGUMENT));
    assert_eq!(
        run(Some((Some(&first), Some(&first)))),
        Err(Error::INVALID_ARGUMENT)
    );
    for before in [Some(&first), None] {
        for after in [Some(&second), None] {
            run(Some((before, after))).unwrap();
        }
    }
    assert_eq!(gpu.clears, [[0.; 4], [1.; 4]].repeat(4));
}

#[test]
fn overlapping_placements_transfer_atomically_and_preserve_disjoint_uses() {
    let (mut gpu, device, allocator) = setup();
    let heap = device
        .create_buffer_heap(HeapType::Default, 131072)
        .unwrap();
    let place = |offset| {
        device
            .create_placed_buffer(&heap, offset, 16, S::COMMON)
            .unwrap()
    };
    let first = place(0);
    let alias = place(0);
    let neighbor = place(65536);
    let dst = device
        .create_buffer(HeapType::Readback, 16, S::COPY_DEST)
        .unwrap();
    let run = |gpu: &mut Gpu, transfer: bool, src: &super::super::Buffer| {
        let mut list = device.create_command_list(1, &allocator).unwrap();
        if transfer {
            list.aliasing_barrier(&first, &alias);
        }
        list.copy_buffer_region(&dst, 0, src, 0, 8);
        list.copy_buffer_region(&dst, 8, &neighbor, 0, 8);
        list.close().unwrap();
        Group::accept(&device, QueueType::Direct, 1, &[&list])
            .unwrap()
            .execute(gpu)
    };
    run(&mut gpu, false, &first).unwrap();
    // ExecuteCommandLists is itself an ordering boundary between aliases.
    run(&mut gpu, false, &alias).unwrap();
    assert_eq!(run(&mut gpu, true, &first), Err(Error::INVALID_ARGUMENT));
    assert_eq!(gpu.copies.len(), 4);
    run(&mut gpu, true, &alias).unwrap();
    run(&mut gpu, false, &first).unwrap();
    let mut list = device.create_command_list(1, &allocator).unwrap();
    list.copy_buffer_region(&dst, 0, &first, 0, 8);
    list.copy_buffer_region(&dst, 8, &alias, 0, 8);
    list.close().unwrap();
    assert_eq!(
        Group::accept(&device, QueueType::Direct, 1, &[&list])
            .unwrap()
            .execute(&mut gpu),
        Err(Error::INVALID_ARGUMENT)
    );
    assert_eq!(gpu.copies.len(), 8);
    assert_eq!(gpu.copies[0], gpu.copies[2]);
    assert_eq!(gpu.copies[1], gpu.copies[3]);
}

#[derive(Default)]
struct Pinned {
    bytes: std::cell::RefCell<[u8; 8]>,
    reads: std::cell::RefCell<Vec<(u32, usize)>>,
}
impl super::super::BufferLease for Pinned {
    fn read(&self, offset: u32, bytes: &mut [u8]) -> Result<()> {
        self.reads.borrow_mut().push((offset, bytes.len()));
        bytes.copy_from_slice(&self.bytes.borrow()[offset as usize..][..bytes.len()]);
        Ok(())
    }
    fn write(&self, offset: u32, bytes: &[u8]) -> Result<()> {
        self.bytes.borrow_mut()[offset as usize..][..bytes.len()].copy_from_slice(bytes);
        Ok(())
    }
}

fn ready<T>(future: impl Future<Output = T>) -> T {
    use std::task::{Context, Poll, Waker};
    match std::pin::pin!(future)
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
    {
        Poll::Ready(output) => output,
        Poll::Pending => panic!("unexpected pending map"),
    }
}

#[test]
fn persistent_maps_capture_at_execution_and_publish_each_range_before_its_signal() {
    let (mut gpu, device, allocator) = setup();
    let queue = device
        .create_command_queue(QueueType::Direct, 0, 0)
        .unwrap();
    let source = device
        .create_buffer(HeapType::Upload, 8, S::GENERIC_READ)
        .unwrap();
    let result = device
        .create_buffer(HeapType::Readback, 8, S::COPY_DEST)
        .unwrap();
    let input = Rc::new(Pinned::default());
    let output = Rc::new(Pinned::default());
    output.bytes.borrow_mut().fill(17);
    let upload = ready(source.map(&mut gpu, Some(0..0), input.clone())).unwrap();
    let readback = ready(result.map(&mut gpu, Some(3..6), output.clone())).unwrap();
    let unread = ready(result.map(&mut gpu, Some(0..0), Rc::new(Pinned::default()))).unwrap();
    let mut list = device.create_command_list(0, &allocator).unwrap();
    list.copy_buffer_region(&result, 2, &source, 1, 4);
    list.close().unwrap();
    let gate = device.create_fence(0, 0).unwrap();
    let fence = device.create_fence(0, 0).unwrap();
    queue.wait(&gate, 1).unwrap();
    queue.execute_command_lists(&[&list]).unwrap();
    queue.signal(&fence, 1).unwrap();
    device.submit(&mut gpu).unwrap();
    assert!(input.reads.borrow().is_empty());
    *input.bytes.borrow_mut() = [1, 2, 3, 4, 5, 6, 7, 8];
    gate.signal(1).unwrap();
    device.submit(&mut gpu).unwrap();
    input.bytes.borrow_mut().fill(9);
    queue.execute_command_lists(&[&list]).unwrap();
    queue.signal(&fence, 2).unwrap();
    device.submit(&mut gpu).unwrap();
    assert_eq!(fence.completed_value(), 0);
    assert_eq!(gpu.deliveries.len(), 2);
    assert_eq!(*input.reads.borrow(), [(1, 4), (1, 4)]);
    gpu.deliveries.pop_front().unwrap()();
    assert_eq!(fence.completed_value(), 1);
    assert_eq!(*output.bytes.borrow(), [17, 17, 17, 3, 4, 5, 17, 17]);
    assert_eq!(upload.unmap(Some(8..9)), Err(Error::INVALID_ARGUMENT));
    upload.unmap(Some(2..5)).unwrap();
    assert_eq!(input.reads.borrow()[2], (2, 3));
    readback.unmap(None).unwrap();
    gpu.deliveries.pop_front().unwrap()();
    assert_eq!(fence.completed_value(), 2);
    assert_eq!(*output.bytes.borrow(), [17, 17, 17, 3, 4, 5, 17, 17]);
    drop(unread);
}

fn point_sampler() -> modern::SamplerBinding {
    use crate::graphics::AddressMode;
    modern::SamplerDesc {
        min: modern::Filter::Point,
        mag: modern::Filter::Point,
        mip: modern::Filter::Point,
        u: AddressMode::Clamp,
        v: AddressMode::Clamp,
        w: AddressMode::Clamp,
        lod_min: 0.,
        lod_max: 1.,
    }
    .into()
}

#[test]
fn compute_tables_capture_typed_buffers_and_sampled_textures_at_acceptance() {
    use crate::graphics::TypedFormat;
    let (mut gpu, device, allocator) = setup();
    let input = device
        .create_buffer(HeapType::Upload, 16, S::GENERIC_READ)
        .unwrap();
    let output = device
        .create_buffer(HeapType::Default, 32, S::COMMON)
        .unwrap();
    let texture = device
        .create_render_target(2, 2, PixelFormat::Abgr8888, S::COMMON)
        .unwrap();
    let typed = device
        .create_compute_pipeline(&dxbc::compute_typed_buffer_shader())
        .unwrap()
        .create_table()
        .unwrap();
    typed
        .write_typed_srv(4, TypedFormat::R32Uint, Some((&input, 0..16)))
        .unwrap();
    assert_eq!(
        typed.write_typed_srv(4, TypedFormat::R32Float, Some((&input, 0..16))),
        Err(Error::INVALID_ARGUMENT)
    );
    assert_eq!(
        typed.write_typed_srv(4, TypedFormat::R32Uint, Some((&input, 0..7))),
        Err(Error::INVALID_ARGUMENT)
    );
    typed
        .write_typed_uav(0, TypedFormat::R32Uint, Some((&output, 0..16)))
        .unwrap();
    let sampled = device
        .create_compute_pipeline(&dxbc::compute_texture_shader(true))
        .unwrap()
        .create_table()
        .unwrap();
    sampled.write_texture_srv(4, Some(&texture)).unwrap();
    sampled.write_sampler(2, Some(point_sampler())).unwrap();
    sampled.write_uav(0, Some((&output, 16..32))).unwrap();
    let mut list = device.create_command_list(0, &allocator).unwrap();
    list.set_compute_table(&typed);
    list.dispatch([1; 3]);
    list.set_compute_table(&sampled);
    list.dispatch([1; 3]);
    list.close().unwrap();
    let group = Group::accept(&device, QueueType::Direct, 1, &[&list]).unwrap();
    sampled.write_sampler(2, None).unwrap();
    sampled.write_texture_srv(4, None).unwrap();
    typed
        .write_typed_srv(4, TypedFormat::R32Uint, None)
        .unwrap();
    group.execute(&mut gpu).unwrap();
    assert_eq!(gpu.shader_inputs, [[1, 0, 0], [0, 1, 1]]);
    assert_eq!(
        gpu.dispatches,
        [
            (output.memory().id(), 0, 16),
            (output.memory().id(), 16, 16)
        ]
    );
}

#[test]
fn bundles_capture_graphics_stage_views_at_submission_for_every_inherited_draw() {
    let (mut gpu, device, direct) = setup();
    let allocator = device.create_command_allocator(QueueType::Bundle).unwrap();
    let table = device
        .create_graphics_pipeline(
            &dxbc::constant_vertex_shader(),
            &dxbc::sample_level_pixel_shader(0.),
            Assembly::Triangles,
            &[0, 1].map(|location| VertexAttribute {
                location,
                format: VertexFormat::Float4,
                offset: location * 16,
            }),
        )
        .unwrap()
        .create_table()
        .unwrap();
    let vertices = device
        .create_buffer(HeapType::Upload, 512, S::GENERIC_READ)
        .unwrap();
    let target = device
        .create_render_target(2, 2, PixelFormat::Abgr8888, S::RENDER_TARGET)
        .unwrap();
    let source = device
        .create_render_target(2, 2, PixelFormat::Abgr8888, S::PIXEL_SHADER_RESOURCE)
        .unwrap();
    let mut bundle = device.create_command_list(0, &allocator).unwrap();
    bundle.set_graphics_table(&table);
    bundle.draw_instanced(0..3, 0..1);
    bundle.close().unwrap();
    let mut list = device.create_command_list(0, &direct).unwrap();
    list.set_render_target(&target);
    list.set_vertex_buffer(&vertices, 0, 32);
    list.execute_bundle(&bundle);
    list.draw_instanced(0..3, 4..5);
    list.close().unwrap();
    assert_eq!(
        table.vertex().write_texture_srv(4, Some(&source)),
        Err(Error::INVALID_ARGUMENT)
    );
    table
        .vertex()
        .write_cbv(1, Some((&vertices, 256..512)))
        .unwrap();
    table.pixel().write_texture_srv(4, Some(&source)).unwrap();
    table
        .pixel()
        .write_sampler(2, Some(point_sampler()))
        .unwrap();
    let accept = || Group::accept(&device, QueueType::Direct, 1, &[&list]).unwrap();
    let group = accept();
    table.pixel().write_texture_srv(4, Some(&target)).unwrap();
    group.execute(&mut gpu).unwrap();
    assert_eq!(accept().execute(&mut gpu), Err(Error::INVALID_ARGUMENT));
    assert_eq!(gpu.draw_inputs, [[1, 1, 1]; 2]);
}

#[test]
fn committed_buffers_need_explicit_unordered_access_permission() {
    let (_, device, allocator) = setup();
    assert!(
        device
            .create_buffer_with_flags(HeapType::Default, 16, S::UNORDERED_ACCESS, 0)
            .is_err()
    );
    let buffer = device
        .create_buffer_with_flags(HeapType::Default, 16, S::COMMON, 0)
        .unwrap();
    let table = device
        .create_compute_pipeline(&dxbc::compute_fill_shader())
        .unwrap()
        .create_table()
        .unwrap();
    assert_eq!(
        table.write_uav(0, Some((&buffer, 0..16))),
        Err(Error::INVALID_ARGUMENT)
    );
    let mut list = device.create_command_list(0, &allocator).unwrap();
    list.transition_buffer(&buffer, S::COMMON, S::UNORDERED_ACCESS, Transition::Full);
    assert_eq!(list.close(), Err(Error::INVALID_ARGUMENT));
}

#[test]
fn structured_counter_ranges_are_validated_before_dispatch() {
    let (mut gpu, device, allocator) = setup();
    let output = device
        .create_buffer(HeapType::Default, 4100, S::COMMON)
        .unwrap();
    let table = device
        .create_compute_pipeline(&dxbc::compute_counter_shader(true, false))
        .unwrap()
        .create_table()
        .unwrap();
    let bind = |at| table.write_uav_with_counter(0, (&output, 0..16), (&output, at));
    assert_eq!(
        table.write_uav(0, Some((&output, 0..16))),
        Err(Error::INVALID_ARGUMENT)
    );
    assert_eq!(bind(4), Err(Error::INVALID_ARGUMENT));
    assert_eq!(bind(8192), Err(Error::INVALID_ARGUMENT));
    let mut list = device.create_command_list(1, &allocator).unwrap();
    list.set_compute_table(&table);
    list.dispatch([1; 3]);
    list.close().unwrap();
    bind(0).unwrap();
    let execute = |gpu: &mut Gpu| {
        Group::accept(&device, QueueType::Direct, 1, &[&list])
            .unwrap()
            .execute(gpu)
    };
    assert_eq!(execute(&mut gpu), Err(Error::UNSUPPORTED));
    assert!(gpu.dispatches.is_empty());
    bind(4096).unwrap();
    assert_eq!(bind(1), Err(Error::INVALID_ARGUMENT));
    execute(&mut gpu).unwrap();
    assert_eq!(gpu.dispatches, [(output.memory().id(), 0, 16)]);
}

#[path = "tiled/tests.rs"]
mod tiled;

#[test]
fn nonresident_mips_and_buffer_reenter_the_budget_together_before_execution() {
    use crate::direct3d::d3d12::{CREATE_NOT_RESIDENT, texture::layout::Layout};
    let (mut gpu, device, allocator) = setup();
    let adapter = device.dxgi_device().adapter();
    let usage = || {
        adapter
            .query_video_memory_info(1, 0, 0)
            .unwrap()
            .current_usage
    };
    let texture = device
        .committed_texture_with_flags(
            Layout {
                dimension: 3,
                width: 8,
                height: 8,
                layers: 1,
                mips: 2,
                format: 28,
            },
            crate::graphics::modern::Sampling::SINGLE,
            0,
            S::COPY_DEST,
            CREATE_NOT_RESIDENT,
        )
        .unwrap();
    let buffer = device
        .committed_buffer_with_flags(
            HeapType::Default,
            16,
            S::COPY_SOURCE,
            0,
            CREATE_NOT_RESIDENT,
        )
        .unwrap();
    assert_eq!(texture.heap_flags(), CREATE_NOT_RESIDENT);
    assert_eq!(usage(), 0);
    let mut list = device.create_command_list(0, &allocator).unwrap();
    list.transition_texture(&texture, S::COPY_DEST, S::COPY_SOURCE, Transition::Full);
    list.transition_buffer(&buffer, S::COPY_SOURCE, S::COPY_DEST, Transition::Full);
    list.close().unwrap();
    let group = Group::accept(&device, QueueType::Direct, 1, &[&list]).unwrap();
    let change = |acquire| {
        let mut batch = crate::graphics::ResidencyBatch::default();
        texture
            .visit_charges(|charge| batch.add(charge).ok_or(Error::OUT_OF_MEMORY))
            .unwrap();
        batch.add(buffer.committed_charge().unwrap()).unwrap();
        batch.apply(acquire)
    };
    adapter.set_memory_budget(335).unwrap();
    assert_eq!(change(true), Err(RenderError::OutOfMemory));
    assert_eq!(usage(), 0);
    assert_eq!(group.execute(&mut gpu), Err(Error::INVALID_CALL));
    adapter.set_memory_budget(336).unwrap();
    change(true).unwrap();
    assert_eq!(usage(), 336);
    group.execute(&mut gpu).unwrap();
    change(false).unwrap();
    assert_eq!(usage(), 0);
}

#[test]
fn feedback_copy_and_min_mip_transcode_validate_the_full_chain_before_submission() {
    use super::super::{Decoded, FeedbackRegion, feedback::Description, texture::layout::Layout};
    let (mut gpu, device, allocator) = setup();
    let desc = Description::new(
        Layout {
            dimension: 3,
            width: 15,
            height: 15,
            mips: 3,
            layers: 1,
            format: 189,
        },
        [4, 4, 1],
        4,
        0,
    )
    .unwrap();
    let a = device.create_feedback(desc, 0, S::COPY_SOURCE).unwrap();
    let b = device.create_feedback(desc, 0, S::COPY_DEST).unwrap();
    let bytes = device
        .create_buffer(HeapType::Default, 20, S::RESOLVE_DEST)
        .unwrap();
    let short = device
        .create_buffer(HeapType::Default, 15, S::RESOLVE_DEST)
        .unwrap();
    for sub in [0, u32::MAX] {
        let mut list = device.create_command_list(1, &allocator).unwrap();
        list.copy_feedback(&b, &a);
        list.transition_feedback(&b, sub, S::COPY_DEST, S::RESOLVE_SOURCE, Transition::Full);
        let region = || FeedbackRegion {
            map_index: u32::MAX,
            decoded_index: 0,
            source: None,
            origin: [0, 0],
            encode: false,
        };
        assert_eq!(
            list.transcode_feedback(&b, Decoded::Buffer(&short), region()),
            Err(Error::INVALID_ARGUMENT)
        );
        assert_eq!(
            list.transcode_feedback(
                &b,
                Decoded::Buffer(&bytes),
                FeedbackRegion {
                    map_index: 0,
                    ..region()
                }
            ),
            Err(Error::INVALID_ARGUMENT)
        );
        list.transcode_feedback(&b, Decoded::Buffer(&bytes), region())
            .unwrap();
        list.close().unwrap();
        let group = Group::accept(&device, QueueType::Direct, 1, &[&list]).unwrap();
        if sub == u32::MAX {
            gpu.feedback_limit = Some(63);
            assert_eq!(group.execute(&mut gpu), Err(Error::UNSUPPORTED));
            assert!(gpu.copies.is_empty() && gpu.feedback.is_empty());
            assert_eq!(b.states()[0].state(), S::COPY_DEST);
            gpu.feedback_limit = Some(64);
        }
        let result = group.execute(&mut gpu);
        if sub == 0 {
            assert_eq!(result, Err(Error::INVALID_ARGUMENT));
            assert!(gpu.copies.is_empty() && gpu.feedback.is_empty());
            assert_eq!(b.states()[0].state(), S::COPY_DEST);
        } else {
            result.unwrap();
            assert_eq!(gpu.copies.len(), 1);
            assert_eq!(gpu.feedback, [([4, 4], 0, false)]);
        }
    }
}

#[test]
fn feedback_planes_bound_only_the_selected_slice_and_pitched_rows() {
    let mut plane = modern::FeedbackPlane {
        map_word: 65,
        map_pitch: 8,
        map_origin: [1, 3],
        byte_offset: 65536,
        byte_pitch: 256,
        extent: [2, 2],
        min_mip: false,
    };
    assert_eq!(plane.byte_ranges(), Some([260..268, 65536..65794]));
    plane.min_mip = true;
    assert_eq!(plane.byte_ranges(), Some([260..400, 65536..65794]));
    plane.byte_offset = u32::MAX - 257;
    assert_eq!(plane.byte_ranges(), None);
    plane.byte_offset = 0;
    plane.map_word = u32::MAX;
    assert_eq!(plane.byte_ranges(), None);
}

#[test]
fn feedback_transcode_validates_with_core_wgsl() {
    let source = include_str!("../../webgpu/feedback.wgsl");
    let module = naga::front::wgsl::parse_str(source).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();
}

#[test]
fn enhanced_buffer_self_copies_reject_overlap_and_stage_only_the_copied_range() {
    let (mut gpu, device, allocator) = setup();
    let data = device
        .create_buffer(HeapType::Default, 16, S::COMMON)
        .unwrap();
    for (from, to, valid) in [(0, 5, true), (6, 1, true), (1, 5, false), (2, 2, false)] {
        let mut list = device.create_command_list(0, &allocator).unwrap();
        list.copy_buffer_region(&data, to, &data, from, 5);
        if !valid {
            assert_eq!(list.close(), Err(Error::INVALID_ARGUMENT));
            continue;
        }
        list.close().unwrap();
        Group::accept(&device, QueueType::Direct, 1, &[&list])
            .unwrap()
            .execute(&mut gpu)
            .unwrap();
        let id = data.memory().id();
        let temp = gpu.copies[0].2;
        assert_ne!(id, temp);
        assert_eq!(gpu.copies, [(id, from, temp, 0, 5), (temp, 0, id, to, 5)]);
        gpu.copies.clear();
    }
    let mut list = device.create_command_list(0, &allocator).unwrap();
    list.transition_buffer(&data, S::COMMON, S::COPY_DEST, Transition::Full);
    list.copy_buffer_region(&data, 8, &data, 0, 8);
    list.close().unwrap();
    assert_eq!(
        Group::accept(&device, QueueType::Direct, 1, &[&list])
            .unwrap()
            .execute(&mut gpu),
        Err(Error::INVALID_ARGUMENT)
    );
    assert!(gpu.copies.is_empty());
}

#[test]
fn enhanced_texture_self_copies_check_both_axes_before_recording() {
    use crate::graphics::Rect;
    let (_, device, allocator) = setup();
    let image = device
        .create_render_target(8, 8, PixelFormat::Abgr8888, S::COMMON)
        .unwrap();
    let region = Rect {
        left: 0,
        top: 0,
        right: 4,
        bottom: 4,
    };
    for (origin, valid) in [
        ([0, 4], true),
        ([4, 0], true),
        ([3, 3], false),
        ([0, 0], false),
    ] {
        let mut list = device.create_command_list(0, &allocator).unwrap();
        list.copy_texture_region(&image, origin, &image, region);
        assert_eq!(list.close().is_ok(), valid);
    }
}

#[test]
fn indirect_views_capture_live_allocations_once_and_clear_only_written_state() {
    use super::super::IndirectInput::Vertex;
    let (mut gpu, device, allocator) = setup();
    let target = device
        .create_render_target(4, 4, PixelFormat::Abgr8888, S::RENDER_TARGET)
        .unwrap();
    let vertices = device
        .create_buffer(HeapType::Upload, 48, S::GENERIC_READ)
        .unwrap();
    vertices.write(0, &[0x11; 48]).unwrap();
    let args = device
        .create_buffer(HeapType::Default, 4 + 32 * 65537, S::INDIRECT_ARGUMENT)
        .unwrap();
    args.memory().mark_gpu_write();
    let sig = device
        .create_input_signature(&[Vertex(0)], IndirectOperation::Draw, 32, 0)
        .unwrap();
    assert!(
        device
            .create_input_signature(&[Vertex(0), Vertex(0)], IndirectOperation::Draw, 48, 0)
            .is_err()
    );
    let bundle = device.create_command_allocator(QueueType::Bundle).unwrap();
    let mut list = device.create_command_list(0, &bundle).unwrap();
    list.execute_indirect(&sig, 1, &args, 4, None);
    assert_eq!(list.close(), Err(Error::INVALID_ARGUMENT));
    for (slot, max, ok) in [(0, 0, false), (0, 1, false), (1, 0, true)] {
        let sig = device
            .create_input_signature(&[Vertex(slot)], IndirectOperation::Draw, 32, 0)
            .unwrap();
        let mut list = device.create_command_list(0, &allocator).unwrap();
        list.set_graphics_pipeline(&graphics_pipeline(&device));
        list.set_render_target(&target);
        list.set_vertex_buffer(&vertices, 0, 16);
        list.execute_indirect(&sig, max, &args, 4, Some((&args, 0)));
        list.draw_instanced(0..3, 0..1);
        list.close().unwrap();
        let group = Group::accept(&device, QueueType::Direct, 1, &[&list]).unwrap();
        assert_eq!(group.execute(&mut gpu).is_ok(), ok);
        assert!(gpu.copies.is_empty());
    }
    let mut list = device.create_command_list(0, &allocator).unwrap();
    list.set_graphics_pipeline(&graphics_pipeline(&device));
    list.set_render_target(&target);
    list.execute_indirect(&sig, 65537, &args, 4, Some((&args, 0)));
    list.close().unwrap();
    let group = Group::accept(&device, QueueType::Direct, 1, &[&list]).unwrap();
    let id = vertices.memory().id();
    drop(vertices);
    group.execute(&mut gpu).unwrap();
    // After the preceding group the argument buffer has decayed to COMMON.
    // Both live buffers are eligible views. Reuse the argument allocation
    // for the records, starting just after the four-byte count.
    let directory = (36 + 2 * 5) * 4;
    let records = directory + 48;
    assert_eq!(gpu.counted, [(false, 65537, 16, 32, records + 4)]);
    assert_eq!(gpu.copies.len(), 3);
    let packed = gpu.copies[0].2;
    assert_eq!(gpu.copies[0], (id, 0, packed, directory, 48));
    assert_eq!(
        gpu.copies[1],
        (args.memory().id(), 0, packed, records, args.size())
    );
    assert_eq!(gpu.copies[2].3, 0);
    assert_eq!(gpu.copies[2].4, directory);
    assert!(args.memory().cpu_contents().is_none());
}

#[test]
fn counted_dispatch_assigns_root_constants_and_resource_views_inside_the_record_loop() {
    use crate::shaders::dxbc::{
        BindingModel, ComputeShader, StorageAccess,
        dispatch_roots::{Argument, Layout},
    };
    for field in [
        Argument::Words {
            slot: 0,
            first: 0,
            count: 1,
        },
        Argument::Constant(0),
    ] {
        let mut shader =
            ComputeShader::dispatch_stream(&dxbc::store_root_word(), 32, BindingModel::Linked)
                .unwrap();
        shader.set_dispatch_roots(&Layout {
            action: 16,
            fields: vec![
                (0, field),
                (8, Argument::Storage(0, StorageAccess::ReadWrite)),
            ],
        });
        let source = shader.source();
        let module = naga::front::wgsl::parse_str(source)
            .unwrap_or_else(|e| panic!("{}", e.emit_to_string(source)));
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap();
        assert!(source.contains("(record, 16u, 7u)"));
        assert!(source.contains("dx_stream_bounds_"));
    }

    let mut shader =
        ComputeShader::dispatch_stream(&dxbc::indirect_storage_pair(), 40, BindingModel::Linked)
            .unwrap();
    shader.set_dispatch_roots(&Layout {
        action: 24,
        fields: vec![
            (0, Argument::Storage(0, StorageAccess::ReadOnly)),
            (8, Argument::Storage(0, StorageAccess::ReadWrite)),
            (16, Argument::Storage(1, StorageAccess::ReadWrite)),
        ],
    });
    let source = shader.source();
    let module = naga::front::wgsl::parse_str(source)
        .unwrap_or_else(|e| panic!("{}", e.emit_to_string(source)));
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();
}

#[test]
fn counted_storage_roots_retain_one_gpu_projection_until_completion_and_refresh_on_replay() {
    use super::super::root::{Kind, Layout, Pipeline, Signature, State};
    let (mut gpu, device, allocator) = setup();
    #[rustfmt::skip]
    let words = [
        u32::from_le_bytes(*b"DXBC"),0,0,0,0,1,128,1,36,u32::from_le_bytes(*b"RTS0"),84,
        1,3,24,0,84,0, 3,0,60, 4,0,68, 4,0,76, 0,0, 0,0, 1,0,
    ];
    let root = Signature::parse(&device, words.map(u32::to_le_bytes).as_flattened()).unwrap();
    let mut state = State::default();
    let pipeline = Pipeline::new(&device, root.clone(), &dxbc::indirect_storage_pair()).unwrap();
    state.pipeline(QueueType::Direct, pipeline).unwrap();
    state.compute.signature(Some(root.clone()));
    let mut layout = Layout::new(root);
    layout.push(0, Kind::Srv, 0).unwrap();
    layout.push(1, Kind::Uav, 0).unwrap();
    layout.push(2, Kind::Uav, 0).unwrap();
    let sig = device
        .create_mixed_signature(&[], layout, IndirectOperation::Dispatch, 40, 0)
        .unwrap();
    let args = device
        .create_buffer_with_flags(HeapType::Default, 4 + 65537 * 40, S::INDIRECT_ARGUMENT, 0)
        .unwrap();
    args.memory().mark_gpu_write();
    let data = device
        .create_buffer(HeapType::Upload, 16, S::GENERIC_READ)
        .unwrap();
    let output = device
        .create_buffer(HeapType::Default, 16, S::UNORDERED_ACCESS)
        .unwrap();
    let mut list = device.create_command_list(0, &allocator).unwrap();
    list.execute_bound(&sig, 65537, &args, 4, Some((&args, 0)), Some(&mut state));
    list.close().unwrap();
    let old = output.memory().id();
    let group = Group::accept(&device, QueueType::Direct, 1, &[&list]).unwrap();
    drop(output);
    group.execute(&mut gpu).unwrap();
    assert_eq!(gpu.dispatches.len(), 1);
    assert_eq!(gpu.copies.iter().filter(|copy| copy.0 == old).count(), 1);
    assert_eq!(gpu.copies.iter().filter(|copy| copy.2 == old).count(), 1);
    assert!(gpu.copies.iter().any(|copy| copy.0 == data.memory().id()));
    drop(group);
    gpu.copies.clear();
    let next = device
        .create_buffer(HeapType::Default, 16, S::UNORDERED_ACCESS)
        .unwrap();
    Group::accept(&device, QueueType::Direct, 1, &[&list])
        .unwrap()
        .execute(&mut gpu)
        .unwrap();
    assert_eq!(gpu.dispatches.len(), 2);
    assert!(gpu.copies.iter().all(|copy| copy.0 != old && copy.2 != old));
    assert!(gpu.copies.iter().any(|copy| copy.2 == next.memory().id()));
    assert!(args.memory().cpu_contents().is_none());
}

#[test]
fn volatile_alias_replay_retires_the_previous_generation_before_last_consumer_loss() {
    let (mut gpu, device, allocator) = setup();
    let heap = device.create_buffer_heap(HeapType::Default, 65536).unwrap();
    let view = || {
        device
            .create_placed_buffer(&heap, 0, 64, S::COMMON)
            .unwrap()
    };
    let a = view();
    let b = view();
    assert_eq!(a.memory().id(), b.memory().id());
    let pipeline = device
        .create_compute_pipeline(&dxbc::compute_fill_shader())
        .unwrap();
    let table = pipeline.create_table().unwrap();
    table.write_uav(0, Some((&a, 0..16))).unwrap();
    let mut list = device.create_command_list(0, &allocator).unwrap();
    list.set_compute_table(&table);
    list.dispatch([1, 1, 1]);
    list.uav_barrier(None);
    list.close().unwrap();
    let queue = device
        .create_command_queue(QueueType::Direct, 0, 0)
        .unwrap();
    queue.execute_command_lists(&[&list]).unwrap();
    let mut switch = device.create_command_list(0, &allocator).unwrap();
    switch.aliasing_barrier(&a, &b);
    switch.close().unwrap();
    table.write_uav(0, Some((&b, 16..32))).unwrap();
    queue.execute_command_lists(&[&switch, &list]).unwrap();
    table.write_uav(0, None).unwrap();
    device.submit(&mut gpu).unwrap();
    let id = a.memory().id();
    assert_eq!(gpu.dispatches, [(id, 0, 16), (id, 16, 16)]);
    drop(switch);
    drop(a);
    table.write_uav(0, Some((&b, 32..48))).unwrap();
    let completion = device.create_fence(0, 0).unwrap();
    // Fail after the first dispatch of the final group. The completion
    // behind this group must not be observed as a successful submission.
    queue.execute_command_lists(&[&list, &list]).unwrap();
    queue.signal(&completion, 5).unwrap();
    table.write_uav(0, None).unwrap();
    drop(b);
    drop(heap);
    gpu.fail_dispatch = Some(3);
    assert_eq!(device.submit(&mut gpu), Err(Error::DEVICE_REMOVED));
    assert_eq!(gpu.dispatches, [(id, 0, 16), (id, 16, 16), (id, 32, 16)]);
    assert_eq!(completion.completed_value(), u64::MAX);
    assert_eq!(
        queue.execute_command_lists(&[&list]),
        Err(Error::DEVICE_REMOVED)
    );
}
