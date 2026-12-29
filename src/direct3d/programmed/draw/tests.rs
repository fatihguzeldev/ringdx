use super::*;
#[derive(Default)]
struct Recording {
    calls: u32,
    bytes: Option<Rc<[u8]>>,
    indices: Vec<u32>,
    index_data: Option<Rc<[u8]>>,
    base: i32,
    shader: Option<Rc<PipelineShader>>,
    sample_mask: u32,
    instance_data: Option<Rc<[u8]>>,
    instances: u32,
}
impl gpu::Backend for Recording {
    fn draw(&mut self, d: &gpu::Draw) -> std::result::Result<(), g::RenderError> {
        self.calls += 1;
        self.instances = d.instances;
        self.instance_data = d
            .streams
            .iter()
            .find(|s| s.per_instance)
            .map(|s| s.data.host().unwrap().clone());
        self.bytes = Some(d.streams[0].data.host().unwrap().clone());
        self.index_data = d.indices.map(|e| e.data.host().unwrap().clone());
        self.indices = d.indices.map_or_else(Vec::new, |e| {
            index_view(e, d.range.start, d.range.len() as u32)
                .unwrap()
                .chunks_exact(index_width(e.format))
                .map(index_value)
                .collect()
        });
        self.base = d.base_vertex;
        self.shader = Some(d.shader.clone());
        self.sample_mask = d.raster.sample_mask;
        Ok(())
    }
}
#[test]
fn target_changes_reapply_the_sample_mask_and_antialias_state() {
    use crate::direct3d::programmed::{
        DeviceLimits, SdkProfile, SharedResources, SurfaceCreate, SurfaceKind,
    };
    let format = g::PixelFormat::Argb8888;
    let parameters = PresentationParameters::windowed(8, 8, format);
    let factory = Factory::with_limits(
        SdkProfile::D3d9Ex,
        Default::default(),
        DeviceLimits {
            multisample_four: true,
            ..Default::default()
        },
    );
    let mut d = factory.create_device(1, 1, parameters).unwrap();
    let first = d.back_buffer(0).unwrap();
    let four = d
        .create_surface_with_handle(
            &mut SharedResources::new(),
            SurfaceCreate {
                width: 8,
                height: 8,
                format,
                kind: SurfaceKind::RenderTarget,
                pool: Pool::Default,
                samples: 4,
                quality: 0,
                lockable: false,
                discard: false,
                usage: Usage(0),
            },
            true,
            None,
        )
        .unwrap();
    d.set_fvf(0x44).unwrap();
    d.set_render_state(162, 0).unwrap();
    d.begin_scene().unwrap();
    let mut rec = Recording::default();
    let draw = |d: &mut Device, r: &mut Recording| {
        d.draw_primitive_up(r, Primitive::Triangles, 1, &[0; 60], 20)
    };
    draw(&mut d, &mut rec).unwrap();
    assert_eq!(rec.sample_mask, u32::MAX);
    d.set_render_target(0, Some(&four)).unwrap();
    draw(&mut d, &mut rec).unwrap();
    assert_eq!(rec.sample_mask, 0);
    d.set_render_target(0, Some(&first)).unwrap();
    draw(&mut d, &mut rec).unwrap();
    assert_eq!(rec.sample_mask, u32::MAX);
    d.set_render_state(161, 0).unwrap();
    draw(&mut d, &mut rec).unwrap();
    d.end_scene().unwrap();

    // ResetEx preserves render state across changing the implicit target's sample count.
    d.reset(
        1,
        PresentationParameters {
            multisample: 4,
            ..parameters
        },
    )
    .unwrap();
    d.begin_scene().unwrap();
    assert_eq!(draw(&mut d, &mut rec), Err(Error::NOT_AVAILABLE));
    assert_eq!(rec.calls, 4);
}

