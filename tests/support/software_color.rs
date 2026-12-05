use ringdx::graphics::{
    BlendFactor,
    programmable::{Blend, BlendOp},
};

#[derive(Clone, Copy)]
pub enum Format {
    Float32,
    Float16,
    Unorm,
    Snorm,
    Srgb,
    Uint,
    Sint,
    Ufloat,
}

pub type Color = [u32; 4];
pub type Samples = [Color; 8];

#[derive(Clone, Copy)]
pub struct Operation {
    pub colors: Samples,
    pub mask: u32,
    pub per_sample: bool,
    pub channels: u32,
    pub blend: Option<[Blend; 2]>,
    pub constant: [f32; 4],
    pub depth_test: bool,
}

#[derive(Clone, Copy)]
pub struct Case {
    pub initial: Samples,
    pub format: Format,
    pub widths: [u32; 4],
    pub operations: [Operation; 2],
}

fn max_bits(width: u32) -> u32 {
    u32::MAX >> (32 - width)
}

fn unorm(value: f32, max: u32) -> u32 {
    (f64::from(value.clamp(0., 1.)) * f64::from(max)).round_ties_even() as u32
}

fn signed(bits: u32, width: u32) -> i32 {
    let midpoint = 1i64 << (width - 1);
    let unsigned = i64::from(bits & max_bits(width));
    ((unsigned ^ midpoint) - midpoint) as i32
}

fn half_toward_zero(value: f32) -> u32 {
    let rounded = half::f16::from_f32(value);
    let magnitude = u32::from(rounded.to_bits() & 0x7fff);
    let sign = (value.to_bits() >> 16) & 0x8000;
    let magnitude = if value.is_nan() {
        0x7e00
    } else if value.is_finite() && rounded.to_f32().abs() > value.abs() {
        magnitude - 1
    } else {
        magnitude
    };
    sign | magnitude
}

fn encode_ufloat(value: f32, width: u32) -> u32 {
    let significand_bits = width - 5;
    let infinity = 31 << significand_bits;
    if value.is_nan() {
        return infinity | (1 << (significand_bits - 1));
    }
    if value <= 0. {
        return 0;
    }
    if value.is_infinite() {
        return infinity;
    }
    let value = f64::from(value);
    let exponent = value.log2().floor() as i32;
    if exponent > 15 {
        return infinity - 1;
    }
    let step = 2f64.powi(exponent.max(-14) - significand_bits as i32);
    let bias = ((exponent + 14).max(0) as u32) << significand_bits;
    (bias + (value / step).round_ties_even() as u32).min(infinity - 1)
}

fn decode(format: Format, value: u32, width: u32, lane: usize) -> f32 {
    if width == 0 {
        return if lane == 3 { 1. } else { 0. };
    }
    match format {
        Format::Float32 => f32::from_bits(value),
        Format::Float16 => half::f16::from_bits(value as u16).to_f32(),
        Format::Ufloat => half::f16::from_bits((value << (15 - width)) as u16).to_f32(),
        Format::Snorm => {
            let max = max_bits(width - 1) as i32;
            signed(value, width).max(-max) as f32 / max as f32
        }
        Format::Srgb if lane < 3 => {
            let v = value as f32 / max_bits(width) as f32;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        }
        _ => value as f32 / max_bits(width) as f32,
    }
}

fn encode(format: Format, value: u32, width: u32, lane: usize) -> u32 {
    let float = f32::from_bits(value);
    let maximum = max_bits(width);
    match format {
        Format::Float32 => value,
        Format::Float16 => half_toward_zero(float),
        Format::Ufloat => encode_ufloat(float, width),
        Format::Uint => value.min(maximum),
        Format::Sint => {
            let max = (maximum >> 1) as i32;
            ((value as i32).clamp(-max - 1, max) as u32) & maximum
        }
        Format::Snorm => {
            let magnitude = unorm(float.abs(), maximum >> 1);
            let signed = if float.is_sign_negative() {
                0u32.wrapping_sub(magnitude)
            } else {
                magnitude
            };
            signed & maximum
        }
        Format::Srgb if lane < 3 => {
            let encoded = if float <= 0.0031308 {
                float * 12.92
            } else {
                1.055 * float.powf(1. / 2.4) - 0.055
            };
            unorm(encoded, maximum)
        }
        _ => unorm(float, maximum),
    }
}

