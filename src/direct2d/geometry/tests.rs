use super::*;

fn factory() -> Factory {
    Factory::new(crate::direct2d::FactoryType::SingleThreaded, [96.; 2]).unwrap()
}

#[test]
fn sink_is_single_use_and_failure_never_publishes_a_partial_path() {
    let factory = factory();
    let geometry = factory.create_path_geometry();
    let mut sink = geometry.open().unwrap();
    assert!(matches!(geometry.open(), Err(Error::WRONG_STATE)));
    assert_eq!(geometry.area(0.1), Err(Error::WRONG_STATE));
    sink.begin_figure([0., 0.], true);
    sink.add_line([f32::NAN, 0.]);
    sink.begin_figure([2., 2.], true);
    assert_eq!(sink.close(), Err(Error::INVALID_ARGUMENT));
    assert_eq!(geometry.length(0.01), Err(Error::WRONG_STATE));
    let mut sink = factory.create_tessellation_sink();
    sink.add_triangles(&[[[0., 0.], [1., 0.], [0., 1.]]]);
    let mesh = sink.close().unwrap();
    assert_eq!(mesh.triangles().count(), 1);
    assert!(matches!(sink.close(), Err(Error::WRONG_STATE)));
    assert_eq!(
        mesh.mask(Matrix::IDENTITY, [0, 0, 1, 1], false)
            .unwrap()
            .coverage,
        [112]
    );
}

#[test]
fn winding_boolean_queries_and_transforms_preserve_the_source() {
    let f = factory();
    let a = f.create_rectangle_geometry([1., 2., 5., 6.]).unwrap();
    let b = f.create_rectangle_geometry([2., 3., 4., 5.]).unwrap();
    assert_eq!(a.area(0.25), Ok(16.));
    assert_eq!(a.length(0.25), Ok(16.));
    assert_eq!(a.compare(&b, 0.25), Ok(Relation::Contains));
    assert_eq!(b.compare(&a, 0.25), Ok(Relation::IsContained));
    let children = [a.clone(), b.clone()];
    let ring = f
        .create_geometry_group(FillMode::Alternate, &children)
        .unwrap();
    assert_eq!(ring.area(0.25), Ok(12.));
    assert_eq!(ring.fill_contains([3., 4.], 0.25), Ok(false));
    let filled = f
        .create_geometry_group(FillMode::Winding, &children)
        .unwrap();
    assert_eq!(filled.area(0.25), Ok(16.));
    assert_eq!(filled.outline(0.25).unwrap().area(0.25), Ok(16.));
    for (mode, area) in [
        (Combine::Union, 16.),
        (Combine::Intersect, 4.),
        (Combine::Exclude, 12.),
        (Combine::Xor, 12.),
    ] {
        assert_eq!(a.combine(&b, mode, 0.25).unwrap().area(0.25), Ok(area));
    }
    let translated = f
        .create_transformed_geometry(&a, Matrix::translation([5., 0.]))
        .unwrap();
    assert_eq!(a.compare(&translated, 0.25), Ok(Relation::Disjoint));
    assert_eq!(translated.bounds(0.25), Ok([6., 2., 10., 6.]));
    assert_eq!(a.bounds(0.25), Ok([1., 2., 5., 6.]));
    assert_eq!(a.point_at_length(5., 0.25), Ok(([5., 3.], [0., 1.])));
}

