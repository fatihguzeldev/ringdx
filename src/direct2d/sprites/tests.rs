use super::*;
use crate::direct2d::sprites::{Column, FULL_SOURCE, SpriteColumns};

#[test]
fn invalid_columns_are_atomic_and_zero_stride_broadcasts() {
    let (_, device, _) = setup();
    let batch = device.create_sprite_batch();
    let dst = [0f32, 0., 8., 6.].map(f32::to_le_bytes).concat();
    batch
        .add_sprites(
            2,
            SpriteColumns {
                destinations: Some(Column::Strided {
                    bytes: &dst,
                    stride: 0,
                }),
                ..Default::default()
            },
        )
        .unwrap();
    let original = batch.get_sprites(0, 2).unwrap();
    assert_eq!(original[0].source, FULL_SOURCE);
    assert_eq!(original[1].destination, [0., 0., 8., 6.]);
    assert_eq!(original[1].transform, Matrix::IDENTITY);
    let invalid = SpriteColumns {
        destinations: Some(Column::Values(&[[1.; 4]; 2])),
        colors: Some(Column::Strided {
            bytes: &dst,
            stride: u32::MAX,
        }),
        ..Default::default()
    };
    assert_eq!(
        batch.set_sprites(0, 2, invalid),
        Err(Error::INVALID_ARGUMENT)
    );
    assert_eq!(batch.add_sprites(2, invalid), Err(Error::INVALID_ARGUMENT));
    assert_eq!(
        batch.set_sprites(
            1,
            1,
            SpriteColumns {
                colors: Some(Column::Values(&[[f32::NAN; 4]])),
                ..Default::default()
            }
        ),
        Err(Error::INVALID_ARGUMENT)
    );
    assert_eq!(batch.sprite_count(), 2);
    assert_eq!(batch.get_sprites(0, 2).unwrap(), original);
    assert!(batch.get_sprites(u32::MAX, 1).is_err());
}

#[test]
fn dirty_pages_and_draw_ranges_preserve_prior_snapshots_and_quad_order() {
    let (mut gpu, device, mut target) = setup();
    let bitmap = device
        .create_bitmap(
            [4, 4],
            PixelFormat::Argb8888,
            AlphaMode::Premultiplied,
            [192.; 2],
            None,
        )
        .unwrap();
    let batch = device.create_sprite_batch();
    let rects = vec![[0., 0., 16., 16.]; 1000];
    batch
        .add_sprites(
            1000,
            SpriteColumns {
                destinations: Some(Column::Values(&rects)),
                ..Default::default()
            },
        )
        .unwrap();
    target.begin_draw();
    for _ in 0..2 {
        target.draw_sprite_batch(&batch, 0, 1000, &bitmap, Interpolation::Linear, true);
    }
    assert_eq!(batch.packed_sprites(), 1000);
    batch
        .set_sprites(
            260,
            1,
            SpriteColumns {
                colors: Some(Column::Values(&[[1., 0., 0., 0.5]])),
                transforms: Some(Column::Values(&[Matrix::translation([4., 2.])])),
                ..Default::default()
            },
        )
        .unwrap();
    target.draw_sprite_batch(&batch, 250, 25, &bitmap, Interpolation::Linear, true);
    assert_eq!(batch.packed_sprites(), 1256);
    batch.clear();
    target.end_draw(&mut gpu).unwrap();
    let frame = &gpu.frames[0];
    assert_eq!(frame.spans.len(), 1);
    assert_eq!(frame.spans[0].instances, 0..2025);
    assert_eq!(frame.quads[260].color, [1.; 4]);
    assert_eq!(frame.quads[2010].color, [0.5, 0., 0., 0.5]);
    assert_eq!(frame.quads[2010].bounds, [4., 2., 20., 18.]);
    assert_eq!(frame.quads[2010].source, [0., 0., 4., 4.]);
    assert_eq!(frame.quads[2011].color, [1.; 4]);
}