#[test]
fn repeated_bound_draws_validate_changed_ranges_and_declarations() {
    let mut d = Factory::new(Version::D3d9)
        .create_device(
            1,
            1,
            PresentationParameters::windowed(8, 8, g::PixelFormat::Argb8888),
        )
        .unwrap();
    d.set_fvf(0x44).unwrap();
    let vb = d
        .create_buffer(BufferKind::Vertex, 120, Usage(0), Pool::Managed)
        .unwrap();
    d.set_stream(0, Some(&vb), 0, 20).unwrap();
    d.begin_scene().unwrap();
    let mut rec = Recording::default();
    for (start, count) in [(0, 1), (3, 1), (0, 2), (6, 0)] {
        d.draw_primitive(&mut rec, Primitive::Triangles, start, count)
            .unwrap();
    }
    assert_eq!(rec.calls, 3);
    for (start, count) in [(1, 2), (u32::MAX, 1), (0, u32::MAX)] {
        assert_eq!(
            d.draw_primitive(&mut rec, Primitive::Triangles, start, count),
            Err(Error::INVALID_CALL)
        );
    }
    d.set_vertex_declaration(None).unwrap();
    assert_eq!(
        d.draw_primitive(&mut rec, Primitive::Triangles, 0, 1),
        Err(Error::INVALID_CALL)
    );
    d.set_fvf(0x44).unwrap();
    d.draw_primitive(&mut rec, Primitive::Triangles, 3, 1)
        .unwrap();
    assert_eq!(rec.calls, 4);
}
#[test]
fn an_unbound_declared_sampler_reads_opaque_black_in_each_dimension() {
    let mut d = Factory::new(Version::D3d9)
        .create_device(
            1,
            1,
            PresentationParameters::windowed(4, 4, g::PixelFormat::Argb8888),
        )
        .unwrap();
    d.set_fvf(0x10104).unwrap();
    d.set_sampler_state(0, 1, 4).unwrap();
    d.set_sampler_state(0, 4, 0xffff_ffff).unwrap();
    let mut previous = None;
    for (kind, layers) in [(2u32, 1), (3, 6), (4, 1)] {
        let words = [
            0xffff0200,
            0x0200001f,
            0x80000000,
            0xb00f0000,
            0x0200001f,
            0x80000000 | (kind << 27),
            0xa00f0800,
            0x03000042,
            0x800f0000,
            0xb0e40000,
            0xa0e40800,
            0x02000001,
            0x800f0800,
            0x80e40000,
            0xffff,
        ];
        let shader = d
            .create_shader(
                ShaderStage::Pixel,
                &words
                    .into_iter()
                    .flat_map(u32::to_le_bytes)
                    .collect::<Vec<_>>(),
            )
            .unwrap();
        d.set_shader(ShaderStage::Pixel, Some(&shader)).unwrap();
        assert_eq!(d.validate_device(), Ok(1));
        let pipeline = d.program(None, false, None).unwrap();
        let samples = d.draw_samples(&pipeline, &[]).unwrap();
        let s = &samples[0];
        assert_eq!(s.layers, layers);
        assert_eq!(s.sampler.address_u, g::AddressMode::Clamp);
        assert!(s.images.iter().all(|im| im.id() == s.images[0].id()));
        let image = &s.images[0];
        assert!(image.try_read(|b| b == [0, 0, 0, 255]).unwrap());
        if let Some(id) = previous {
            assert_eq!(image.id(), id);
        }
        previous = Some(image.id());
    }
}
#[test]
fn switching_mixed_processing_rechecks_the_shader_model_pair_on_cached_draws() {
    let mut d = Factory::new(Version::D3d9)
        .create_device_on(
            1,
            1,
            DeviceCreation {
                adapter: 0,
                device_type: 1,
                focus_window: 1,
                behavior: 0x80,
            },
            PresentationParameters::windowed(8, 8, g::PixelFormat::Argb8888),
            None,
        )
        .unwrap();
    let bytecode = [
        0xfffe0300u32,
        0x0200001f,
        0x80000000,
        0x900f0000,
        0x0200001f,
        0x80000000,
        0xe00f0000,
        0x02000001,
        0xe00f0000,
        0x90e40000,
        0xffff,
    ]
    .into_iter()
    .flat_map(u32::to_le_bytes)
    .collect::<Vec<_>>();
    let vs = d.create_shader(ShaderStage::Vertex, &bytecode).unwrap();
    d.set_fvf(2).unwrap();
    d.set_shader(ShaderStage::Vertex, Some(&vs)).unwrap();
    let vb = d
        .create_vertex_buffer(36, Usage(0), 0, Pool::Default)
        .unwrap();
    d.set_stream(0, Some(&vb), 0, 12).unwrap();
    d.begin_scene().unwrap();
    let mut backend = Recording::default();
    d.set_software_vertex_processing(true).unwrap();
    assert_eq!(
        d.draw_primitive(&mut backend, Primitive::Triangles, 0, 1),
        Err(Error::INVALID_CALL)
    );
    let both = d
        .create_vertex_buffer(36, Usage(Usage::SOFTWARE_PROCESSING), 0, Pool::Default)
        .unwrap();
    d.set_stream(0, Some(&both), 0, 12).unwrap();
    d.draw_primitive(&mut backend, Primitive::Triangles, 0, 1)
        .unwrap();
    d.set_software_vertex_processing(false).unwrap();
    assert_eq!(
        d.draw_primitive(&mut backend, Primitive::Triangles, 0, 1),
        Err(Error::INVALID_CALL)
    );
    assert_eq!(backend.calls, 1);
}
#[test]
fn cached_patches_materialize_multistream_tangents_without_changing_the_declaration() {
    use super::super::patch::{Basis, RectPatchInfo, TriPatchInfo};
    let mut d = Factory::new(Version::D3d9)
        .create_device(
            1,
            1,
            PresentationParameters::windowed(8, 8, g::PixelFormat::Argb8888),
        )
        .unwrap();
    let decl = d
        .create_vertex_declaration(&[
            0, 0, 0, 0, 2, 0, 0, 0, // position
            0, 0, 0, 0, 2, 1, 5, 1, // u tangent from position
            0, 0, 0, 0, 2, 2, 5, 2, // v tangent
            0, 0, 0, 0, 2, 3, 3, 0, // normal
            1, 0, 0, 0, 4, 0, 10, 0, // diffuse from second stream
            0, 0, 0, 0, 17, 4, 5, 0, // parameter coordinates
            255, 0, 0, 0, 17, 0, 0, 0,
        ])
        .unwrap();
    d.set_vertex_declaration(Some(&decl)).unwrap();
    let positions = d
        .create_buffer(BufferKind::Vertex, 48, Usage(0), Pool::Managed)
        .unwrap();
    let mut lock = positions.lock(0, 0, LockFlags(0)).unwrap();
    for (dst, value) in lock
        .bytes_mut()
        .unwrap()
        .chunks_exact_mut(4)
        .zip([0f32, 0., 0., 2., 0., 0., 0., 3., 0., 2., 3., 0.])
    {
        dst.copy_from_slice(&value.to_le_bytes());
    }
    lock.unlock().unwrap();
    let colors = d
        .create_buffer(BufferKind::Vertex, 16, Usage(0), Pool::Managed)
        .unwrap();
    let mut lock = colors.lock(0, 0, LockFlags(0)).unwrap();
    lock.bytes_mut().unwrap().fill(255);
    lock.unlock().unwrap();
    d.set_stream(0, Some(&positions), 0, 12).unwrap();
    d.set_stream(1, Some(&colors), 0, 4).unwrap();
    d.begin_scene().unwrap();
    let info = RectPatchInfo {
        start: [0, 0],
        width: 2,
        height: 2,
        stride: 2,
        basis: Basis::Bezier,
        degree: 1,
    };
    let mut rec = Recording::default();
    d.draw_rect_patch(&mut rec, 3, Some([2.; 4]), Some(info))
        .unwrap();
    let bytes = rec.bytes.clone().unwrap();
    let middle = &bytes[4 * 60..5 * 60];
    let floats = |start: usize, end: usize| {
        middle[start..end]
            .chunks_exact(4)
            .map(|v| f32::from_le_bytes(v.try_into().unwrap()))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        floats(0, 48),
        [1., 1.5, 0., 2., 0., 0., 0., 3., 0., 0., 0., 6.]
    );
    assert_eq!(&middle[48..52], &[255; 4]);
    assert_eq!(floats(52, 60), [0.5, 0.5]);
    assert_eq!(d.vertex_declaration().unwrap().id(), decl.id());
    assert_eq!(d.stream(1).unwrap().unwrap().buffer.id(), colors.id());
    assert_eq!(
        d.draw_tri_patch(
            &mut rec,
            0,
            Some([2.; 3]),
            Some(TriPatchInfo {
                start: 0,
                vertices: 3,
                basis: Basis::Bezier,
                degree: 1
            })
        ),
        Err(Error::INVALID_CALL)
    );
    d.set_stream(0, None, 0, 0).unwrap();
    d.set_stream(1, None, 0, 0).unwrap();
    d.draw_rect_patch(&mut rec, 3, None, None).unwrap();
    assert!(Rc::ptr_eq(&bytes, rec.bytes.as_ref().unwrap()));
    assert_eq!(d.render_state(164), Err(Error::INVALID_CALL));
    d.set_render_state(163, 1).unwrap();
    d.draw_rect_patch(&mut rec, 3, Some([2.25; 4]), None)
        .unwrap();
    let fractional = rec.bytes.clone().unwrap();
    d.draw_rect_patch(&mut rec, 3, Some([2.75; 4]), None)
        .unwrap();
    assert_ne!(rec.bytes.as_ref().unwrap(), &fractional);
    d.set_render_state(163, 0).unwrap();
    d.draw_rect_patch(&mut rec, 3, None, None).unwrap();
    assert_eq!(rec.bytes.as_ref().unwrap(), &bytes);
    d.draw_rect_patch(&mut rec, 3, Some([1.; 4]), None).unwrap();
    assert_eq!(rec.bytes.unwrap().len(), 4 * 60);
}

