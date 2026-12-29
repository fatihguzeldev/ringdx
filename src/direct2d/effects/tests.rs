use super::super::tests::setup;
use super::*;

#[test]
fn all_registered_effects_round_trip_default_values_and_reject_unknown_properties() {
    let (_, d, _) = setup();
    for &(kind, _) in Kind::REGISTERED {
        assert_eq!(Kind::from_clsid(kind.clsid()), Ok(kind));
        let effect = d.create_effect(kind);
        assert!(kind.input_range().contains(&effect.input_count()));
        for i in 0..effect.property_count() {
            assert_eq!(
                effect.property_index(&effect.property_name(i).unwrap()),
                Some(i)
            );
            let value = effect.value(i).unwrap();
            effect.set_value(i, value).unwrap();
        }
        assert_eq!(
            effect.set_value(99, Value::Float(0.)),
            Err(Error::INVALID_PROPERTY)
        );
    }
    assert_eq!(
        Kind::from_clsid([0; 16]),
        Err(Error::EFFECT_IS_NOT_REGISTERED)
    );
    let atlas = 0xe42b3e91cffde24fa5f02454f14ff408u128.to_be_bytes();
    assert_eq!(Kind::from_clsid(atlas), Err(Error::UNSUPPORTED));
    let blur = d.create_effect(Kind::GaussianBlur);
    for precision in [2, 3, 5, u32::MAX] {
        assert_eq!(
            blur.set_value(PRECISION, Value::Enum(precision)),
            Err(Error::UNSUPPORTED)
        );
        assert!(matches!(blur.value(PRECISION), Ok(Value::Enum(0))));
    }
    let generation = blur.node().generation;
    assert_eq!(
        blur.set_value(0, Value::Float(f32::NAN)),
        Err(Error::INVALID_ARGUMENT)
    );
    assert_eq!(blur.node().generation, generation);
    assert!(matches!(blur.value(0), Ok(Value::Float(3.))));
}

#[test]
fn links_preserve_reachable_components_and_collect_unreachable_cycles() {
    let (_, d, _) = setup();
    let outside = d.create_effect(Kind::Premultiply);
    let a = d.create_effect(Kind::Opacity);
    let b = d.create_effect(Kind::ColorMatrix);
    a.set_input(0, Some(&Input::Effect(b.clone()))).unwrap();
    b.set_input(0, Some(&Input::Effect(a.clone()))).unwrap();
    assert_eq!(a.0.graph.order(a.0.id), Err(Error::CYCLIC_GRAPH));
    drop(b);
    let Some(Input::Effect(b)) = a.input(0) else {
        panic!()
    };
    assert_eq!(b.kind(), Kind::ColorMatrix);
    assert!(matches!(b.input(0), Some(Input::Effect(e)) if e.same_object(&a)));
    drop(a);
    drop(b);
    assert_eq!(outside.0.graph.nodes.borrow().len(), 1);
    let graph = Rc::downgrade(&outside.0.graph);
    drop(outside);
    assert!(graph.upgrade().is_none());
}

fn bitmap(device: &Device) -> Bitmap {
    device
        .create_bitmap(
            [64; 2],
            crate::graphics::PixelFormat::Abgr8888,
            AlphaMode::Premultiplied,
            [96.; 2],
            None,
        )
        .unwrap()
}

#[test]
fn every_registered_effect_schedules_one_ordered_graph_with_valid_defaults() {
    let (mut gpu, d, mut target) = setup();
    let image = Input::Bitmap(bitmap(&d));
    for &(kind, _) in Kind::REGISTERED {
        let effect = d.create_effect(kind);
        if kind == Kind::LookupTable3D {
            let table = d
                .create_lookup_table_3d(1, [2; 3], &[255; 32], [8, 16])
                .unwrap();
            effect
                .set_value(0, Value::LookupTable3D(Some(table)))
                .unwrap();
        }
        for i in 0..effect.input_count() {
            effect.set_input(i, Some(&image)).unwrap();
        }
        target.begin_draw();
        target.draw_effect(&effect, [0.; 2], None, Interpolation::Linear);
        assert_eq!(target.end_draw(&mut gpu), Ok(()), "{kind:?}");
        let spans = &gpu.frames.pop().unwrap().spans;
        assert!(spans[0].filter.is_some(), "{kind:?}");
        assert!(spans.last().unwrap().filter.is_none());
    }
}

