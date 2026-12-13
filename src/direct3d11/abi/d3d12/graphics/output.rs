use super::*;
use crate::{
    direct3d11::abi::states::{compare, parse_blend, stencil},
    graphics::{
        StencilState,
        modern::{LineRasterization, SamplePattern, Sampling, pixel_format},
        programmable::{ConservativeRasterizationMode, FillMode, Raster},
    },
};

/// Blend state has the same wire format as D3D11_BLEND_DESC1. The rasterizer
/// omits ScissorEnable and adds ConservativeRaster at the end.
pub(super) fn output(
    raw: &[u8],
    blend: usize,
    raster: usize,
    depth: usize,
    strip: usize,
) -> Result<api::OutputState> {
    let word = |at| memory::at_u32(raw, at);
    let (blend, logic_op) = parse_blend(&raw[blend..blend + 328], true)?;
    let sampling = Sampling {
        count: word(strip + 48),
        pattern: SamplePattern::from_quality(word(strip + 52)).ok_or(Error::UNSUPPORTED)?,
    };
    let format = |code| pixel_format(code).ok_or(Error::UNSUPPORTED);
    let formats = (0..word(strip + 8))
        .map(|slot| format(word(strip + 12 + 4 * slot as usize)))
        .collect::<Result<_>>()?;
    let dsv = word(strip + 44);
    let depth_format = (dsv != 0).then(|| format(dsv)).transpose()?;
    let r = |at| word(raster + at);
    let d = |at| word(depth + at);
    let front_ccw = r(8) != 0;
    let cull = match (r(4), front_ccw) {
        (1, _) => Cull::None,
        (2, false) | (3, true) => Cull::Clockwise,
        (3, false) | (2, true) => Cull::CounterClockwise,
        _ => return Err(Error::INVALID_ARGUMENT),
    };
    let mut state = Raster {
        cull,
        logic_op,
        sample_mask: word(raster - 4),
        fill: match r(0) {
            2 => FillMode::Wireframe,
            3 => FillMode::Solid,
            _ => return Err(Error::INVALID_ARGUMENT),
        },
        conservative: match r(40) {
            0 => ConservativeRasterizationMode::Off,
            1 => ConservativeRasterizationMode::On,
            _ => return Err(Error::INVALID_ARGUMENT),
        },
        forced_sample_count: r(36),
        depth_bias: r(12) as i32,
        ..Default::default()
    };
    if d(0) != 0 {
        if depth_format.is_none() || d(4) > 1 {
            return Err(Error::INVALID_ARGUMENT);
        }
        state.depth_test = compare(d(8))?;
        state.depth_write = d(4) != 0;
    }
    if d(12) != 0 {
        if depth_format.is_none() {
            return Err(Error::INVALID_ARGUMENT);
        }
        let face = |offset| -> Result<StencilState> {
            Ok(StencilState {
                fail: stencil(d(offset))?,
                depth_fail: stencil(d(offset + 4))?,
                pass: stencil(d(offset + 8))?,
                test: compare(d(offset + 12))?,
                read_mask: raw[depth + 16],
                write_mask: raw[depth + 17],
            })
        };
        state.stencil = Some(face(if front_ccw { 36 } else { 20 })?);
        state.ccw_stencil = Some(face(if front_ccw { 20 } else { 36 })?);
    }
    let outputs = if blend.independent {
        blend.targets
    } else {
        [blend.targets[0]; 8]
    };
    for (mask, out) in state.write_mask.iter_mut().zip(&outputs) {
        *mask = out.write_mask;
    }
    Ok(api::OutputState {
        strip_cut: match word(strip) {
            0 => None,
            1 => Some(IndexWidth::U16),
            2 => Some(IndexWidth::U32),
            _ => return Err(Error::INVALID_ARGUMENT),
        },
        formats,
        depth: depth_format,
        sampling,
        raster: state,
        outputs,
        alpha_to_coverage: blend.alpha_to_coverage,
        bias_clamp: f32::from_bits(r(16)),
        bias_slope: f32::from_bits(r(20)),
        depth_clip: r(24) != 0,
        front_ccw,
        lines: if r(28) != 0 {
            LineRasterization::Quadrilateral
        } else if r(32) != 0 {
            LineRasterization::Antialiased
        } else {
            LineRasterization::Aliased
        },
    })
}

#[test]
fn pso_keeps_per_target_blending_depth_faces_and_sample_mask() {
    use crate::graphics::{Compare, PixelFormat, StencilOp};
    for (blend, raster, depth, strip) in [(64, 396, 440, 500), (120, 452, 496, 568)] {
        let mut raw = [0u8; 656];
        for (at, value) in [
            (blend, 1u32),
            (blend + 4, 1),
            (blend + 8, 1),
            (blend + 16, 5),
            (blend + 20, 6),
            (blend + 24, 1),
            (blend + 28, 2),
            (blend + 32, 1),
            (blend + 36, 1),
            (blend + 44, 15),
            (blend + 84, 7),
            (raster - 4, 5),
            (raster, 3),
            (raster + 4, 1),
            (raster + 8, 1),
            (raster + 24, 1),
            (depth, 1),
            (depth + 4, 1),
            (depth + 8, 4),
            (depth + 12, 1),
            (depth + 16, 0xfabc),
            (depth + 20, 1),
            (depth + 24, 1),
            (depth + 28, 3),
            (depth + 32, 8),
            (depth + 36, 1),
            (depth + 40, 1),
            (depth + 44, 2),
            (depth + 48, 8),
            (strip + 8, 2),
            (strip + 12, 28),
            (strip + 16, 87),
            (strip + 44, 45),
            (strip + 48, 4),
            (strip + 52, u32::MAX - 1),
        ] {
            raw[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
        let s = output(&raw, blend, raster, depth, strip).unwrap();
        assert_eq!(s.strip_cut, None);
        assert_eq!(s.sampling.pattern, SamplePattern::Center);
        for (mode, expected) in [(1u32, IndexWidth::U16), (2, IndexWidth::U32)] {
            raw[strip..strip + 4].copy_from_slice(&mode.to_le_bytes());
            assert_eq!(
                output(&raw, blend, raster, depth, strip).unwrap().strip_cut,
                Some(expected)
            );
        }
        raw[strip..strip + 4].copy_from_slice(&3u32.to_le_bytes());
        assert!(matches!(
            output(&raw, blend, raster, depth, strip),
            Err(Error::INVALID_ARGUMENT)
        ));
        assert_eq!(s.formats, [PixelFormat::Abgr8888, PixelFormat::Argb8888]);
        assert_eq!(s.depth, Some(PixelFormat::Z24S8));
        assert!(
            s.alpha_to_coverage && s.outputs[0].blend.is_some() && s.outputs[1].blend.is_none()
        );
        assert_eq!(s.outputs[1].write_mask, 7);
        assert_eq!((s.sampling.count, s.raster.sample_mask), (4, 5));
        assert_eq!(s.raster.depth_test, Compare::LessEqual);
        let cw = s.raster.stencil.unwrap();
        assert_eq!(
            (cw.read_mask, cw.write_mask, cw.pass),
            (0xbc, 0xfa, StencilOp::Zero)
        );
        assert_eq!(s.raster.ccw_stencil.unwrap().pass, StencilOp::Replace);
    }
}