#[test]
fn indexed_fan_preserves_snapshot_and_invalid_up_preserves_both_bindings() {
    let mut d = Factory::new(Version::D3d9)
        .create_device(
            1,
            1,
            PresentationParameters::windowed(8, 8, g::PixelFormat::Argb8888),
        )
        .unwrap();
    d.set_fvf(0x44).unwrap();
    let v = d
        .create_buffer(BufferKind::Vertex, 80, Usage(Usage::DYNAMIC), Pool::Default)
        .unwrap();
    d.set_stream(0, Some(&v), 0, 20).unwrap();
    let idx = d
        .create_buffer(BufferKind::Index16, 8, Usage(0), Pool::Managed)
        .unwrap();
    let mut l = idx.lock(0, 8, LockFlags(0)).unwrap();
    l.bytes_mut()
        .unwrap()
        .copy_from_slice(&[1, 0, 2, 0, 4, 0, 3, 0]);
    l.unlock().unwrap();
    d.set_indices(Some(&idx), 0).unwrap();
    d.begin_scene().unwrap();
    let mut rec = Recording::default();
    let range = IndexedRange {
        base_vertex: -1,
        min_vertex: 1,
        vertex_count: 4,
        start_index: 0,
    };
    d.draw_indexed_primitive(&mut rec, Primitive::TriangleFan, range, 2)
        .unwrap();
    assert_eq!(rec.indices, [2, 4, 1, 4, 3, 1]);
    let expanded = rec.index_data.clone().unwrap();
    assert_eq!(rec.base, -1);
    let old = rec.bytes.clone().unwrap();
    let p = rec.shader.clone().unwrap();
    let mut lock = v.lock(0, 0, LockFlags(LockFlags::DISCARD)).unwrap();
    lock.bytes_mut().unwrap()[0] = 12;
    lock.unlock().unwrap();
    assert_eq!(old[0], 0);
    d.draw_indexed_primitive(&mut rec, Primitive::TriangleFan, range, 2)
        .unwrap();
    assert!(Rc::ptr_eq(&p, rec.shader.as_ref().unwrap()));
    assert_eq!(rec.bytes.as_ref().unwrap()[0], 12);
    assert!(Rc::ptr_eq(&expanded, rec.index_data.as_ref().unwrap()));
    let mut map = idx.lock(2, 2, LockFlags(0)).unwrap();
    map.bytes_mut()
        .unwrap()
        .copy_from_slice(&3u16.to_le_bytes());
    map.unlock().unwrap();
    d.draw_indexed_primitive(&mut rec, Primitive::TriangleFan, range, 2)
        .unwrap();
    assert_eq!(rec.indices, [3, 4, 1, 4, 3, 1]);
    assert!(!Rc::ptr_eq(&expanded, rec.index_data.as_ref().unwrap()));

    let result = d.draw_indexed_primitive_up(
        &mut rec,
        Primitive::Triangles,
        1,
        0,
        3,
        &[0, 0, 3, 0, 1, 0],
        gpu::IndexWidth::U16,
        &[0; 60],
        20,
    );
    assert_eq!(result, Err(Error::INVALID_CALL));
    assert_eq!(rec.calls, 3);
    assert_eq!(d.indices().unwrap().0.id(), idx.id());
    assert_eq!(d.stream(0).unwrap().unwrap().buffer.id(), v.id());
    d.draw_indexed_primitive_up(
        &mut rec,
        Primitive::Triangles,
        1,
        0,
        3,
        &[0, 0, 2, 0, 1, 0],
        gpu::IndexWidth::U16,
        &[0; 60],
        20,
    )
    .unwrap();
    assert!(d.indices().is_none() && d.stream(0).unwrap().is_none());
    assert_eq!(rec.calls, 4)
}

