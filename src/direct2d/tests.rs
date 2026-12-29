use super::*;
use crate::{
    dxgi,
    graphics::{Clear, Draw, PixelFormat, RenderError, Renderer, overlay::Overlay},
};
#[derive(Default)]
pub(super) struct Capture {
    pub(super) frames: Vec<Overlay>,
    error: Option<RenderError>,
}
impl Renderer for Capture {
    fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }
    fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }
    fn overlay(&mut self, frame: &Overlay) -> std::result::Result<(), RenderError> {
        if let Some(e) = self.error.take() {
            return Err(e);
        }
        self.frames.push(frame.clone());
        Ok(())
    }
}
pub(super) fn setup() -> (Capture, Device, RenderTarget) {
    let gpu = Capture::default();
    let adapter = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(1)])
        .unwrap()
        .enum_adapter(0)
        .unwrap();
    let dxgi = dxgi::Device::new(adapter, &gpu);
    let factory = Factory::new(FactoryType::SingleThreaded, [96.; 2]).unwrap();
    let device = factory.create_device(&dxgi, &gpu).unwrap();
    let bitmap = device
        .create_bitmap(
            [32, 32],
            PixelFormat::Argb8888,
            AlphaMode::Premultiplied,
            [96.; 2],
            None,
        )
        .unwrap();
    let target = device.create_render_target(&bitmap).unwrap();
    (gpu, device, target)
}
#[test]
fn snapshots_batch_by_target_without_reordering_or_replaying_brush_changes() {
    let (mut gpu, d, mut t) = setup();
    let red = [1., 0., 0., 1.];
    let brush = d.create_solid_color_brush(red);
    t.begin_draw();
    t.set_transform(Matrix::translation([2., 3.]));
    t.push_axis_aligned_clip([0., 0., 5., 6.], Antialias::PerPrimitive);
    t.set_transform(Matrix::IDENTITY);
    let state = d.factory().create_drawing_state_block(Default::default());
    t.save_drawing_state(&state);
    t.fill_rectangle([0., 0., 20., 20.], &brush);
    brush.set_color([0., 0., 1., 0.5]).unwrap();
    brush.set_opacity(0.5);
    t.set_transform(Matrix::translation([1., 1.]));
    t.pop_axis_aligned_clip();
    t.restore_drawing_state(&state);
    for _ in 0..9999 {
        t.fill_rectangle([0., 0., 20., 20.], &brush);
    }
    t.end_draw(&mut gpu).unwrap();
    let frame = &gpu.frames[0];
    assert_eq!(frame.spans.len(), 1);
    assert_eq!(frame.spans[0].instances, 0..10_000);
    assert_eq!(frame.quads[0].bounds, [2., 3., 7., 9.]);
    assert_eq!(frame.quads[0].color, red);
    assert_eq!(frame.quads[1].color, [0., 0., 0.25, 0.25]);
    assert_eq!(frame.quads[1].bounds, [0., 0., 20., 20.]);
}

#[test]
fn first_error_keeps_tags_flush_recovers_and_end_consumes_once() {
    let (mut gpu, _, mut t) = setup();
    let (_, foreign, _) = setup();
    let brush = foreign.create_solid_color_brush([1.; 4]);
    t.begin_draw();
    t.clear([1.; 4]);
    t.set_tags([12, 34]);
    t.fill_rectangle([0.; 4], &brush);
    t.set_tags([5, 7]);
    t.begin_draw();
    assert_eq!(
        t.flush(&mut gpu),
        Err(DrawError {
            error: Error::WRONG_RESOURCE_DOMAIN,
            tags: [12, 34]
        })
    );
    assert_eq!(gpu.frames.len(), 1);
    t.clear([0.; 4]);
    t.end_draw(&mut gpu).unwrap();
    assert_eq!(gpu.frames.len(), 2);
    assert_eq!(t.end_draw(&mut gpu).unwrap_err().error, Error::WRONG_STATE);
    t.begin_draw();
    t.begin_draw();
    assert_eq!(t.end_draw(&mut gpu).unwrap_err().error, Error::WRONG_STATE);
    t.begin_draw();
    t.push_axis_aligned_clip([0., 0., 1., 1.], Antialias::Aliased);
    assert_eq!(
        t.end_draw(&mut gpu).unwrap_err().error,
        Error::PUSH_POP_UNBALANCED
    );
    t.begin_draw();
    t.clear([0.; 4]);
    gpu.error = Some(RenderError::DeviceLost);
    assert_eq!(
        t.end_draw(&mut gpu).unwrap_err().error,
        Error::RECREATE_TARGET
    );
}