#[test]
fn draw_detects_cycles_with_tags_then_recovers_and_fuses_only_compatible_nodes() {
    let (mut gpu, d, mut target) = setup();
    let a = d.create_effect(Kind::Opacity);
    let b = d.create_effect(Kind::Saturation);
    a.set_input(0, Some(&Input::Effect(b.clone()))).unwrap();
    b.set_input(0, Some(&Input::Effect(a.clone()))).unwrap();
    target.begin_draw();
    target.set_tags([17, 2]);
    target.draw_effect(&a, [0.; 2], None, Interpolation::Nearest);
    target.set_tags([0; 2]);
    assert_eq!(
        target.end_draw(&mut gpu),
        Err(DrawError {
            error: Error::CYCLIC_GRAPH,
            tags: [17, 2]
        })
    );
    assert!(gpu.frames.is_empty());
    b.set_input(0, Some(&Input::Bitmap(bitmap(&d)))).unwrap();
    let mut draw = || {
        target.begin_draw();
        target.draw_effect(&a, [0.; 2], None, Interpolation::Nearest);
        target.end_draw(&mut gpu).unwrap();
        gpu.frames.pop().unwrap()
    };
    let frame = draw();
    assert_eq!(frame.spans.len(), 2);
    assert_eq!(frame.spans[0].filter.as_ref().unwrap().stages.len(), 2);
    b.set_value(PRECISION, Value::Enum(1)).unwrap();
    assert_eq!(draw().spans.len(), 3);
}

#[test]
fn clipped_blur_requests_only_its_halo_and_reuses_the_output_until_a_dependency_changes() {
    let (mut gpu, d, mut target) = setup();
    let bitmap = bitmap(&d);
    let color = d.create_effect(Kind::Opacity);
    let blur = d.create_effect(Kind::GaussianBlur);
    color
        .set_input(0, Some(&Input::Bitmap(bitmap.clone())))
        .unwrap();
    blur.set_input(0, Some(&Input::Effect(color.clone())))
        .unwrap();
    blur.set_value(0, Value::Float(1.)).unwrap();
    assert_eq!(blur.bounds().unwrap(), [-3., -3., 67., 67.]);
    let mut draw = || {
        target.begin_draw();
        target.push_axis_aligned_clip([10., 10., 14., 14.], Antialias::Aliased);
        target.draw_effect(&blur, [0.; 2], None, Interpolation::Linear);
        target.pop_axis_aligned_clip();
        target.end_draw(&mut gpu).unwrap();
        gpu.frames.pop().unwrap()
    };
    let frame = draw();
    let sizes: Vec<_> = frame
        .spans
        .iter()
        .map(|span| [span.target.width(), span.target.height()])
        .collect();
    assert_eq!(sizes, [[10, 10], [4, 10], [4, 4], [32, 32]]);
    assert_eq!(draw().spans.len(), 1);
    blur.invalidate_input(0, [0., 0., 2., 2.]).unwrap();
    assert_eq!(draw().spans.len(), 1);
    blur.invalidate_input(0, [8., 8., 9., 9.]).unwrap();
    assert_eq!(draw().spans.len(), 4);
    bitmap
        .copy_from_memory([10, 10, 11, 11], &[255; 4], 4)
        .unwrap();
    assert_eq!(draw().spans.len(), 4);
    color.set_value(0, Value::Float(0.5)).unwrap();
    assert_eq!(draw().spans.len(), 4);
}

#[test]
fn out_of_budget_and_later_invalid_inputs_leave_no_partial_passes() {
    let (mut gpu, d, mut target) = setup();
    let blur = d.create_effect(Kind::GaussianBlur);
    blur.set_input(0, Some(&Input::Bitmap(bitmap(&d)))).unwrap();
    d.set_maximum_texture_memory(12000);
    target.begin_draw();
    target.draw_effect(&blur, [0.; 2], None, Interpolation::Linear);
    assert_eq!(
        target.end_draw(&mut gpu).unwrap_err().error,
        Error::OUT_OF_MEMORY
    );
    assert!(gpu.frames.is_empty());
    d.set_maximum_texture_memory(100000);
    blur.set_input(0, Some(&Input::Bitmap(target.target().unwrap())))
        .unwrap();
    target.begin_draw();
    target.draw_effect(&blur, [0.; 2], None, Interpolation::Linear);
    assert_eq!(
        target.end_draw(&mut gpu).unwrap_err().error,
        Error::BITMAP_BOUND_AS_TARGET
    );
    assert!(gpu.frames.is_empty());
}

