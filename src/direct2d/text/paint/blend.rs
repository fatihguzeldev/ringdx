//! Compositing of two premultiplied colors in a COLR isolation group.
use super::{Color, CompositeMode as M};

fn rgb(c: Color) -> [f32; 3] {
    if c[3] == 0. {
        return [0.; 3];
    }
    [c[0] / c[3], c[1] / c[3], c[2] / c[3]]
}
fn lum([r, g, b]: [f32; 3]) -> f32 {
    0.3 * r + 0.59 * g + 0.11 * b
}
fn range([r, g, b]: [f32; 3]) -> [f32; 2] {
    [r.min(g).min(b), r.max(g).max(b)]
}
fn sat(c: [f32; 3]) -> f32 {
    let [l, h] = range(c);
    h - l
}
fn with_sat(c: [f32; 3], s: f32) -> [f32; 3] {
    let [l, h] = range(c);
    if h == l {
        return [0.; 3];
    }
    c.map(|v| (v - l) * s / (h - l))
}
fn with_lum(c: [f32; 3], l: f32) -> [f32; 3] {
    let delta = l - lum(c);
    let c = c.map(|v| v + delta);
    let [lo, hi] = range(c);
    if lo < 0. {
        c.map(|v| l + (v - l) * l / (l - lo))
    } else if hi > 1. {
        c.map(|v| l + (v - l) * (1. - l) / (hi - l))
    } else {
        c
    }
}
fn hard(s: f32, d: f32) -> f32 {
    if s < 0.5 {
        2. * s * d
    } else {
        1. - 2. * (1. - s) * (1. - d)
    }
}
fn blend(mode: M, s: [f32; 3], d: [f32; 3]) -> [f32; 3] {
    match mode {
        M::HslHue => with_lum(with_sat(s, sat(d)), lum(d)),
        M::HslColor => with_lum(s, lum(d)),
        M::HslSaturation => with_lum(with_sat(d, sat(s)), lum(d)),
        M::HslLuminosity => with_lum(d, lum(s)),
        _ => std::array::from_fn(|i| {
            let (s, d) = (s[i], d[i]);
            match mode {
                M::Multiply => s * d,
                M::Screen => s + d - s * d,
                M::Overlay => hard(d, s),
                M::Darken => s.min(d),
                M::Lighten => s.max(d),
                M::ColorDodge if d == 0. => 0.,
                M::ColorDodge if s == 1. => 1.,
                M::ColorDodge => (d / (1. - s)).min(1.),
                M::ColorBurn if d == 1. => 1.,
                M::ColorBurn if s == 0. => 0.,
                M::ColorBurn => 1. - ((1. - d) / s).min(1.),
                M::HardLight => hard(s, d),
                M::SoftLight if s <= 0.5 => d - (1. - 2. * s) * d * (1. - d),
                M::SoftLight => {
                    let f = if d <= 0.25 {
                        ((16. * d - 12.) * d + 4.) * d
                    } else {
                        d.sqrt()
                    };
                    d + (2. * s - 1.) * (f - d)
                }
                M::Difference => (s - d).abs(),
                M::Exclusion => s + d - 2. * s * d,
                _ => unreachable!("only separable blend modes"),
            }
        }),
    }
}
pub(super) fn composite(mode: M, s: Color, d: Color) -> Color {
    let (a, b) = (s[3], d[3]);
    let (fs, fd) = match mode {
        M::Clear => return [0.; 4],
        M::Src => return s,
        M::Dest => return d,
        M::SrcOver => (1., 1. - a),
        M::DestOver => (1. - b, 1.),
        M::SrcIn => (b, 0.),
        M::DestIn => (0., a),
        M::SrcOut => (1. - b, 0.),
        M::DestOut => (0., 1. - a),
        M::SrcAtop => (b, 1. - a),
        M::DestAtop => (1. - b, a),
        M::Xor => (1. - b, 1. - a),
        M::Plus => return std::array::from_fn(|i| (s[i] + d[i]).min(1.)),
        _ => {
            let mixed = blend(mode, rgb(s), rgb(d));
            return std::array::from_fn(|i| {
                if i == 3 {
                    a + b - a * b
                } else {
                    (1. - b) * s[i] + (1. - a) * d[i] + a * b * mixed[i]
                }
            });
        }
    };
    std::array::from_fn(|i| fs * s[i] + fd * d[i])
}

#[test]
fn layers_apply_alpha_once_and_keep_black_transparent() {
    let red = [0.5, 0., 0., 0.5];
    let blue = [0., 0., 1., 1.];
    assert_eq!(composite(M::SrcOver, red, blue), [0.5, 0., 0.5, 1.]);
    assert_eq!(composite(M::Multiply, red, blue), [0., 0., 0.5, 1.]);
    assert_eq!(composite(M::SrcOut, red, blue), [0.; 4]);
    for mode in 0..=27 {
        assert_eq!(composite(M::new(mode), [0.; 4], [0.; 4]), [0.; 4]);
    }
}