#[test]
fn d3d8_patches_resolve_null_segment_counts_from_render_state() {
    use super::super::patch::{Basis, TriPatchInfo};
    let mut d = Factory::new(Version::D3d8)
        .create_device(
            1,
            1,
            PresentationParameters::windowed(8, 8, g::PixelFormat::Argb8888),
        )
        .unwrap();
    d.set_vertex_shader8(2).unwrap();
    let v = d
        .create_buffer(BufferKind::Vertex, 36, Usage(0), Pool::Managed)
        .unwrap();
    d.set_stream(0, Some(&v), 0, 12).unwrap();
    d.begin_scene().unwrap();
    let mut rec = Recording::default();
    let info = TriPatchInfo {
        start: 0,
        vertices: 3,
        basis: Basis::Bezier,
        degree: 1,
    };
    assert_eq!(d.render_state(164), Ok(1f32.to_bits()));
    d.draw_tri_patch(&mut rec, 4, None, Some(info)).unwrap();
    assert_eq!(rec.bytes.as_ref().unwrap().len(), 3 * 12);
    let mesh = rec.bytes.clone().unwrap();
    let indices = rec.index_data.clone().unwrap();
    d.draw_tri_patch(&mut rec, 4, None, None).unwrap();
    assert!(Rc::ptr_eq(&mesh, rec.bytes.as_ref().unwrap()));
    assert!(Rc::ptr_eq(&indices, rec.index_data.as_ref().unwrap()));
    d.set_render_state(164, 3f32.to_bits()).unwrap();
    d.draw_tri_patch(&mut rec, 4, None, None).unwrap();
    assert_eq!(rec.bytes.as_ref().unwrap().len(), 10 * 12);
    d.draw_tri_patch(&mut rec, 4, Some([2.; 3]), None).unwrap();
    d.draw_tri_patch(&mut rec, 4, None, None).unwrap();
    assert_eq!(rec.bytes.as_ref().unwrap().len(), 6 * 12);
}