#[test]
fn image_brush_uses_the_live_graph_but_snapshots_recorded_brush_properties() {
    let (mut gpu, d, mut target) = setup();
    let effect = d.create_effect(Kind::Opacity);
    effect
        .set_input(0, Some(&Input::Bitmap(bitmap(&d))))
        .unwrap();
    let brush = d
        .create_image_brush(
            Some(Input::Effect(effect)),
            ImageBrushProperties {
                source: [0., 0., 8., 8.],
                extend: [1, 2],
                interpolation: 1,
            },
        )
        .unwrap();
    target.begin_draw();
    target.fill_rounded_rectangle([2., 3., 16., 17.], [2., 2.], &brush);
    brush.set_opacity(0.25);
    target.fill_rectangle([0., 0., 16., 16.], &brush);
    target.end_draw(&mut gpu).unwrap();
    let frame = gpu.frames.pop().unwrap();
    assert_eq!(frame.quads.len(), 2);
    assert_eq!(frame.quads[0].color, [1.; 4]);
    assert_eq!(frame.quads[1].color, [0.25; 4]);
    assert!(
        frame
            .spans
            .iter()
            .any(|s| s.filter.as_ref().is_some_and(|f| matches!(
                f.stages[0],
                crate::graphics::overlay::Filter::Border([1, 2])
            )))
    );
}

#[test]
fn layer_opacity_resolves_the_image_at_push_and_rejects_target_aliases() {
    let (mut gpu, d, mut target) = setup();
    let texture = bitmap(&d);
    let brush = d
        .create_image_brush(
            Some(Input::Bitmap(texture.clone())),
            ImageBrushProperties {
                source: [0., 0., 8., 8.],
                extend: [1, 2],
                interpolation: 1,
            },
        )
        .unwrap();
    brush.set_opacity(0.25);
    let params = LayerParameters {
        bounds: [1., 1., 9., 9.],
        opacity: 0.5,
        geometry: None,
        mask_transform: Matrix::IDENTITY,
        mask_antialias: Antialias::Aliased,
        opacity_brush: Some(brush.clone()),
    };
    target.begin_draw();
    target.set_transform(Matrix::translation([4., 3.]));
    target.push_layer_with(&params, None);
    target.set_transform(Matrix::IDENTITY);
    brush.set_opacity(1.);
    brush.set_image(target.target().map(Input::Bitmap)).unwrap();
    target.clear([1.; 4]);
    target.pop_layer();
    target.end_draw(&mut gpu).unwrap();
    let frame = gpu.frames.pop().unwrap();
    let pass = frame
        .spans
        .iter()
        .find(|s| s.composite == PrimitiveBlend::DestinationIn)
        .unwrap();
    assert_eq!(
        pass.source.as_ref().unwrap().id(),
        frame
            .spans
            .iter()
            .rfind(|s| s.filter.is_some())
            .unwrap()
            .target
            .id()
    );
    let q = frame.quads[pass.instances.start as usize];
    assert_eq!(q.color, [0.25; 4]);
    assert_eq!(q.rect, [1., 1., 9., 9.]);
    assert_eq!(q.bounds, [0., 0., 8., 8.]);
    assert_eq!(frame.quads.last().unwrap().color, [0.5; 4]);
    target.begin_draw();
    target.push_layer_with(&params, None);
    assert_eq!(
        target.end_draw(&mut gpu).unwrap_err().error,
        Error::BITMAP_BOUND_AS_TARGET
    );
}