fn clamp_input(format: Format, value: f32) -> f32 {
    match format {
        Format::Unorm | Format::Srgb => value.clamp(0., 1.),
        Format::Snorm => value.clamp(-1., 1.),
        Format::Ufloat if value < 0. => 0.,
        _ => value,
    }
}

fn factor(f: BlendFactor, lane: usize, src: [f32; 4], dest: [f32; 4], constant: [f32; 4]) -> f32 {
    use BlendFactor::*;
    match f {
        Zero => 0.,
        One => 1.,
        SrcColor => src[lane],
        InvSrcColor => 1. - src[lane],
        SrcAlpha => src[3],
        InvSrcAlpha => 1. - src[3],
        DstAlpha => dest[3],
        InvDstAlpha => 1. - dest[3],
        DstColor => dest[lane],
        InvDstColor => 1. - dest[lane],
        SrcAlphaSat if lane == 3 => 1.,
        SrcAlphaSat => src[3].min(1. - dest[3]),
        Constant => constant[lane],
        InvConstant => 1. - constant[lane],
        Src1Color | InvSrc1Color | Src1Alpha | InvSrc1Alpha => {
            unreachable!("the color oracle takes one source color")
        }
    }
}

fn blend_color(
    format: Format,
    widths: [u32; 4],
    before: Color,
    raw: Color,
    [rgb, alpha]: [Blend; 2],
    constant: [f32; 4],
) -> Color {
    let src = raw.map(|value| clamp_input(format, f32::from_bits(value)));
    let dest = std::array::from_fn(|lane| decode(format, before[lane], widths[lane], lane));
    let constant = constant.map(|value| clamp_input(format, value));
    std::array::from_fn(|lane| {
        let equation = if lane == 3 { alpha } else { rgb };
        let x = src[lane];
        let y = dest[lane];
        match equation.op {
            BlendOp::Min | BlendOp::Max if x == 0. && y == 0. => {
                if equation.op == BlendOp::Min {
                    x.to_bits() | y.to_bits()
                } else {
                    x.to_bits() & y.to_bits()
                }
            }
            BlendOp::Min => x.min(y).to_bits(),
            BlendOp::Max => x.max(y).to_bits(),
            op => {
                let source = x * factor(equation.source, lane, src, dest, constant);
                let target = y * factor(equation.destination, lane, src, dest, constant);
                let value = match op {
                    BlendOp::Add => source + target,
                    BlendOp::Subtract => source - target,
                    BlendOp::ReverseSubtract => target - source,
                    _ => unreachable!(),
                };
                if value.is_nan() {
                    0x7fc0_0000
                } else {
                    value.to_bits()
                }
            }
        }
    })
}

pub fn merge(case: Case) -> Samples {
    let mut samples = case.initial;
    for operation in case.operations {
        let mask = operation.mask & if operation.depth_test { 0xaa } else { 0xff };
        for (sample, dest) in samples.iter_mut().enumerate() {
            if mask & (1 << sample) == 0 {
                continue;
            }
            let src = operation.colors[if operation.per_sample { sample } else { 0 }];
            let src = if let Some(blend) = operation.blend {
                blend_color(
                    case.format,
                    case.widths,
                    *dest,
                    src,
                    blend,
                    operation.constant,
                )
            } else {
                src
            };
            for lane in 0..4 {
                if operation.channels & (1 << lane) != 0 && case.widths[lane] != 0 {
                    dest[lane] = encode(case.format, src[lane], case.widths[lane], lane);
                }
            }
        }
    }
    samples
}