#[test]
fn d3d8_indices_and_nooverwrite_preserve_the_in_flight_vertex_snapshot() {
    let mut d = Factory::new(Version::D3d8)
        .create_device(
            1,
            1,
            PresentationParameters::windowed(8, 8, g::PixelFormat::Argb8888),
        )
        .unwrap();
    let v = d
        .create_buffer(
            BufferKind::Vertex,
            120,
            Usage(Usage::DYNAMIC),
            Pool::Default,
        )
        .unwrap();
    let indices = d
        .create_buffer(BufferKind::Index16, 6, Usage(0), Pool::Managed)
        .unwrap();
    let mut lock = indices.lock(0, 0, LockFlags(0)).unwrap();
    lock.bytes_mut()
        .unwrap()
        .copy_from_slice(&[0, 0, 1, 0, 2, 0]);
    lock.unlock().unwrap();
    d.set_vertex_shader8(0x44).unwrap();
    d.set_stream(0, Some(&v), 0, 20).unwrap();
    d.set_indices(Some(&indices), 2).unwrap();
    let range = IndexedRange {
        base_vertex: 0,
        min_vertex: 0,
        vertex_count: 3,
        start_index: 0,
    };
    d.begin_scene().unwrap();
    let mut r = Recording::default();
    let issue = |d: &mut Device, r: &mut Recording| {
        d.draw_indexed_primitive(r, Primitive::Triangles, range, 1)
    };
    issue(&mut d, &mut r).unwrap();
    assert_eq!((r.base, r.indices.clone()), (2, vec![0, 1, 2]));
    let original = r.bytes.as_ref().unwrap().clone();
    let mut tail = v.lock(100, 20, LockFlags(LockFlags::NO_OVERWRITE)).unwrap();
    tail.bytes_mut().unwrap().fill(41);
    assert_eq!(issue(&mut d, &mut r), Err(Error::INVALID_CALL));
    assert_eq!(r.calls, 1);
    tail.unlock().unwrap();
    issue(&mut d, &mut r).unwrap();
    assert_eq!(&r.bytes.as_ref().unwrap()[100..], &[41; 20]);
    assert!(original.iter().all(|&n| n == 0));
    let old = std::rc::Rc::downgrade(r.bytes.as_ref().unwrap());
    let replacement = d
        .create_buffer(BufferKind::Vertex, 120, Usage(0), Pool::Default)
        .unwrap();
    d.set_stream(0, Some(&replacement), 0, 20).unwrap();
    drop(v);
    assert!(old.upgrade().is_some());
    d.set_indices(Some(&indices), 0).unwrap();
    issue(&mut d, &mut r).unwrap();
    assert_eq!(r.base, 0);
    assert!(old.upgrade().is_none());
    d.end_scene().unwrap();
}