#[test]
fn path_curves_and_elliptical_arcs_are_tolerance_bounded() {
    let f = factory();
    let g = f.create_ellipse_geometry([5., 7.], [4., 2.]).unwrap();
    assert!((g.area(0.001).unwrap() - 8. * std::f32::consts::PI).abs() < 0.02);
    assert_eq!(g.area(0.), Err(Error::INVALID_ARGUMENT));
    let rounded = f
        .create_rounded_rectangle_geometry([0., 0., 8., 8.], [4., 4.])
        .unwrap();
    assert!(!rounded.fill_contains([0., 0.], 0.01).unwrap());
    let curves = f.create_path_geometry();
    let mut sink = curves.open().unwrap();
    sink.begin_figure([0., 0.], false);
    sink.add_quadratic([1., 4.], [2., 0.]);
    sink.add_cubic([3., 4.], [4., -4.], [5., 0.]);
    sink.end_figure(false);
    sink.close().unwrap();
    assert_eq!(curves.area(0.25), Ok(0.));
    assert!(curves.simplify(0.1).unwrap().segment_count().unwrap() > 3);
    assert!(curves.length(0.01).unwrap() > curves.length(1.).unwrap());
}

#[test]
fn cache_reuses_tessellations_under_translation_and_masks_under_repeat() {
    let f = factory();
    let g = f.create_rectangle_geometry([0., 0., 4., 4.]).unwrap();
    let mesh = g.tessellate(0.25, None).unwrap();
    let clip = [0, 0, 10, 10];
    let transform = Matrix::translation([1.5, 2.]);
    let mask = g.mask(transform, clip, None, false).unwrap();
    assert_eq!(mask.bounds, [1, 2, 6, 6]);
    assert_eq!(&mask.coverage[..5], &[128, 255, 255, 255, 128]);
    assert!(Rc::ptr_eq(
        &mask,
        &g.mask(transform, clip, None, false).unwrap()
    ));
    assert!(mesh.same_object(&g.tessellate(0.25, None).unwrap()));
    let aliased = g.mask(transform, clip, None, true).unwrap();
    assert_eq!(&aliased.coverage[..5], &[255, 255, 255, 255, 0]);
    assert!(!mesh.same_object(&g.tessellate(0.125, None).unwrap()));
}