#[test]
fn bitmap_writer_ownership_and_memory_pitch_are_atomic() {
    let (mut gpu, d, mut t) = setup();
    let bitmap = t.target().unwrap();
    let mut other = d.create_render_target(&bitmap).unwrap();
    t.begin_draw();
    other.begin_draw();
    assert_eq!(
        other.end_draw(&mut gpu).unwrap_err().error,
        Error::BITMAP_BOUND_AS_TARGET
    );
    t.draw_bitmap(&bitmap, [0., 0., 4., 4.], None, 1., Interpolation::Nearest);
    assert_eq!(
        t.end_draw(&mut gpu).unwrap_err().error,
        Error::BITMAP_BOUND_AS_TARGET
    );
    other.begin_draw();
    drop(other);
    let b = d
        .create_bitmap(
            [2, 2],
            PixelFormat::Argb8888,
            AlphaMode::Ignore,
            [96.; 2],
            Some((&[2; 20], 12)),
        )
        .unwrap();
    assert_eq!(
        b.copy_from_memory([1, 0, 2, 2], &[8; 7], 4),
        Err(Error::INVALID_ARGUMENT)
    );
    b.image().try_read(|v| assert_eq!(v, [2; 16])).unwrap();
    b.image().mark_gpu_write();
    b.copy_from_memory([0, 0, 2, 2], &[2; 20], 12).unwrap();
    b.copy_from_memory([1, 0, 2, 2], &[4; 8], 4).unwrap();
    b.image()
        .try_read(|v| assert_eq!(v, [2, 2, 2, 2, 4, 4, 4, 4, 2, 2, 2, 2, 4, 4, 4, 4]))
        .unwrap();
    t.begin_draw();
    t.end_draw(&mut gpu).unwrap();
}

#[test]
fn compatible_target_preserves_requested_size_and_gradient_ties() {
    let (_, d, t) = setup();
    let compatible = t
        .create_compatible_render_target(Some([3., 4.]), Some([6, 7]), None)
        .unwrap();
    assert_eq!(compatible.dpi(), [192., 168.]);
    assert_eq!(compatible.size(), [3., 4.]);
    let stops = d
        .create_gradient_stops(&[
            GradientStop {
                position: 0.5,
                color: [0.; 4],
            },
            GradientStop {
                position: 0.5,
                color: [1.; 4],
            },
        ])
        .unwrap();
    assert_eq!(stops.sample(0.49), [0.; 4]);
    assert_eq!(stops.sample(0.5), [1.; 4]);
}

#[test]
fn glyph_phase_is_independent_of_integer_positions_and_paint() {
    use crate::directwrite::{FontFace, Glyph, GlyphRun};
    let (mut gpu, d, mut t) = setup();
    let face = FontFace::from_bytes(font_test_data::VAZIRMATN_VAR, 0).unwrap();
    let id = face.glyph_index('A');
    assert_ne!(id, 0);
    let run = GlyphRun {
        face,
        em_size: 12.,
        bidi_level: 0,
        sideways: false,
        glyphs: vec![
            Glyph {
                id,
                advance: 8.,
                ..Default::default()
            };
            3
        ],
    };
    let brush = d.create_solid_color_brush([1.; 4]);
    t.begin_draw();
    t.draw_glyph_run([0., 12.], &run, &brush);
    assert_eq!(t.glyph_cache_misses(), 1);
    brush.set_opacity(0.5);
    t.draw_glyph_run([2., 15.], &run, &brush);
    assert_eq!(t.glyph_cache_misses(), 1);
    t.draw_glyph_run([2.5, 15.], &run, &brush);
    assert_eq!(t.glyph_cache_misses(), 2);
    t.end_draw(&mut gpu).unwrap();
    assert_eq!(gpu.frames[0].spans.len(), 1);
    assert_eq!(gpu.frames[0].quads.len(), 9);
    assert_eq!(gpu.frames[0].quads[3].color, [0.5; 4]);
}

#[test]
fn layers_allocate_only_the_intersection_and_composite_once_in_stack_order() {
    let (mut gpu, d, mut t) = setup();
    let paint = d.create_solid_color_brush([1.; 4]);
    t.begin_draw();
    t.push_axis_aligned_clip([8., 8., 24., 24.], Antialias::Aliased);
    t.push_layer([4., 4., 18., 18.], 0.5);
    t.push_layer([9., 9., 15., 15.], 0.5);
    t.fill_rectangle([0., 0., 16., 16.], &paint);
    t.pop_layer();
    t.pop_layer();
    t.pop_axis_aligned_clip();
    t.end_draw(&mut gpu).unwrap();
    let frame = &gpu.frames[0];
    assert_eq!(frame.spans[0].target.width(), 10);
    assert_eq!(frame.spans[1].target.width(), 6);
    assert_eq!(frame.quads[2].bounds, [0., 0., 6., 6.]);
    assert_eq!(frame.quads[3].bounds, [1., 1., 7., 7.]);
    assert_eq!(frame.quads[4].bounds, [8., 8., 18., 18.]);
    assert_eq!(frame.quads[4].color, [0.5; 4]);
    assert_eq!(
        frame.spans.last().unwrap().target.id(),
        t.target().unwrap().storage_id()
    );
}

#[test]
fn layout_draws_glyphs_then_decoration_with_resolved_paint() {
    use crate::directwrite as dw;
    struct Effects(Brush);
    impl TextEffects for Effects {
        fn brush(&mut self, token: u64) -> Option<Brush> {
            assert_eq!(token, 27);
            Some(self.0.clone())
        }
    }
    let (mut gpu, d, mut t) = setup();
    let dw = dw::Factories::default()
        .create_factory(dw::FactoryType::Shared, &dw::FACTORY_IID)
        .unwrap();
    let face = dw::FontFace::from_bytes(font_test_data::VAZIRMATN_VAR, 0).unwrap();
    let mut format = dw::TextFormat::new(face, 12., "en").unwrap();
    format.style.underline = true;
    format.style.effect = Some(27);
    let layout = dw.text_layout(&[65, 65], &format, 32., 32.).unwrap();
    let white = d.create_solid_color_brush([1.; 4]);
    let red = [1., 0., 0., 1.];
    t.begin_draw();
    t.draw_text_layout_with(
        [0.; 2],
        &layout,
        &white,
        &mut Effects(d.create_solid_color_brush(red)),
    );
    t.end_draw(&mut gpu).unwrap();
    assert_eq!(gpu.frames[0].quads.len(), 3);
    assert!(gpu.frames[0].spans[0].source.is_some());
    assert!(gpu.frames[0].spans[1].source.is_none());
    assert!(gpu.frames[0].quads.iter().all(|q| q.color == red));
}

