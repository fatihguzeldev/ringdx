use super::{Color, Extend, Gradient, Point};

fn radial([x, y]: Point, [x0, y0, r0]: [f32; 3], [x1, y1, r1]: [f32; 3]) -> Option<f32> {
    // Intersect the sample with the moving circle. Only roots on the
    // non-negative-radius side of the cone describe visible circles.
    let (dx, dy, dr) = (x1 - x0, y1 - y0, r1 - r0);
    let (x, y) = (x - x0, y - y0);
    let a = dx * dx + dy * dy - dr * dr;
    let b = x * dx + y * dy + r0 * dr;
    let c = x * x + y * y - r0 * r0;
    if a == 0. {
        let t = c / (2. * b);
        return (t.is_finite() && r0 + t * dr >= 0.).then_some(t);
    }
    let d = b * b - a * c;
    if d < 0. {
        return None;
    }
    let root = d.sqrt();
    [(b - root) / a, (b + root) / a]
        .into_iter()
        .filter(|&t| r0 + t * dr >= 0.)
        .reduce(f32::max)
}

fn position([x, y]: Point, g: &Gradient) -> Option<f32> {
    Some(match *g {
        Gradient::Linear([x0, y0], [x1, y1]) => {
            let (dx, dy) = (x1 - x0, y1 - y0);
            let d = dx * dx + dy * dy;
            if d == 0. {
                1.
            } else {
                ((x - x0) * dx + (y - y0) * dy) / d
            }
        }
        Gradient::Radial(a, b) => return radial([x, y], a, b),
        Gradient::Sweep([cx, cy], start, end) => {
            let angle = (cy - y).atan2(x - cx).to_degrees().rem_euclid(360.);
            if end == start {
                if angle >= start { 1. } else { 0. }
            } else {
                (angle - start) / (end - start)
            }
        }
    })
}

pub(super) fn sample(p: Point, g: &Gradient, stops: &[(f32, Color)], extend: Extend) -> Color {
    let Some(t) = position(p, g) else {
        return [0.; 4];
    };
    let t = match extend {
        Extend::Pad => t.clamp(0., 1.),
        Extend::Repeat => t.rem_euclid(1.),
        Extend::Reflect => 1. - (t.rem_euclid(2.) - 1.).abs(),
        _ => return [0.; 4],
    };
    let i = stops.partition_point(|s| s.0 <= t);
    if i == 0 {
        return stops[0].1;
    }
    let (a, ca) = stops[i - 1];
    let Some(&(b, cb)) = stops.get(i) else {
        return ca;
    };
    let k = (t - a) / (b - a);
    std::array::from_fn(|i| ca[i] + k * (cb[i] - ca[i]))
}

#[test]
fn gradients_normalize_and_extend_in_their_own_coordinate_space() {
    use Gradient::*;
    let stops = [(0., [0.; 4]), (1., [1.; 4])];
    let linear = Linear([0., 0.], [1., 0.]);
    assert_eq!(
        sample([-0.25, 1.], &linear, &stops, Extend::Repeat),
        [0.75; 4]
    );
    assert_eq!(
        sample([-0.25, 1.], &linear, &stops, Extend::Reflect),
        [0.25; 4]
    );
    assert_eq!(
        sample(
            [3., 0.],
            &Radial([0., 0., 1.], [0., 0., 5.]),
            &stops,
            Extend::Pad
        ),
        [0.5; 4]
    );
    assert_eq!(
        sample([0., -1.], &Sweep([0., 0.], 0., 360.), &stops, Extend::Pad),
        [0.25; 4]
    );
}
