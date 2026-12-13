//! Internal wire format consumed only by filters.wgsl. Every record starts with
//! its opcode and end index so variable-length curves do not require padding.
use crate::graphics::RenderError;
use crate::graphics::overlay::{Curve, Filter, FilterPass};

pub(super) fn pack(pass: &FilterPass) -> Result<Vec<f32>, RenderError> {
    let mut out = Vec::with_capacity(32);
    out.extend(pass.origin);
    out.extend(pass.opaque.map(flag));
    out.extend(pass.inputs.into_iter().flatten());
    out.extend(pass.input_pixels.into_iter().flatten().map(|n| n as f32));
    for stage in &pass.stages {
        // End offsets are encoded as floats. Reject enlarged records before
        // serializing another (potentially multi-megabyte) transfer table.
        if out.len() > 1 << 23 {
            return Err(RenderError::OutOfMemory);
        }
        let start = out.len();
        out.extend([0., 0.]);
        let opcode = match stage {
            Filter::LookupTable3D { premultiplied, .. } => {
                out.push(flag(*premultiplied));
                17
            }
            Filter::Opacity(v) => {
                out.push(*v);
                1
            }
            Filter::Saturation(v) => {
                out.push(*v);
                2
            }
            Filter::Premultiply => 3,
            Filter::Unpremultiply => 4,
            Filter::ColorMatrix {
                rows,
                premultiplied,
                clamp,
            } => {
                out.extend([flag(*premultiplied), flag(*clamp)]);
                out.extend(rows);
                5
            }
            Filter::Transfer { channels, clamp } => {
                out.push(flag(*clamp));
                for channel in channels.iter() {
                    match channel {
                        Curve::Identity => out.push(0.),
                        Curve::Affine { slope, offset } => out.extend([1., *slope, *offset]),
                        Curve::Gamma {
                            amplitude,
                            exponent,
                            offset,
                        } => out.extend([2., *amplitude, *exponent, *offset]),
                        Curve::Table { values, discrete } => {
                            out.extend([3. + flag(*discrete), values.len() as f32]);
                            out.extend(values.iter());
                        }
                    }
                }
                6
            }
            Filter::ColorCube {
                table,
                edge,
                premultiplied,
            } => {
                out.extend([flag(*premultiplied), *edge as f32]);
                out.extend(table.iter().flatten());
                7
            }
            Filter::Arithmetic {
                coefficients,
                clamp,
            } => {
                out.extend(coefficients);
                out.push(flag(*clamp));
                8
            }
            Filter::Blend(mode) => {
                out.push(*mode as f32);
                9
            }
            Filter::Composite(mode) => {
                out.push(*mode as f32);
                10
            }
            Filter::Affine {
                inverse,
                interpolation,
                hard_edges,
                sharpness,
            } => {
                out.extend(inverse);
                out.extend([*interpolation as f32, flag(*hard_edges), *sharpness]);
                11
            }
            Filter::Border(modes) => {
                out.extend(modes.map(|v| v as f32));
                12
            }
            Filter::Tile(rect) => {
                out.extend(rect);
                13
            }
            Filter::Crop(rect) => {
                out.extend(rect);
                14
            }
            Filter::Gaussian {
                axis,
                weights,
                hard_edges,
                tint,
            } => {
                out.extend([*axis as f32, flag(*hard_edges), flag(tint.is_some())]);
                out.extend(tint.unwrap_or_default());
                out.extend(weights.iter());
                15
            }
            Filter::Convolve {
                size,
                step,
                offset,
                kernel,
                divisor,
                bias,
                interpolation,
                preserve_alpha,
                hard_edges,
                clamp,
            } => {
                out.extend(size.map(|v| v as f32));
                out.extend(step);
                out.extend(offset);
                out.extend([
                    *divisor,
                    *bias,
                    *interpolation as f32,
                    flag(*preserve_alpha),
                    flag(*hard_edges),
                    flag(*clamp),
                ]);
                out.extend(kernel.iter());
                16
            }
        };
        out[start] = opcode as f32;
        out[start + 1] = out.len() as f32;
    }
    Ok(out)
}
fn flag(value: bool) -> f32 {
    u8::from(value) as f32
}