#[test]
fn pending_bitmap_reads_hold_their_source_until_submission_or_drop() {
    let (mut gpu, d, mut t) = setup();
    let src = d
        .create_bitmap(
            [2; 2],
            PixelFormat::Argb8888,
            AlphaMode::Premultiplied,
            [96.; 2],
            Some((&[2; 16], 8)),
        )
        .unwrap();
    let write = || src.copy_from_memory([0, 0, 2, 2], &[3; 16], 8);
    t.begin_draw();
    t.draw_bitmap(&src, [0., 0., 2., 2.], None, 1., Interpolation::Nearest);
    assert_eq!(write(), Err(Error::WRONG_STATE));
    t.flush(&mut gpu).unwrap();
    write().unwrap();
    t.draw_bitmap(&src, [0., 0., 2., 2.], None, 1., Interpolation::Nearest);
    let mut writer = d.create_render_target(&src).unwrap();
    writer.begin_draw();
    assert_eq!(
        writer.end_draw(&mut gpu).unwrap_err().error,
        Error::WRONG_STATE
    );
    drop(t);
    write().unwrap();
}

#[test]
fn realizations_keep_the_original_mesh_after_geometry_release() {
    let (mut gpu, d, mut t) = setup();
    let geometry = d
        .factory()
        .create_ellipse_geometry([10., 10.], [5., 7.])
        .unwrap();
    assert!(matches!(
        d.create_filled_geometry_realization(&geometry, 0.),
        Err(Error::INVALID_ARGUMENT)
    ));
    let g = d
        .create_filled_geometry_realization(&geometry, 0.1)
        .unwrap();
    assert!(
        g.mesh()
            .same_object(&geometry.tessellate(0.1, None).unwrap())
    );
    d.set_rendering_priority(RenderingPriority::Low);
    assert_eq!(t.device().rendering_priority(), RenderingPriority::Low);
    drop(geometry);
    t.begin_draw();
    let brush = d.create_solid_color_brush([1.; 4]);
    for _ in 0..500 {
        t.draw_geometry_realization(&g, &brush);
    }
    drop(g);
    t.end_draw(&mut gpu).unwrap();
    assert_eq!(gpu.frames[0].spans.len(), 1);
    assert_eq!(gpu.frames[0].quads.len(), 500);
}

#[test]
fn switching_even_to_null_retains_all_writers_until_end_draw() {
    let (mut gpu, d, mut a) = setup();
    let first = a.target().unwrap();
    let second = d
        .create_bitmap(
            [8, 8],
            PixelFormat::Abgr8888,
            AlphaMode::Premultiplied,
            [96.; 2],
            None,
        )
        .unwrap();
    let mut b = d.create_render_target(&first).unwrap();
    a.begin_draw();
    a.clear([0.; 4]);
    a.set_target(Some(&second));
    a.clear([1.; 4]);
    b.begin_draw();
    assert_eq!(
        b.end_draw(&mut gpu).unwrap_err().error,
        Error::BITMAP_BOUND_AS_TARGET
    );
    a.set_target(None);
    a.clear([1.; 4]);
    assert_eq!(a.end_draw(&mut gpu).unwrap_err().error, Error::WRONG_STATE);
    let spans = &gpu.frames[0].spans;
    assert_eq!(spans[0].target.id(), first.storage_id());
    assert_eq!(spans[1].target.id(), second.storage_id());
    b.begin_draw();
    b.end_draw(&mut gpu).unwrap();
    a.begin_draw();
    a.set_target(Some(&second));
    a.clear([1.; 4]);
    a.end_draw(&mut gpu).unwrap();
}

#[path = "sprites/tests.rs"]
mod sprite_tests;

#[path = "ink/tests.rs"]
mod ink_tests;

#[test]
fn readback_is_exclusive_until_unmapped_and_owns_its_storage() {
    use std::{
        future::Future,
        task::{Context, Poll, Waker},
    };
    fn ready<T>(f: impl Future<Output = T>) -> T {
        let Poll::Ready(value) = std::pin::pin!(f)
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
        else {
            panic!()
        };
        value
    }
    let (mut gpu, d, _) = setup();
    let staging = d
        .create_readback_bitmap(
            [4, 2],
            PixelFormat::Abgr8888,
            AlphaMode::Premultiplied,
            [96.; 2],
        )
        .unwrap();
    let bitmap = d
        .create_bitmap(
            [4, 2],
            PixelFormat::Abgr8888,
            AlphaMode::Premultiplied,
            [96.; 2],
            None,
        )
        .unwrap();
    assert!(matches!(bitmap.readback(), Err(Error::INVALID_ARGUMENT)));
    let backing = d
        .create_bitmap(
            [4, 2],
            PixelFormat::Abgr8888,
            AlphaMode::Premultiplied,
            [96.; 2],
            None,
        )
        .unwrap()
        .with_properties(Bitmap::CPU_READ | Bitmap::CANNOT_DRAW, None)
        .unwrap();
    let grant = ready(backing.readback().unwrap().map_read(&mut gpu)).unwrap();
    assert_eq!(
        bitmap.copy_from_bitmap(&mut gpu, [0; 2], &backing, [0, 0, 4, 2]),
        Err(Error::WRONG_STATE)
    );
    grant.unmap();
    let alias = staging.clone();
    let map = ready(staging.map_read(&mut gpu)).unwrap();
    assert_eq!(
        staging.copy_from_bitmap(&mut gpu, [0; 2], &bitmap, [0, 0, 4, 2]),
        Err(Error::WRONG_STATE)
    );
    assert_eq!(map.pitch(), 16);
    assert!(matches!(
        ready(alias.map_read(&mut gpu)),
        Err(Error::WRONG_STATE)
    ));
    map.unmap();
    let map = ready(alias.map_read(&mut gpu)).unwrap();
    drop((alias, staging));
    assert_eq!(map.read(|bytes| bytes.len()), Ok(32));
}