#[test]
fn d3d9_divided_instance_stream_starts_at_its_own_offset_and_keeps_the_tail() {
    let mut d = Factory::new(Version::D3d9)
        .create_device(
            1,
            1,
            PresentationParameters::windowed(8, 8, g::PixelFormat::Argb8888),
        )
        .unwrap();
    let layout = [
        0, 0, 0, 0, 3, 0, 0, 0, 1, 0, 0, 0, 4, 0, 10, 0, 255, 0, 0, 0, 17, 0, 0, 0,
    ];
    let decl = d.create_vertex_declaration(&layout).unwrap();
    d.set_vertex_declaration(Some(&decl)).unwrap();
    let code = [
        0xfffe0101, 1, 0xc00f0000, 0x90e40000, 1, 0xd00f0000, 0x90e40001, 0xffff,
    ]
    .map(u32::to_le_bytes)
    .concat();
    let vs = d.create_shader(ShaderStage::Vertex, &code).unwrap();
    d.set_shader(ShaderStage::Vertex, Some(&vs)).unwrap();
    let positions = d
        .create_buffer(BufferKind::Vertex, 80, Usage(0), Pool::Default)
        .unwrap();
    let indices = d
        .create_buffer(BufferKind::Index16, 8, Usage(0), Pool::Default)
        .unwrap();
    let colors = d
        .create_buffer(BufferKind::Vertex, 24, Usage(0), Pool::Default)
        .unwrap();
    let mut lock = indices.lock(0, 0, LockFlags(0)).unwrap();
    lock.bytes_mut()
        .unwrap()
        .copy_from_slice(&[255, 255, 1, 0, 2, 0, 3, 0]);
    lock.unlock().unwrap();
    let mut lock = colors.lock(0, 0, LockFlags(0)).unwrap();
    lock.bytes_mut().unwrap().copy_from_slice(
        &[0xdeadbeef, 11, 0xdeadbeef, 22, 0xdeadbeef, 33]
            .map(u32::to_le_bytes)
            .concat(),
    );
    lock.unlock().unwrap();
    d.set_stream(0, Some(&positions), 0, 16).unwrap();
    d.set_stream(1, Some(&colors), 4, 8).unwrap();
    d.set_stream_frequency(0, 0x40000005).unwrap();
    d.set_stream_frequency(1, 0x80000002).unwrap();
    d.set_indices(Some(&indices), 0).unwrap();
    let range = IndexedRange {
        base_vertex: 1,
        min_vertex: 1,
        vertex_count: 3,
        start_index: 1,
    };
    let mut r = Recording::default();
    d.begin_scene().unwrap();
    d.draw_indexed_primitive(&mut r, Primitive::Triangles, range, 1)
        .unwrap();
    assert_eq!(r.instances, 5);
    assert_eq!(r.indices, [1, 2, 3]);
    assert_eq!(
        r.instance_data.as_deref().unwrap(),
        [11, 11, 22, 22, 33].map(u32::to_le_bytes).concat()
    );
    d.set_stream_frequency(0, 0x40000007).unwrap();
    assert_eq!(
        d.draw_indexed_primitive(&mut r, Primitive::Triangles, range, 1),
        Err(Error::INVALID_CALL)
    );
    assert_eq!(r.calls, 1);
}