pub fn cases() -> Vec<Case> {
    use BlendFactor as F;
    let binary = |source, destination, op| Blend {
        source,
        destination,
        op,
    };
    let add = binary(F::One, F::One, BlendOp::Add);
    let over = binary(F::SrcAlpha, F::InvSrcAlpha, BlendOp::Add);
    let independently = [over, add];
    let src = [0.25f32, 0.5, 0.75, 0.5].map(f32::to_bits);
    let copy = Operation {
        colors: [src; 8],
        mask: 0xaa,
        per_sample: false,
        channels: 5,
        blend: None,
        constant: [0.5; 4],
        depth_test: false,
    };
    let blend = Operation {
        colors: std::array::from_fn(|sample| {
            [sample as f32 / 8., 0.25, 0.75, 0.5].map(f32::to_bits)
        }),
        mask: 0xff,
        per_sample: true,
        channels: 15,
        blend: Some(independently),
        depth_test: true,
        ..copy
    };
    let base = Case {
        initial: [[32, 64, 96, 128]; 8],
        format: Format::Unorm,
        widths: [8; 4],
        operations: [copy, blend],
    };
    let mut cases = vec![
        base,
        Case {
            operations: [blend, copy],
            ..base
        },
        Case {
            format: Format::Srgb,
            initial: [[128; 4]; 8],
            operations: [copy, blend],
            ..base
        },
        Case {
            widths: [10, 10, 10, 2],
            initial: [[32, 64, 96, 2]; 8],
            ..base
        },
        Case {
            widths: [16, 0, 0, 0],
            operations: [
                Operation {
                    mask: 0xff,
                    channels: 15,
                    blend: Some([binary(F::DstAlpha, F::Zero, BlendOp::Add); 2]),
                    ..copy
                },
                Operation { mask: 0, ..copy },
            ],
            ..base
        },
    ];
    for (format, widths, values) in [
        (
            Format::Float32,
            [32; 4],
            [(-0.0f32).to_bits(), 0x7fc0_1234, f32::INFINITY.to_bits(), 0],
        ),
        (
            Format::Float16,
            [16; 4],
            [1.0007f32, 70000., -0.0, -0.0000001].map(f32::to_bits),
        ),
        (
            Format::Snorm,
            [8; 4],
            [-1.5f32, 0.5, -0.5, -1.].map(f32::to_bits),
        ),
        (
            Format::Snorm,
            [16; 4],
            [-1.5f32, 0.5, -0.5, -1.].map(f32::to_bits),
        ),
        (Format::Uint, [10, 10, 10, 2], [u32::MAX, 333, 1024, 7]),
        (
            Format::Sint,
            [8, 16, 32, 8],
            [(-256i32) as u32, 50000, i32::MIN as u32, 127],
        ),
        (
            Format::Ufloat,
            [11, 11, 10, 0],
            [0.75f32, 1.0078125, -1., 1.].map(f32::to_bits),
        ),
    ] {
        cases.push(Case {
            format,
            widths,
            operations: [
                Operation {
                    colors: [values; 8],
                    mask: 0xff,
                    channels: 15,
                    ..copy
                },
                Operation { mask: 0, ..copy },
            ],
            ..base
        });
    }
    for (format, widths, dest) in [
        (Format::Float16, [16; 4], [0x3800, 0x3c00, 0x0001, 0x3c00]),
        (Format::Snorm, [8; 4], [0x80, 0x81, 0x7f, 0x7f]),
        (Format::Ufloat, [11, 11, 10, 0], [0x380, 0x3c0, 0x1e0, 0]),
    ] {
        cases.push(Case {
            format,
            widths,
            initial: [dest; 8],
            operations: [blend, Operation { mask: 0, ..copy }],
        });
    }
    for factor in [
        F::Zero,
        F::One,
        F::SrcColor,
        F::InvSrcColor,
        F::SrcAlpha,
        F::InvSrcAlpha,
        F::DstAlpha,
        F::InvDstAlpha,
        F::DstColor,
        F::InvDstColor,
        F::SrcAlphaSat,
        F::Constant,
        F::InvConstant,
    ] {
        for op in [
            BlendOp::Add,
            BlendOp::Subtract,
            BlendOp::ReverseSubtract,
            BlendOp::Min,
            BlendOp::Max,
        ] {
            let equation = binary(factor, F::InvConstant, op);
            cases.push(Case {
                format: Format::Float32,
                widths: [32; 4],
                initial: [[0.5f32, 0.75, 0.25, 0.5].map(f32::to_bits); 8],
                operations: [
                    Operation {
                        blend: Some([equation, add]),
                        constant: [0.25, 0.5, 0.75, 0.5],
                        ..blend
                    },
                    Operation { mask: 0, ..copy },
                ],
            });
        }
    }
    for op in [BlendOp::Add, BlendOp::Min, BlendOp::Max] {
        let equation = binary(F::Zero, F::One, op);
        cases.push(Case {
            format: Format::Float32,
            widths: [32; 4],
            initial: [[0.0f32, 0.75, -0.0, 0.5].map(f32::to_bits); 8],
            operations: [
                Operation {
                    colors: [[-0.0f32, f32::NAN, 0.0, 0.5].map(f32::to_bits); 8],
                    blend: Some([equation, add]),
                    ..blend
                },
                Operation { mask: 0, ..copy },
            ],
        });
    }
    cases
}