#[test]
fn earlier_targets_are_readable_only_inside_the_recording_context() {
    let (mut gpu, d, mut target) = setup();
    let first = target.target().unwrap();
    let second = target
        .create_compatible_render_target(None, None, None)
        .unwrap()
        .target()
        .unwrap();
    let mut other = d.create_render_target(&second).unwrap();
    target.begin_draw();
    target.clear([1.; 4]);
    target.set_target(Some(&second));
    target.draw_bitmap(&first, [0., 0., 8., 8.], None, 1., Interpolation::Nearest);
    target.set_target(Some(&first));
    target.draw_bitmap(&second, [0., 0., 8., 8.], None, 1., Interpolation::Nearest);
    other.begin_draw();
    assert_eq!(
        other.end_draw(&mut gpu).unwrap_err().error,
        Error::BITMAP_BOUND_AS_TARGET
    );
    target.end_draw(&mut gpu).unwrap();
    assert_eq!(gpu.frames[0].spans.len(), 3);
    assert_eq!(
        gpu.frames[0].spans[1].source.as_ref().unwrap().id(),
        first.storage_id()
    );
    assert_eq!(
        gpu.frames[0].spans[2].source.as_ref().unwrap().id(),
        second.storage_id()
    );
}

#[test]
fn gradient_modes_and_inverse_transpose_survive_brush_snapshots() {
    let (mut gpu, d, mut target) = setup();
    let stops = [
        GradientStop {
            position: 0.,
            color: [0., 0., 0., 1.],
        },
        GradientStop {
            position: 1.,
            color: [1.; 4],
        },
    ];
    let linear = d
        .create_gradient_stops_with(&stops, GradientGamma::Linear, GradientExtend::Mirror)
        .unwrap();
    assert!((linear.sample(-0.5)[0] - 0.735357).abs() < 0.00001);
    assert_eq!(linear.sample(-0.5), linear.sample(1.5));
    let wrapped = d
        .create_gradient_stops_with(&stops, GradientGamma::Srgb, GradientExtend::Wrap)
        .unwrap();
    assert_eq!(wrapped.sample(-0.25), [0.75, 0.75, 0.75, 1.]);
    let brush = d
        .create_linear_gradient_brush([0.; 2], [1., 1.], &wrapped)
        .unwrap();
    brush.set_transform(Matrix::scale([2., 1.]));
    target.begin_draw();
    target.fill_rectangle([0., 0., 10., 10.], &brush);
    brush.set_linear_gradient([[0., 0.], [2., 0.]]).unwrap();
    target.fill_rectangle([0., 0., 10., 10.], &brush);
    target.end_draw(&mut gpu).unwrap();
    let quads = &gpu.frames[0].quads;
    assert_eq!(quads[0].source, [0., 0., 0.8, 1.6]);
    assert_eq!(quads[0].params[2], 20.);
    assert_eq!(quads[1].source, [0., 0., 4., 0.]);
}

#[test]
fn geometry_and_glyph_gradients_reuse_coverage_in_device_space() {
    use crate::directwrite as dw;
    let (mut gpu, device, mut target) = setup();
    let stops = device
        .create_gradient_stops(&[
            GradientStop {
                position: 0.,
                color: [0.; 4],
            },
            GradientStop {
                position: 1.,
                color: [1.; 4],
            },
        ])
        .unwrap();
    let brush = device
        .create_linear_gradient_brush([0.; 2], [8., 0.], &stops)
        .unwrap();
    brush.set_transform(Matrix::translation([1., 0.]));
    let face = dw::FontFace::from_bytes(font_test_data::VAZIRMATN_VAR, 0).unwrap();
    // Two subpixel phases occupy distinct rectangles on one atlas page.
    let glyph = dw::Glyph {
        id: face.glyph_index('A'),
        advance: 8.25,
        ..Default::default()
    };
    let run = dw::GlyphRun {
        face,
        em_size: 12.,
        bidi_level: 0,
        sideways: false,
        glyphs: vec![glyph; 2],
    };
    let g = device
        .factory()
        .create_ellipse_geometry([8., 8.], [5., 6.])
        .unwrap();
    target.begin_draw();
    target.set_transform(Matrix::translation([2., 2.]));
    target.fill_geometry(&g, &brush);
    target.fill_geometry(&g, &brush);
    target.draw_glyph_run([0., 13.], &run, &brush);
    let solid = device.create_solid_color_brush([1.; 4]);
    target.fill_geometry(&g, &solid);
    target.draw_glyph_run([0., 13.], &run, &solid);
    target.end_draw(&mut gpu).unwrap();
    let frame = &gpu.frames[0];
    assert_eq!(frame.spans.len(), 4);
    assert_eq!(frame.spans[0].instances, 0..2);
    assert_eq!(frame.spans[1].instances, 2..4);
    assert_eq!(
        frame.spans[0].source.as_ref().unwrap().id(),
        frame.spans[1].source.as_ref().unwrap().id()
    );
    for (gradient, solid) in frame.spans[..2].iter().zip(&frame.spans[2..]) {
        assert_eq!(
            gradient.mask.as_ref().unwrap().id(),
            solid.source.as_ref().unwrap().id()
        );
        assert!(solid.mask.is_none());
    }
    for quad in &frame.quads[..4] {
        assert_eq!(quad.source, [3., 2., 11., 2.]);
        assert_eq!(quad.params[2], 68.);
    }
    assert_eq!(
        &frame.quads[3].offset_radii[2..],
        &frame.quads[6].source[..2]
    );
    assert!(frame.quads[3].offset_radii[2] > 0.);
}