#[test]
fn d3d8_deleted_pixel_shader_fails_after_recreation_and_get_info_guards_output() {
    let mut d = Factory::new(Version::D3d8)
        .create_device(
            1,
            1,
            PresentationParameters::windowed(8, 8, g::PixelFormat::Argb8888),
        )
        .unwrap();
    let code = [0xffff0101, 1, 0x800f0000, 0x90e40000, 0xffff]
        .map(u32::to_le_bytes)
        .concat();
    let old = d.create_pixel_shader8(&code).unwrap();
    d.set_pixel_shader8(old).unwrap();
    d.set_pixel_shader8(0).unwrap();
    d.delete_shader8(ShaderStage::Pixel, old).unwrap();
    let live = d.create_pixel_shader8(&code).unwrap();
    assert_ne!(old, live);
    assert_eq!(d.set_pixel_shader8(old), Err(Error::INVALID_CALL));
    assert_eq!(
        d.delete_shader8(ShaderStage::Pixel, old),
        Err(Error::INVALID_CALL)
    );
    d.set_pixel_shader8(live).unwrap();
    let mut out = [0xab; 360];
    for (id, size) in [(4, 16), (5, 352), (6, 8)] {
        assert_eq!(
            d.get_info8(id, &mut out[..size - 1]),
            Err(Error::INVALID_CALL)
        );
        assert_eq!(d.get_info8(id, &mut out[..size]), Ok(false));
    }
    for id in [0, 1, 2, 3, 7, u32::MAX] {
        assert_eq!(d.get_info8(id, &mut out).unwrap_err().0, 0x80004005);
    }
    assert_eq!(out, [0xab; 360]);
}
