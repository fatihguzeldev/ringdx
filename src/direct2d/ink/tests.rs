use super::*;
use crate::direct2d::ink::{InkPoint, InkStyleDesc, Nib};

fn point(x: f32, radius: f32) -> InkPoint {
    InkPoint {
        point: [x, 8.],
        radius,
    }
}

#[test]
fn nib_and_radius_edits_invalidate_the_shared_stream_and_draw_envelope() {
    let (mut gpu, device, mut target) = setup();
    let style = device
        .create_ink_style(InkStyleDesc {
            nib: Nib::Square,
            transform: Matrix::scale([2., 1.]),
        })
        .unwrap();
    let ink = device.create_ink(point(4., 1.)).unwrap();
    let segment = [point(8., 1.), point(12., 1.), point(16., 1.)];
    ink.add_segments(&[segment]).unwrap();
    assert!(ink.set_segment_at_end([point(0., -1.); 3]).is_err());
    assert!(ink.remove_segments_at_end(2).is_err());
    assert_eq!(ink.segments(0, 1).unwrap(), [segment]);
    let world = Matrix::translation([1., 3.]);
    let geometry = device.factory().create_path_geometry();
    let mut sink = geometry.open().unwrap();
    ink.stream_as_geometry(Some(&style), world, 0.25, &mut sink)
        .unwrap();
    sink.close().unwrap();
    let bounds = ink.bounds(Some(&style), world).unwrap();
    assert_eq!(bounds, [3., 10., 19., 12.]);
    assert_eq!(geometry.bounds(0.25).unwrap(), bounds);
    assert!((geometry.area(0.25).unwrap() - 32.).abs() < 0.001);
    style.set_transform(Matrix::IDENTITY).unwrap();
    ink.set_segment_at_end([point(8., 1.), point(12., 2.), point(16., 2.)])
        .unwrap();
    assert_eq!(ink.bounds(Some(&style), world).unwrap(), [4., 9., 19., 13.]);
    let brush = device.create_solid_color_brush([1.; 4]);
    target.begin_draw();
    target.draw_ink(&ink, &brush, Some(&style));
    target.draw_ink(&ink, &brush, Some(&style));
    target.end_draw(&mut gpu).unwrap();
    assert_eq!(gpu.frames[0].spans.len(), 1);
    assert_eq!(gpu.frames[0].quads.len(), 2);
}

#[test]
fn isolated_points_include_the_round_nib_and_reject_invalid_edits() {
    let (_, device, _) = setup();
    let ink = device.create_ink(point(8., 4.)).unwrap();
    assert!(ink.set_start_point(point(8., f32::NAN)).is_err());
    assert_eq!(
        ink.bounds(None, Matrix::IDENTITY).unwrap(),
        [4., 4., 12., 12.]
    );
    ink.set_start_point(point(8., 0.)).unwrap();
    assert!(ink.bounds(None, Matrix::IDENTITY).is_ok());
}

#[test]
fn nib_translation_does_not_move_the_stroke_and_expanded_work_is_bounded() {
    let (_, device, _) = setup();
    let transform = Matrix([2., 0., 0., 1., 80., -20.]);
    let style = device
        .create_ink_style(InkStyleDesc {
            nib: Nib::Square,
            transform,
        })
        .unwrap();
    let ink = device.create_ink(point(8., 2.)).unwrap();
    assert_eq!(style.desc().transform, transform);
    assert_eq!(
        ink.bounds(Some(&style), Matrix::IDENTITY).unwrap(),
        [4., 6., 12., 10.]
    );
    let huge = point(1., 1_000_000.);
    ink.set_start_point(huge).unwrap();
    ink.add_segments(&[[huge; 3]; 200]).unwrap();
    assert_eq!(
        ink.bounds(None, Matrix::IDENTITY),
        Err(Error::OUT_OF_MEMORY)
    );
}

#[test]
fn command_sink2_receives_frozen_ink_properties_and_cannot_change_replay() {
    struct Sink(u32, bool);
    impl CommandSink for Sink {
        fn revision(&self) -> u32 {
            self.0
        }
        fn command(&mut self, command: &Command) -> Result<()> {
            if let Command::Ink(ink, brush, Some(style)) = command {
                self.1 = true;
                assert_eq!(ink.segment_count(), 1);
                assert_eq!(style.desc().nib, Nib::Square);
                assert_eq!(brush.opacity(), 1.);
                ink.remove_segments_at_end(1)?;
                style.set_nib(Nib::Round);
                brush.set_opacity(0.);
            }
            Ok(())
        }
    }
    let (mut gpu, device, mut target) = setup();
    let bitmap = target.target().unwrap();
    let ink = device.create_ink(point(4., 1.)).unwrap();
    ink.add_segments(&[[point(6., 1.), point(8., 1.), point(10., 1.)]])
        .unwrap();
    let style = device
        .create_ink_style(InkStyleDesc {
            nib: Nib::Square,
            ..Default::default()
        })
        .unwrap();
    let brush = device.create_solid_color_brush([1.; 4]);
    let list = std::rc::Rc::new(device.create_command_list());
    target.set_command_target(&list).unwrap();
    target.begin_draw();
    target.draw_ink(&ink, &brush, Some(&style));
    target.end_draw(&mut gpu).unwrap();
    list.close().unwrap();
    ink.remove_segments_at_end(1).unwrap();
    style.set_nib(Nib::Round);
    brush.set_opacity(0.);
    let error = list.stream(&mut Sink(1, false)).unwrap_err();
    assert_eq!(error.error, Error::UNSUPPORTED);
    for _ in 0..2 {
        let mut sink = Sink(2, false);
        list.stream(&mut sink).unwrap();
        assert!(sink.1);
    }
    target.set_target(Some(&bitmap));
    target.begin_draw();
    target.draw_command_list(&list);
    target.end_draw(&mut gpu).unwrap();
    assert_eq!(gpu.frames[0].quads[0].bounds, [3., 7., 11., 9.]);
    assert_eq!(gpu.frames[0].quads[0].color, [1.; 4]);
}