#[test]
fn captured_units_and_text_params_do_not_change_target_dpi_or_leak_into_replay() {
    let (mut gpu, d, mut target) = setup();
    target.set_dpi([192., 144.]);
    let brush = d.create_solid_color_brush([1.; 4]);
    let list = Rc::new(d.create_command_list());
    let original = target.target().unwrap();
    target.set_command_target(&list).unwrap();
    target.begin_draw();
    let state = d.factory().create_drawing_state_block(Default::default());
    target.set_unit_mode(UnitMode::Pixels);
    target.set_text_rendering_params(Some(crate::directwrite::RenderingParams {
        rendering_mode: 1,
        ..Default::default()
    }));
    target.save_drawing_state(&state);
    target.set_unit_mode(UnitMode::Dips);
    target.set_text_rendering_params(None);
    target.fill_rectangle([2., 2., 4., 4.], &brush);
    target.restore_drawing_state(&state);
    target.fill_rectangle([2., 2., 4., 4.], &brush);
    target.end_draw(&mut gpu).unwrap();
    list.close().unwrap();
    assert_eq!(target.state().text_params.unwrap().rendering_mode, 1);
    target.set_target(Some(&original));
    target.set_unit_mode(UnitMode::Dips);
    target.set_text_rendering_params(None);
    target.begin_draw();
    target.draw_command_list(&list);
    target.end_draw(&mut gpu).unwrap();
    assert_eq!(gpu.frames[0].quads[0].bounds, [4., 3., 8., 6.]);
    assert_eq!(gpu.frames[0].quads[1].bounds, [2., 2., 4., 4.]);
    assert_eq!(target.dpi(), [192., 144.]);
    assert_eq!(target.state().units, UnitMode::Dips);
    assert!(target.state().text_params.is_none());
}

#[test]
fn geometry_opacity_freezes_both_brushes_and_blends_the_device_mask_only_once() {
    let (mut gpu, d, mut t) = setup();
    let original = t.target().unwrap();
    let bitmap = d
        .create_bitmap(
            [8, 8],
            PixelFormat::Argb8888,
            AlphaMode::Premultiplied,
            [96.; 2],
            None,
        )
        .unwrap();
    let fill = d.create_bitmap_brush(Some(&bitmap), [0; 2], 1).unwrap();
    let alpha = d.create_solid_color_brush([0., 0., 0., 0.5]);
    let rect = d
        .factory()
        .create_rectangle_geometry([1., 2., 7., 8.])
        .unwrap();
    let list = Rc::new(d.create_command_list());
    t.set_command_target(&list).unwrap();
    t.begin_draw();
    t.set_transform(Matrix::translation([3., 4.]));
    fill.set_opacity(0.25);
    alpha.set_opacity(0.5);
    t.fill_geometry_with_opacity(&rect, &fill, &alpha);
    t.end_draw(&mut gpu).unwrap();
    t.set_target(Some(&original));
    list.close().unwrap();
    alpha.set_opacity(1.);
    fill.set_image(None).unwrap();
    t.set_transform(Matrix::IDENTITY);
    t.begin_draw();
    t.push_axis_aligned_clip([4.25, 6., 10., 12.], Antialias::PerPrimitive);
    t.draw_command_list(&list);
    t.pop_axis_aligned_clip();
    t.end_draw(&mut gpu).unwrap();
    let frame = gpu.frames.last().unwrap();
    let mask = frame.spans.last().unwrap().mask.as_ref().unwrap();
    assert_eq!([mask.width(), mask.height()], [6, 6]);
    assert_eq!(frame.quads.len(), 3);
    assert_eq!(frame.quads[1].color, [0.25; 4]);
    assert_eq!(frame.quads[2].color, [0.25; 4]);
    assert_eq!(frame.quads[1].clip, [0., 0., 6., 6.]);
    assert_eq!(frame.quads[2].bounds, [4.25, 6., 10., 12.]);
    for bad in [
        alpha.clone(),
        d.create_bitmap_brush(Some(&bitmap), [0, 1], 0).unwrap(),
    ] {
        t.begin_draw();
        t.set_tags([4, 7]);
        t.fill_geometry_with_opacity(&rect, &bad, &alpha);
        assert_eq!(
            t.end_draw(&mut gpu),
            Err(DrawError {
                error: Error::INCOMPATIBLE_BRUSH_TYPES,
                tags: [4, 7]
            })
        );
    }
}

