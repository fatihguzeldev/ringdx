use ringdx::{
    direct3d::{Device, Version as D3dVersion},
    directdraw::{
        Blit, Clipper, CooperativeLevel, DirectDraw, RasterOp, Rect, SurfaceDesc, Version,
    },
    graphics::PixelFormat,
};
use std::{hint::black_box, time::Instant};

const WARMUP: usize = 5;
const SAMPLES: usize = 40;

// Output the elapsed time of each complete batch. Setup, validation and
// printing happen outside the timed interval.
fn sample(name: &str, operations: usize, mut batch: impl FnMut() -> u128) {
    for _ in 0..WARMUP {
        black_box(batch());
    }
    for sample in 0..SAMPLES {
        let nanos = batch();
        println!("{name},{sample},{operations},{nanos}");
    }
}

fn factory(v: Version) -> DirectDraw {
    let dd = DirectDraw::new(v);
    dd.set_cooperative_level(CooperativeLevel::Normal { window: None })
        .unwrap();
    dd
}

fn queries() {
    let dd = factory(Version::V2);
    const N: usize = 100_000;
    sample("dd2_get_display_mode", N, || {
        let start = Instant::now();
        for _ in 0..N {
            black_box(black_box(&dd).display_mode());
        }
        start.elapsed().as_nanos()
    });
    let caps = 0x1000u32.to_le_bytes(); // DDSCAPS_TEXTURE
    let (mut total, mut free) = (0, 0);
    sample("dd2_get_available_vid_mem", N, || {
        let start = Instant::now();
        for _ in 0..N {
            black_box(&dd)
                .get_available_vid_mem(black_box(&caps), Some(&mut total), Some(&mut free))
                .unwrap();
            black_box((total, free));
        }
        let n = start.elapsed().as_nanos();
        assert_eq!((total, free), (256 << 20, 256 << 20));
        n
    });
    let sys = dd
        .create_surface(SurfaceDesc {
            system_memory: true,
            ..SurfaceDesc::offscreen(16, 16, PixelFormat::Rgb565)
        })
        .unwrap();
    sample("dd2_page_lock_unlock_pair", N, || {
        let start = Instant::now();
        for _ in 0..N {
            black_box(&sys).page_lock().unwrap();
            black_box(&sys).page_unlock().unwrap();
        }
        start.elapsed().as_nanos()
    });
}

fn restore(count: usize) {
    let dd = factory(Version::V4);
    let surfaces: Vec<_> = (0..count)
        .map(|_| {
            dd.create_surface(SurfaceDesc::offscreen(16, 16, PixelFormat::Rgb565))
                .unwrap()
        })
        .collect();
    let label = format!("dd4_restore_all_{count}x16x16_rgb565");
    sample(&label, 1, || {
        for surface in &surfaces {
            surface.lose();
        }
        let start = Instant::now();
        black_box(&dd).restore_all_surfaces().unwrap();
        let elapsed = start.elapsed().as_nanos();
        assert!(surfaces.iter().all(|s| !s.is_lost()));
        elapsed
    });
}

fn small_blits() {
    let dd = factory(Version::V1);
    let sprite = dd
        .create_surface(SurfaceDesc::offscreen(8, 8, PixelFormat::Rgb565))
        .unwrap();
    let dest = dd
        .create_surface(SurfaceDesc::offscreen(64, 64, PixelFormat::Rgb565))
        .unwrap();
    sprite
        .blt(
            None,
            None,
            None,
            Blit {
                op: RasterOp::Fill(0x1234),
                ..Blit::default()
            },
        )
        .unwrap();
    let clipper = Clipper::new();
    clipper
        .set_clip_list(Some(&[Rect::new(4, 4, 60, 60)]))
        .unwrap();
    dest.set_clipper(Some(clipper));
    const N: usize = 10_000;
    sample("dd1_clipped_blt_8x8_rgb565", N, || {
        let start = Instant::now();
        for i in 0..N {
            let x = (i % 57) as i32;
            let y = ((i / 57) % 57) as i32;
            dest.blt(
                Some(Rect::new(x, y, x + 8, y + 8)),
                Some(&sprite),
                None,
                Blit::default(),
            )
            .unwrap();
        }
        let elapsed = start.elapsed().as_nanos();
        dest.read_image()
            .unwrap()
            .try_read(|bytes| {
                assert_eq!(&bytes[..2], &[0, 0]);
                let i = 32 * 128 + 32 * 2;
                assert_eq!(&bytes[i..i + 2], &0x1234u16.to_le_bytes());
            })
            .unwrap();
        elapsed
    });
}

fn state_blocks() {
    let dd = factory(Version::V7);
    let target = dd
        .create_surface(SurfaceDesc::render_target(64, 64, PixelFormat::Argb8888))
        .unwrap();
    let mut device = Device::new(D3dVersion::V7, target).unwrap();
    let blocks = [1, 2].map(|cull| {
        device.begin_state_block().unwrap();
        device.set_render_state(22, cull).unwrap();
        device.end_state_block().unwrap()
    });
    const N: usize = 4_000;
    sample("d3d7_apply_one_state_block", N, || {
        let start = Instant::now();
        for i in 0..N {
            device.apply_state_block(black_box(blocks[i % 2])).unwrap();
        }
        let elapsed = start.elapsed().as_nanos();
        assert_eq!(device.render_state(22).unwrap(), 2);
        elapsed
    });
}

fn main() {
    // Cargo invokes a custom harness with --bench only for a benchmark run.
    if !std::env::args().any(|arg| arg == "--bench") {
        return;
    }
    println!("workload,sample,operations_per_batch,batch_ns");
    queries();
    for count in [1, 32, 512] {
        restore(count);
    }
    small_blits();
    state_blocks();
}
