use super::{state::Member, *};
use crate::graphics::{self as g, programmable as p};
impl Device {
    pub(super) fn draw_raster(&self) -> Result<p::Raster> {
        let rs = |k| self.state.scalar(Member::Render(k));
        fn cmp(v: u32) -> Result<g::Compare> {
            use g::Compare::*;
            [
                Never,
                Less,
                Equal,
                LessEqual,
                Greater,
                NotEqual,
                GreaterEqual,
                Always,
            ]
            .get(v.wrapping_sub(1) as usize)
            .copied()
            .ok_or(Error::INVALID_CALL)
        }
        fn op(v: u32) -> Result<g::StencilOp> {
            use g::StencilOp::*;
            [
                Keep,
                Zero,
                Replace,
                IncrementClamp,
                DecrementClamp,
                Invert,
                IncrementWrap,
                DecrementWrap,
            ]
            .get(v.wrapping_sub(1) as usize)
            .copied()
            .ok_or(Error::INVALID_CALL)
        }
        fn factor(v: u32) -> Result<g::BlendFactor> {
            use g::BlendFactor::*;
            if v == 14 {
                return Ok(Constant);
            }
            if v == 15 {
                return Ok(InvConstant);
            }
            [
                Zero,
                One,
                SrcColor,
                InvSrcColor,
                SrcAlpha,
                InvSrcAlpha,
                DstAlpha,
                InvDstAlpha,
                DstColor,
                InvDstColor,
                SrcAlphaSat,
            ]
            .get(v.wrapping_sub(1) as usize)
            .copied()
            .ok_or(Error::NOT_AVAILABLE)
        }
        fn blendop(v: u32) -> Result<p::BlendOp> {
            use p::BlendOp::*;
            [Add, Subtract, ReverseSubtract, Min, Max]
                .get(v.wrapping_sub(1) as usize)
                .copied()
                .ok_or(Error::INVALID_CALL)
        }
        let blend = |src, dst, op| {
            Ok::<_, Error>(p::Blend {
                source: factor(rs(src))?,
                destination: factor(rs(dst))?,
                op: blendop(rs(op))?,
            })
        };
        let multisampled = self.targets[0]
            .as_ref()
            .is_some_and(|s| s.image.sample_count() != 1);
        if multisampled && rs(161) == 0 {
            return Err(Error::NOT_AVAILABLE);
        }
        Ok(p::Raster {
            fill: match rs(8) {
                1 => p::FillMode::Points,
                2 => p::FillMode::Wireframe,
                3 => p::FillMode::Solid,
                _ => return Err(Error::INVALID_CALL),
            },
            last_pixel: rs(8) != 2 || rs(16) != 0,
            cull: match rs(22) {
                1 => g::Cull::None,
                2 => g::Cull::Clockwise,
                3 => g::Cull::CounterClockwise,
                _ => return Err(Error::INVALID_CALL),
            },
            depth_test: if rs(7) != 0 {
                cmp(rs(23))?
            } else {
                g::Compare::Always
            },
            depth_write: rs(7) != 0 && rs(14) != 0,
            depth_bias: if self.version == Version::D3d8 {
                -i32::try_from(rs(47)).map_err(|_| Error::INVALID_CALL)?
            } else {
                0
            },
            stencil: if rs(52) != 0 {
                Some(g::StencilState {
                    test: cmp(rs(56))?,
                    fail: op(rs(53))?,
                    depth_fail: op(rs(54))?,
                    pass: op(rs(55))?,
                    read_mask: rs(58) as u8,
                    write_mask: rs(59) as u8,
                })
            } else {
                None
            },
            ccw_stencil: if rs(52) != 0 && rs(185) != 0 {
                Some(g::StencilState {
                    test: cmp(rs(189))?,
                    fail: op(rs(186))?,
                    depth_fail: op(rs(187))?,
                    pass: op(rs(188))?,
                    read_mask: rs(58) as u8,
                    write_mask: rs(59) as u8,
                })
            } else {
                None
            },
            blend: if rs(27) != 0 {
                let rgb = blend(19, 20, 171)?;
                let alpha = if rs(206) != 0 {
                    blend(207, 208, 209)?
                } else {
                    rgb
                };
                Some([rgb, alpha])
            } else {
                None
            },
            write_mask: [168, 190, 191, 192].map(|key| (rs(key) & 15) as u8),
            srgb_write: rs(194) != 0,
            sample_mask: if multisampled {
                rs(162) & 0xf
            } else {
                u32::MAX
            },
        })
    }
}