#[test]
fn alpha_only_bitmaps_copy_padded_rows_and_reject_incompatible_alpha_modes() {
    let (_, d, _) = setup();
    let bitmap = d
        .create_bitmap(
            [3, 2],
            PixelFormat::A8Unorm,
            AlphaMode::Straight,
            [96.; 2],
            Some((&[1, 2, 3, 99, 4, 5, 6], 4)),
        )
        .unwrap();
    bitmap
        .copy_from_memory([1, 0, 3, 2], &[7, 8, 99, 9, 10], 3)
        .unwrap();
    let pitch = bitmap.image().pitch() as usize;
    bitmap
        .image()
        .try_read(|bytes| {
            assert_eq!(&bytes[..3], &[1, 7, 8]);
            assert_eq!(&bytes[pitch..pitch + 3], &[4, 9, 10]);
        })
        .unwrap();
    for (fmt, alpha) in [
        (PixelFormat::A8Unorm, AlphaMode::Ignore),
        (PixelFormat::Argb8888, AlphaMode::Straight),
    ] {
        assert!(matches!(
            d.create_bitmap([1; 2], fmt, alpha, [96.; 2], None),
            Err(Error::UNSUPPORTED_PIXEL_FORMAT)
        ));
    }
}

#[test]
fn recorded_mesh_keeps_its_closed_triangles_and_validates_the_device_before_drawing() {
    let (mut gpu, d, mut t) = setup();
    let other = d.factory().create_device(d.dxgi_device(), &gpu).unwrap();
    let brush = d.create_solid_color_brush([1., 0., 0., 1.]);
    let foreign = other.create_mesh();
    foreign.open().unwrap().close().unwrap();
    t.set_antialias_mode(Antialias::Aliased);
    t.begin_draw();
    t.fill_device_mesh(&foreign, &brush);
    assert_eq!(
        t.end_draw(&mut gpu).unwrap_err().error,
        Error::WRONG_RESOURCE_DOMAIN
    );
    let original = t.target().unwrap();
    let list = Rc::new(d.create_command_list());
    let mesh = d.create_mesh();
    let mut sink = mesh.open().unwrap();
    sink.add_triangles(&[[[1., 2.], [6., 2.], [1., 9.]]]);
    sink.close().unwrap();
    t.set_command_target(&list).unwrap();
    t.begin_draw();
    t.fill_device_mesh(&mesh, &brush);
    drop(mesh);
    brush.set_opacity(0.);
    t.end_draw(&mut gpu).unwrap();
    t.set_target(Some(&original));
    list.close().unwrap();
    t.begin_draw();
    t.draw_command_list(&list);
    t.end_draw(&mut gpu).unwrap();
    let frame = gpu.frames.last().unwrap();
    assert_eq!(frame.quads[0].bounds, [1., 2., 6., 9.]);
    assert_eq!(frame.quads[0].color, [1., 0., 0., 1.]);
}

#[test]
fn implicit_copy_flush_preserves_a_rendering_failure_and_its_original_tags() {
    let (mut gpu, d, mut source) = setup();
    let dest = d
        .create_readback_bitmap(
            [4; 2],
            PixelFormat::Argb8888,
            AlphaMode::Premultiplied,
            [96.; 2],
        )
        .unwrap();
    source.begin_draw();
    source.set_tags([2, 9]);
    source.clear([1.; 4]);
    gpu.error = Some(RenderError::DeviceLost);
    assert_eq!(
        dest.copy_from_render_target(&mut gpu, [0; 2], &mut source, [0, 0, 4, 4]),
        Err(Error::RECREATE_TARGET)
    );
    source.set_tags([7; 2]);
    assert_eq!(
        source.end_draw(&mut gpu),
        Err(DrawError {
            error: Error::RECREATE_TARGET,
            tags: [2, 9]
        })
    );
    source.begin_draw();
    source.end_draw(&mut gpu).unwrap();
}

#[test]
fn explicit_gradient_spaces_convert_after_alpha_interpolation_and_preserve_inputs() {
    let (_, d, _) = setup();
    let stops = [
        GradientStop {
            position: 0.,
            color: [0.5, 0., 0., 1.],
        },
        GradientStop {
            position: 1.,
            color: [0., 0., 1., 0.],
        },
    ];
    let mut options = GradientOptions {
        pre_interpolation: ColorSpace::ScRgb,
        post_interpolation: ColorSpace::Srgb,
        buffer_precision: 4,
        interpolation: GradientInterpolation::Premultiplied,
    };
    let gradient =
        |options| d.create_gradient_stops_with_options(&stops, options, GradientExtend::Clamp);
    let pm = gradient(options).unwrap();
    assert_eq!(pm.options(), options);
    assert_eq!(pm.gamma(), GradientGamma::Srgb);
    assert_eq!(
        pm.interpolation_stops().last().unwrap().color,
        stops[1].color
    );
    let [r, g, b, a] = pm.sample(0.5);
    assert!((r - 0.735357).abs() < 1e-5);
    assert_eq!([g, b, a], [0., 0., 0.5]);
    assert_eq!(pm.sample(1.), [0.; 4]);
    options.interpolation = GradientInterpolation::Straight;
    let [r, _, b, a] = gradient(options).unwrap().sample(0.5);
    assert!((r - 0.537099).abs() < 1e-5 && (b - 0.735357).abs() < 1e-5);
    assert_eq!(a, 0.5);
    options.pre_interpolation = ColorSpace::Srgb;
    options.post_interpolation = ColorSpace::ScRgb;
    let encoded = gradient(options).unwrap();
    assert_eq!(encoded.gamma(), GradientGamma::Linear);
    let brush = d
        .create_linear_gradient_brush([0.; 2], [8., 0.], &encoded)
        .unwrap();
    let mode = brush.ink(&d).unwrap().mode;
    assert_ne!(mode & 512, 0);
    assert_eq!(mode & crate::graphics::overlay::SPLIT_IMAGE, 0);
    assert!((encoded.sample(0.5)[2] - 0.214041).abs() < 1e-5);
    options.buffer_precision = 5;
    assert!(matches!(gradient(options), Err(Error::UNSUPPORTED)));
    options.buffer_precision = 1;
    options.pre_interpolation = ColorSpace::Custom;
    assert!(matches!(gradient(options), Err(Error::INVALID_ARGUMENT)));
}

