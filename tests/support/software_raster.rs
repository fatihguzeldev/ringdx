#[derive(Clone, Copy)]
pub struct Case {
    pub vertices: [[f32; 4]; 3],
    pub viewport: [f32; 4],
    pub pixel: [i32; 2],
    pub samples: u32,
    pub depth_clip: bool,
}

impl Case {
    pub fn half_quad(samples: u32) -> Self {
        Self {
            vertices: [[-1., 1., 0.5, 1.], [1., 1., 0.5, 1.], [-1., -1., 0.5, 1.]],
            viewport: [0., 0., 1., 1.],
            pixel: [0, 0],
            samples,
            depth_clip: true,
        }
    }

    pub fn other_half(samples: u32) -> Self {
        Self {
            vertices: [[1., -1., 0.5, 1.], [-1., -1., 0.5, 1.], [1., 1., 0.5, 1.]],
            ..Self::half_quad(samples)
        }
    }
}

fn clip(vertices: [[f32; 4]; 3], depth_clip: bool) -> Vec<[f64; 4]> {
    if !vertices.iter().flatten().all(|value| value.is_finite()) {
        return Vec::new();
    }
    let mut polygon = vertices.map(|vertex| vertex.map(f64::from)).to_vec();
    for plane in 0..if depth_clip { 6 } else { 4 } {
        let distance = |[x, y, z, w]: [f64; 4]| match plane {
            0 => w + x,
            1 => w - x,
            2 => w + y,
            3 => w - y,
            4 => z,
            _ => w - z,
        };
        let mut clipped = Vec::new();
        for (i, &current) in polygon.iter().enumerate() {
            let previous = polygon[(i + polygon.len() - 1) % polygon.len()];
            let before = distance(previous);
            let after = distance(current);
            if (before < 0. && after > 0.) || (before > 0. && after < 0.) {
                let t = before / (before - after);
                clipped.push(std::array::from_fn(|lane| {
                    previous[lane] + (current[lane] - previous[lane]) * t
                }));
            }
            if after >= 0. {
                clipped.push(current);
            }
        }
        polygon = clipped;
    }
    polygon.retain(|vertex| vertex[3] > 0.);
    polygon
}

fn project([x, y, _, w]: [f64; 4], viewport: [f32; 4]) -> [i64; 2] {
    let [left, top, width, height] = viewport.map(f64::from);
    [
        ((left + (1. + x / w) * width * 0.5) * 256.).round_ties_even() as i64,
        ((top + (1. - y / w) * height * 0.5) * 256.).round_ties_even() as i64,
    ]
}

fn edge([ax, ay]: [i64; 2], [bx, by]: [i64; 2], [px, py]: [i64; 2]) -> i64 {
    (bx - ax) * (py - ay) - (by - ay) * (px - ax)
}

pub fn coverage(case: Case) -> u32 {
    let offsets: &[[i64; 2]] = match case.samples {
        1 => &[[0, 0]],
        4 => &[[-2, -6], [6, -2], [-6, 2], [2, 6]],
        8 => &[
            [1, -3],
            [-1, 3],
            [5, 1],
            [-3, -5],
            [-5, 5],
            [-7, -1],
            [3, 7],
            [7, -7],
        ],
        _ => panic!("invalid sample count"),
    };
    let [px, py] = case.pixel.map(i64::from);
    let polygon: Vec<_> = clip(case.vertices, case.depth_clip)
        .into_iter()
        .map(|vertex| project(vertex, case.viewport))
        .collect();
    let mut mask = 0;
    for sides in polygon.get(1..).unwrap_or_default().windows(2) {
        let a = polygon[0];
        let mut b = sides[0];
        let mut c = sides[1];
        let area = edge(a, b, c);
        if area == 0 {
            continue;
        }
        if area < 0 {
            std::mem::swap(&mut b, &mut c);
        }
        for (index, [dx, dy]) in offsets.iter().enumerate() {
            let at = [px * 256 + 128 + dx * 16, py * 256 + 128 + dy * 16];
            if [(a, b), (b, c), (c, a)].iter().all(|&(start, end)| {
                let value = edge(start, end, at);
                value > 0
                    || value == 0 && (end[1] < start[1] || end[1] == start[1] && end[0] > start[0])
            }) {
                mask |= 1 << index;
            }
        }
    }
    mask
}