#[test]
fn stroke_width_dash_phase_and_factory_are_respected() {
    let f = factory();
    let g = f.create_path_geometry();
    let mut sink = g.open().unwrap();
    sink.begin_figure([0., 1.], false);
    sink.add_line([12., 1.]);
    sink.end_figure(false);
    sink.close().unwrap();
    let dashed = f
        .create_stroke_style(StrokeStyleDesc {
            dash: Dash::Dash,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        g.stroke_contains([1., 1.], 2., Some(&dashed), 0.25),
        Ok(true)
    );
    assert_eq!(
        g.stroke_contains([6., 1.], 2., Some(&dashed), 0.25),
        Ok(false)
    );
    assert_eq!(g.widen(2., None, 0.25).unwrap().area(0.25), Ok(24.));
    let foreign = factory().create_stroke_style(Default::default()).unwrap();
    assert_eq!(
        g.stroke_contains([2., 1.], 1., Some(&foreign), 0.25),
        Err(Error::WRONG_FACTORY)
    );
    assert!(
        f.create_stroke_style(StrokeStyleDesc {
            dash: Dash::Custom(vec![0., 0.]),
            ..Default::default()
        })
        .is_err()
    );
}

#[test]
fn stroke_space_keeps_world_scale_dpi_and_one_pixel_nibs_distinct() {
    let f = factory();
    let g = f.create_path_geometry();
    let mut sink = g.open().unwrap();
    sink.begin_figure([1., 10.], false);
    sink.add_line([5., 10.]);
    sink.end_figure(false);
    sink.close().unwrap();
    let world = Matrix::scale([2., 3.]);
    let dpi = Matrix::scale([2., 2.]);
    for (kind, expected) in [
        (StrokeTransform::Normal, 12),
        (StrokeTransform::Fixed, 4),
        (StrokeTransform::Hairline, 1),
    ] {
        let style = f
            .create_transformed_stroke_style(Default::default(), kind)
            .unwrap();
        let mask = || {
            g.mask_with_dpi(
                world,
                dpi,
                [0, 0, 128, 128],
                Some((2., Some(&style))),
                false,
            )
            .unwrap()
        };
        let first = mask();
        let coverage: u32 = first.coverage.iter().copied().map(u32::from).sum();
        assert!(coverage.abs_diff(16 * expected * 255) <= 16);
        assert!(Rc::ptr_eq(&first, &mask()));
    }
}

#[test]
fn path_walk_indexes_canonical_segments_across_curves_and_closing_edges() {
    let f = factory();
    let g = f.create_path_geometry();
    let mut sink = g.open().unwrap();
    sink.begin_figure([0., 0.], false);
    sink.add_line([3., 0.]);
    sink.add_quadratic([5., 4.], [7., 0.]);
    sink.end_figure(true);
    sink.begin_figure([20., 30.], false);
    sink.add_line([20., 35.]);
    sink.add_line([30., 35.]);
    sink.end_figure(false);
    sink.close().unwrap();
    for tolerance in [0.1, 0.001] {
        let curve = g.point_and_segment_at_length(6., 0, tolerance).unwrap();
        assert_eq!((curve.end_segment, curve.end_figure), (1, 0));
        assert_eq!(curve.length_to_end_segment, 3.);
        assert_eq!(
            g.point_and_segment_at_length(3., 1, tolerance)
                .unwrap()
                .point,
            curve.point
        );
        let close = g.point_and_segment_at_length(1., 2, tolerance).unwrap();
        assert_eq!(close.point, [6., 0.]);
        assert_eq!(close.end_segment, 2);
        let next = g.point_and_segment_at_length(13., 2, tolerance).unwrap();
        assert_eq!((next.end_segment, next.end_figure), (4, 1));
        assert_eq!(next.length_to_end_segment, 12.);
        assert_eq!(next.point, [21., 35.]);
        assert_eq!(next.unit_tangent, [1., 0.]);
    }
    assert_eq!(
        g.point_and_segment_at_length(f32::NAN, 3, 0.25)
            .unwrap()
            .point,
        [20., 30.]
    );
    assert_eq!(
        g.point_and_segment_at_length(f32::INFINITY, 3, 0.25)
            .unwrap()
            .point,
        [30., 35.]
    );
    assert_eq!(
        g.point_and_segment_at_length(0., 5, 0.25),
        Err(Error::INVALID_ARGUMENT)
    );
}

#[test]
fn cubic_segments_stay_inside_a_quarter_pixel_after_rotation_reflection_or_collapse() {
    let g = factory().create_path_geometry();
    let mut sink = g.open().unwrap();
    sink.begin_figure([0., 0.], true);
    sink.add_cubic([0., 32.], [48., -24.], [48., 8.]);
    sink.end_figure(false);
    sink.close().unwrap();
    for m in [
        Matrix::rotate(37., [2., 3.]),
        Matrix::scale([-2., 0.5]),
        Matrix([1., 2., 2., 4., 0., 0.]),
    ] {
        let tol = 0.25 / m.maximum_scale_factor().ceil();
        let lines = g.flattened(tol).unwrap();
        let line = &lines[0].points;
        let mut worst = 0f32;
        for i in 0..=2048 {
            let t = i as f32 / 2048.;
            let u = 1. - t;
            let [x, y] = m.point([
                48. * t * t * (3. * u + t),
                96. * u * u * t - 72. * u * t * t + 8. * t * t * t,
            ]);
            let distance = line
                .windows(2)
                .map(|pair| {
                    let [l, b] = m.point(pair[0]);
                    let [r, e] = m.point(pair[1]);
                    let dx = r - l;
                    let dy = e - b;
                    let len = dx * dx + dy * dy;
                    let w = if len == 0. {
                        0.
                    } else {
                        (((x - l) * dx + (y - b) * dy) / len).clamp(0., 1.)
                    };
                    (x - l - dx * w).hypot(y - b - dy * w)
                })
                .fold(f32::INFINITY, f32::min);
            worst = worst.max(distance);
        }
        println!("matrix={m:?} max_error={worst}");
        assert!(worst <= 0.25);
    }
}