#[test]
fn bitmap_flush_orders_independent_readers_and_promotes_low_after_eight() {
    for count in [7, 8, 9, 17] {
        let (mut gpu, d, source) = setup();
        let shared = source.target().unwrap();
        let mut contexts = Vec::new();
        let mut order = Vec::new();
        for i in 0..=count {
            d.set_rendering_priority(if i == 0 {
                RenderingPriority::Low
            } else {
                RenderingPriority::Normal
            });
            let dst = d
                .create_bitmap(
                    [8, 8],
                    PixelFormat::Argb8888,
                    AlphaMode::Premultiplied,
                    [96.; 2],
                    None,
                )
                .unwrap();
            order.push(dst.storage_id());
            let mut context = d.create_render_target(&dst).unwrap();
            context.begin_draw();
            context.draw_bitmap(&shared, [0., 0., 4., 4.], None, 1., Interpolation::Nearest);
            contexts.push(context);
        }
        // A writer cannot get ahead of either priority's outstanding reads.
        assert!(shared.acquire().is_err());
        RenderTarget::flush_bitmap(&mut gpu, &shared, contexts.iter_mut().rev());
        let low = order.remove(0);
        order.insert(count.min(8), low);
        assert_eq!(
            gpu.frames
                .iter()
                .map(|f| f.spans[0].target.id())
                .collect::<Vec<_>>(),
            order
        );
        assert!(shared.acquire().is_ok());
        for context in &mut contexts {
            context.end_draw(&mut gpu).unwrap();
        }
        assert_eq!(gpu.frames.len(), count + 1);
    }
}

#[test]
fn every_bitmap_format_family_checks_its_own_alpha_contract() {
    use crate::graphics::{CompressedFormat, PackedRgbFormat, TypedFormat, VideoFormat};
    use AlphaMode::*;
    use PixelFormat::*;
    let (_, d, _) = setup();
    for (format, modes) in [(Argb8888, 3), (Abgr8888, 3), (A8Unorm, 5)]
        .into_iter()
        .chain(
            [
                Index8,
                Rgb555,
                Rgb565,
                Bgr24,
                Xrgb8888,
                Xrgb8888Srgb,
                Argb8888Srgb,
                Abgr8888Srgb,
                R8Unorm,
                Rg8Unorm,
                Compressed(CompressedFormat::Bc1Unorm),
                PackedRgb(PackedRgbFormat::R8G8B8G8Unorm),
                Typed(TypedFormat::R8Unorm),
                Video(VideoFormat::Nv12),
                V8U8,
                L6V5U5,
                Z16Lockable,
                Z32FloatLockable,
                Z32Lockable,
                Stencil8Lockable,
                Z16,
                Z24S8,
                Z32Float,
                Z32FloatS8,
            ]
            .into_iter()
            .map(|format| (format, 0)),
        )
    {
        for (bit, alpha) in [(1, Premultiplied), (2, Ignore), (4, Straight)] {
            let result = d.create_bitmap([4, 4], format, alpha, [120., 144.], None);
            if modes & bit == 0 {
                assert_eq!(
                    result.err(),
                    Some(Error::UNSUPPORTED_PIXEL_FORMAT),
                    "{format:?} {alpha:?}"
                );
            } else {
                let bitmap = result.unwrap();
                assert_eq!(
                    (bitmap.pixel_format(), bitmap.alpha_mode(), bitmap.dpi()),
                    (format, alpha, [120., 144.])
                );
            }
        }
    }
}

#[test]
fn natural_and_both_gdi_modes_use_independent_positions_on_the_same_analyzer() {
    use crate::directwrite::{self as dw, MeasuringMode::*};
    let f = dw::Factories::default()
        .create_factory(dw::FactoryType::Shared, &dw::FACTORY_IID)
        .unwrap();
    let face = dw::FontFace::from_bytes(
        include_bytes!("../../tests/support/fonts/probe.ttf").as_slice(),
        0,
    )
    .unwrap();
    let mut fmt = dw::TextFormat::new(face, 13., "en").unwrap();
    let transform = [1., 0., 0., 1.];
    let advance = 503f32 * 13. / 1000.;
    for (mode, x) in [
        (Natural, advance),
        (
            GdiClassic {
                pixels_per_dip: 1.,
                transform,
            },
            7.,
        ),
        (
            GdiNatural {
                pixels_per_dip: 1.,
                transform,
            },
            (advance * 64.).round() / 64.,
        ),
        (Natural, advance),
    ] {
        fmt.measuring_mode = mode;
        let layout = f.text_layout(&[65, 65], &fmt, 32., 24.).unwrap();
        assert!((layout.hit_test_position(1, false).unwrap().0[0] - x).abs() < 0.0001);
    }
}