#[test]
fn static_100k_batch_reuses_all_pages_and_one_percent_update_repacks_four() {
    let (mut gpu, device, mut target) = setup();
    let bitmap = device
        .create_bitmap(
            [4, 4],
            PixelFormat::Argb8888,
            AlphaMode::Premultiplied,
            [96.; 2],
            None,
        )
        .unwrap();
    let batch = device.create_sprite_batch();
    let rects = vec![[0., 0., 1., 1.]; 100_000];
    batch
        .add_sprites(
            100_000,
            SpriteColumns {
                destinations: Some(Column::Values(&rects)),
                ..Default::default()
            },
        )
        .unwrap();
    for iteration in 0..3 {
        if iteration == 2 {
            batch
                .set_sprites(
                    0,
                    1000,
                    SpriteColumns {
                        colors: Some(Column::Values(&[[0., 1., 1., 1.]; 1000])),
                        ..Default::default()
                    },
                )
                .unwrap();
        }
        target.begin_draw();
        target.draw_sprite_batch(&batch, 0, 100_000, &bitmap, Interpolation::Nearest, true);
        target.end_draw(&mut gpu).unwrap();
        let frame = gpu.frames.pop().unwrap();
        assert_eq!(frame.spans.len(), 1);
        assert_eq!(frame.spans[0].instances, 0..100_000);
        assert_eq!(
            batch.packed_sprites(),
            if iteration == 2 { 101_024 } else { 100_000 }
        );
    }
}

#[test]
fn command_sink3_keeps_the_original_indices_and_column_version_through_mutation() {
    struct Sink(u32, usize);
    impl CommandSink for Sink {
        fn revision(&self) -> u32 {
            self.0
        }
        fn command(&mut self, cmd: &Command) -> Result<()> {
            if let Command::Sprites(batch, start, count, _, filter, clamp) = cmd {
                self.1 += 1;
                assert_eq!(
                    (*start, *count, *filter, *clamp),
                    (255, 2, Interpolation::Nearest, true)
                );
                let sprites = batch.get_sprites(*start, *count)?;
                assert_eq!(sprites[0].color, [1.; 4]);
                assert_eq!(sprites[1].color, [1., 0., 0., 1.]);
                batch.clear();
            }
            Ok(())
        }
    }
    let (mut gpu, device, mut target) = setup();
    let src = device
        .create_bitmap(
            [4, 4],
            PixelFormat::Argb8888,
            AlphaMode::Premultiplied,
            [96.; 2],
            None,
        )
        .unwrap();
    let batch = device.create_sprite_batch();
    batch
        .add_sprites(
            257,
            SpriteColumns {
                destinations: Some(Column::Values(&[[0., 0., 8., 8.]; 257])),
                ..Default::default()
            },
        )
        .unwrap();
    let recolor = |color| {
        batch
            .set_sprites(
                256,
                1,
                SpriteColumns {
                    colors: Some(Column::Values(&[color])),
                    ..Default::default()
                },
            )
            .unwrap()
    };
    recolor([1., 0., 0., 1.]);
    let list = std::rc::Rc::new(device.create_command_list());
    let dest = target.target().unwrap();
    target.set_command_target(&list).unwrap();
    target.begin_draw();
    target.draw_sprite_batch(&batch, 255, 2, &src, Interpolation::Nearest, true);
    target.end_draw(&mut gpu).unwrap();
    list.close().unwrap();
    recolor([0., 1., 0., 1.]);
    batch.clear();
    assert_eq!(
        list.stream(&mut Sink(2, 0)).unwrap_err().error,
        Error::UNSUPPORTED
    );
    let mut sink = Sink(3, 0);
    list.stream(&mut sink).unwrap();
    assert_eq!(sink.1, 1);
    target.set_target(Some(&dest));
    target.begin_draw();
    target.draw_command_list(&list);
    target.end_draw(&mut gpu).unwrap();
    assert_eq!(gpu.frames[0].quads.len(), 2);
    assert_eq!(gpu.frames[0].quads[1].color, [1., 0., 0., 1.]);
}