#[test]
fn context_controls_select_precision_and_keep_padding_out_of_effect_coordinates() {
    let (mut gpu, d, mut t) = setup();
    let src = d.create_effect(Kind::Saturation);
    let dst = d.create_effect(Kind::Opacity);
    src.set_input(0, Some(&Input::Bitmap(bitmap(&d)))).unwrap();
    dst.set_input(0, Some(&Input::Effect(src.clone()))).unwrap();
    let block = d.factory().create_drawing_state_block(Default::default());
    let draw = |t: &mut RenderTarget, gpu: &mut super::super::tests::Capture| {
        t.begin_draw();
        t.push_axis_aligned_clip([3., 4., 14., 7.], Antialias::Aliased);
        t.draw_effect(&dst, [0.; 2], None, Interpolation::Nearest);
        t.pop_axis_aligned_clip();
        t.end_draw(gpu).unwrap();
        gpu.frames.pop().unwrap()
    };
    let controls = RenderingControls {
        buffer_precision: 1,
        tile_size: [4, 5],
    };
    t.set_rendering_controls(controls);
    t.restore_drawing_state(&block);
    assert_eq!(t.rendering_controls(), controls);
    let first = draw(&mut t, &mut gpu);
    assert_eq!(first.spans.len(), 3);
    for s in &first.spans[..2] {
        assert_eq!(s.target.format(), crate::graphics::PixelFormat::Argb8888);
        assert_eq!([s.target.width(), s.target.height()], [16, 5]);
        assert_eq!(s.filter.as_ref().unwrap().extent, [11, 3]);
    }
    assert_eq!(
        first.spans[1].filter.as_ref().unwrap().input_pixels[0],
        [11, 3]
    );
    assert_eq!(first.quads[0].source, [0., 0., 11., 3.]);
    assert_eq!(draw(&mut t, &mut gpu).spans.len(), 1);
    t.set_rendering_controls(RenderingControls {
        buffer_precision: 4,
        ..controls
    });
    let second = draw(&mut t, &mut gpu);
    assert_eq!(second.spans.len(), 3);
    assert_eq!(second.spans[1].target.format().bytes_per_pixel(), 8);
    dst.set_value(PRECISION, Value::Enum(1)).unwrap();
    let third = draw(&mut t, &mut gpu);
    assert_eq!(third.spans[0].target.format().bytes_per_pixel(), 8);
    assert_eq!(third.spans[1].target.format().bytes_per_pixel(), 4);
    t.set_rendering_controls(RenderingControls {
        tile_size: [0; 2],
        ..controls
    });
    let exact = draw(&mut t, &mut gpu);
    assert_eq!(
        [
            exact.spans[0].target.width(),
            exact.spans[0].target.height()
        ],
        [11, 3]
    );
}

#[test]
fn lookup_tables_validate_resource_domains_and_keep_separate_bindings() {
    use crate::graphics::overlay::Filter;
    let (mut gpu, d, mut target) = setup();
    let (_, other, _) = setup();
    let first = d.create_effect(Kind::LookupTable3D);
    let second = d.create_effect(Kind::LookupTable3D);
    first
        .set_input(0, Some(&Input::Bitmap(bitmap(&d))))
        .unwrap();
    second
        .set_input(0, Some(&Input::Effect(first.clone())))
        .unwrap();
    let lut = |device: &Device, byte: u8| {
        Value::LookupTable3D(Some(
            device
                .create_lookup_table_3d(1, [2; 3], &[byte; 32], [8, 16])
                .unwrap(),
        ))
    };
    assert_eq!(
        first.set_value(0, lut(&other, 1)),
        Err(Error::WRONG_RESOURCE_DOMAIN)
    );
    second.set_value(0, lut(&d, 255)).unwrap();
    target.begin_draw();
    target.draw_effect(&second, [0.; 2], None, Interpolation::Nearest);
    assert_eq!(
        target.end_draw(&mut gpu).unwrap_err().error,
        Error::INVALID_GRAPH
    );
    first.set_value(0, lut(&d, 0)).unwrap();
    first.set_value(1, Value::Enum(2)).unwrap();
    target.begin_draw();
    target.draw_effect(&second, [0.; 2], None, Interpolation::Nearest);
    target.end_draw(&mut gpu).unwrap();
    let frame = gpu.frames.last().unwrap();
    assert_eq!(frame.spans.len(), 3);
    for (i, span) in frame.spans[..2].iter().enumerate() {
        let [
            Filter::LookupTable3D {
                table,
                premultiplied,
            },
        ] = span.filter.as_ref().unwrap().stages.as_slice()
        else {
            panic!()
        };
        assert_eq!(*premultiplied, i == 1);
        assert_eq!(table.pixels()[0][0], i as f32);
    }
}
