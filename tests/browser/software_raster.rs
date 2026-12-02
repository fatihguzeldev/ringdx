#[path = "../support/software_raster.rs"]
mod software_raster_fixture;

#[wasm_bindgen]
pub fn software_raster_cases() -> js_sys::Uint32Array {
    use software_raster_fixture::{Case, coverage};
    let mut words = Vec::new();
    let mut append = |case: Case| {
        words.extend(case.vertices.into_iter().flatten().map(f32::to_bits));
        words.extend(case.viewport.map(f32::to_bits));
        words.extend(case.pixel.map(|axis| axis as u32));
        words.extend([case.samples, u32::from(case.depth_clip)]);
        words.extend([coverage(case), 0, 0, 0]);
    };
    for samples in [1, 4, 8] {
        let first = Case::half_quad(samples);
        let second = Case::other_half(samples);
        append(first);
        append(second);
        append(Case {
            vertices: [first.vertices[0]; 3],
            ..first
        });
        append(Case {
            vertices: [first.vertices[0], first.vertices[2], first.vertices[1]],
            ..first
        });
        append(Case {
            viewport: [-16384., -8192., 32768., 16384.],
            pixel: [-1, -1],
            ..first
        });
        append(Case {
            viewport: [-16384., -8192., 32768., 16384.],
            pixel: [0, 0],
            ..second
        });
        append(Case {
            vertices: [[-1., 1., -1., 1.], [1., 1., 1., 1.], [-1., -1., 1., 1.]],
            viewport: [0., 0., 2., 2.],
            ..first
        });
        append(Case {
            vertices: [[-2., 2., 0., 1.], [3., 0., 2., 2.], [-0.5, -2., 2., 1.]],
            viewport: [0., 0., 2., 2.],
            ..first
        });
        append(Case {
            vertices: [[-2., 2., 0., 1.], [3., 0., 2., 2.], [-0.5, -2., 2., 1.]],
            viewport: [0., 0., 2., 2.],
            depth_clip: false,
            ..first
        });
        append(Case {
            vertices: [[-1., 1., 0., -1.], [2., 0., 0.5, 1.], [-1., -1., 0.5, 1.]],
            viewport: [0., 0., 4., 4.],
            pixel: [1, 2],
            ..first
        });
        for dy in [-3, -1, 0, 1, 3] {
            for dx in -6..6 {
                let viewport = [dx as f32 / 256., dy as f32 / 256., 1., 1.];
                append(Case { viewport, ..first });
                append(Case { viewport, ..second });
            }
        }
    }
    js_sys::Uint32Array::from(words.as_slice())
}