#[test]
fn component_text_requires_an_opaque_axis_aligned_source_over_target() {
    use crate::directwrite::{FontFace, Glyph, GlyphRun, RenderingParams};
    use PrimitiveBlend::*;
    let (mut gpu, d, mut alpha) = setup();
    let bitmap = d
        .create_bitmap(
            [32, 32],
            PixelFormat::Argb8888,
            AlphaMode::Ignore,
            [96.; 2],
            None,
        )
        .unwrap();
    let mut opaque = d.create_render_target(&bitmap).unwrap();
    let run = GlyphRun {
        face: FontFace::from_bytes(
            include_bytes!("../../tests/support/fonts/probe.ttf").as_slice(),
            0,
        )
        .unwrap(),
        em_size: 13.,
        bidi_level: 0,
        sideways: false,
        glyphs: vec![
            Glyph {
                id: 2,
                advance: 7.,
                ..Default::default()
            };
            2
        ],
    };
    let brush = d.create_solid_color_brush([1.; 4]);
    let mut draw = |t: &mut RenderTarget, transform, geometry, expected: &[PrimitiveBlend]| {
        t.begin_draw();
        t.set_transform(transform);
        t.set_text_antialias_mode(TextAntialias::ClearType);
        t.set_text_rendering_params(Some(RenderingParams {
            pixel_geometry: geometry,
            ..Default::default()
        }));
        t.draw_glyph_run([4.25, 18.], &run, &brush);
        t.end_draw(&mut gpu).unwrap();
        let frame = gpu.frames.last().unwrap();
        assert_eq!(
            frame.spans.iter().map(|s| s.composite).collect::<Vec<_>>(),
            expected
        );
        assert!(frame.spans.iter().all(|s| s.instances.len() == 2));
    };
    draw(&mut alpha, Matrix::IDENTITY, 1, &[SourceOver]);
    draw(
        &mut opaque,
        Matrix::IDENTITY,
        1,
        &[SubpixelRed, SubpixelGreen, SubpixelBlue],
    );
    draw(
        &mut opaque,
        Matrix::IDENTITY,
        2,
        &[SubpixelBlue, SubpixelGreen, SubpixelRed],
    );
    assert_eq!(opaque.glyph_cache_misses(), 1);
    draw(&mut opaque, Matrix::IDENTITY, 0, &[SourceOver]);
    assert_eq!(opaque.glyph_cache_misses(), 2);
    draw(&mut opaque, Matrix::rotate(5., [12.; 2]), 1, &[SourceOver]);
    for mode in [Min, Add] {
        opaque.begin_draw();
        opaque.set_primitive_blend(mode);
        opaque.set_text_antialias_mode(TextAntialias::ClearType);
        opaque.draw_glyph_run([1., 16.], &run, &brush);
        assert_eq!(
            opaque.end_draw(&mut gpu).unwrap_err().error,
            Error::WRONG_STATE
        );
        opaque.begin_draw();
        opaque.set_text_antialias_mode(TextAntialias::Default);
        opaque.draw_glyph_run([1., 16.], &run, &brush);
        opaque.end_draw(&mut gpu).unwrap();
        let spans = &gpu.frames.last().unwrap().spans;
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].composite, mode);
    }
}

#[test]
fn translated_realizations_reuse_the_plane_until_clip_or_phase_changes() {
    let (mut gpu, d, mut target) = setup();
    let path = d
        .factory()
        .create_rectangle_geometry([0., 0., 2., 2.])
        .unwrap();
    let realized = d.create_filled_geometry_realization(&path, 0.25).unwrap();
    let brush = d.create_solid_color_brush([1.; 4]);
    for _ in 0..2 {
        target.begin_draw();
        for i in 0..400 {
            target.set_transform(Matrix::translation([(i % 20) as f32, (i / 20) as f32]));
            target.draw_geometry_realization(&realized, &brush);
        }
        target.end_draw(&mut gpu).unwrap();
    }
    let first = gpu.frames[0].spans[0].source.as_ref().unwrap().id();
    for frame in &gpu.frames {
        assert_eq!(frame.spans.len(), 1);
        assert_eq!(frame.spans[0].source.as_ref().unwrap().id(), first);
        assert_eq!(frame.quads.len(), 400);
        assert_eq!(frame.quads.last().unwrap().bounds, [19., 19., 21., 21.]);
    }
    target.begin_draw();
    for x in [-1., 0.25, 1.25] {
        target.set_transform(Matrix::translation([x, 0.]));
        target.draw_geometry_realization(&realized, &brush);
    }
    target.end_draw(&mut gpu).unwrap();
    let frame = &gpu.frames[2];
    assert_eq!(frame.spans.len(), 2);
    assert_eq!(frame.quads[0].bounds, [0., 0., 1., 2.]);
    assert_eq!(frame.spans[1].instances, 1..3);
    assert!(
        frame
            .spans
            .iter()
            .all(|s| s.source.as_ref().unwrap().id() != first)
    );
}
