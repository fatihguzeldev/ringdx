use super::tokens::Op;
use super::{ShaderError, ShaderModule, ShaderStage};

pub(super) fn validate(m: &ShaderModule) -> Result<(), ShaderError> {
    use Op::*;
    let pixel = m.stage() == ShaderStage::Pixel;
    let two_phase = pixel && m.profile.minor == 4;
    let marker = m.code.iter().position(|i| i.op == Phase);
    let mut defined = [0u8; 12];
    let mut before = [0u8; 12];
    let mut math = 0;
    let mut tex = 0;
    for (pc, i) in m.code.iter().enumerate() {
        let error = |s| ShaderError::invalid(i.at, s);
        if i.op == Phase {
            for lanes in &mut defined {
                *lanes &= 7
            }
            math = 0;
            tex = 0;
            continue;
        }
        if i.op == Nop {
            if i.coissue {
                return Err(error("nop cannot be co-issued"));
            }
            continue;
        }
        let w = i.output.unwrap();
        let sampling = pixel
            && matches!(
                i.op,
                Tex | TexCoord | TexRegAr | TexRegGb | TexRegRgb | Kill
            );
        if i.coissue {
            let previous = pc
                .checked_sub(1)
                .and_then(|n| m.code.get(n))
                .filter(|p| !p.coissue);
            if sampling
                || w.mask != 8
                || !previous.is_some_and(|p| p.output.is_some_and(|w| w.reg.0 == 0 && w.mask == 7))
            {
                return Err(error(
                    "co-issue requires an RGB instruction and an alpha instruction",
                ));
            }
        }
        if sampling {
            if math != 0 {
                return Err(error(
                    "texture instruction follows arithmetic in this phase",
                ));
            }
            tex += 1;
        } else if !i.coissue {
            math += match (pixel, i.op) {
                (false, Exp | Log) => 10,
                (false, Frc) => 3,
                (true, Dp4 | Cmp) if !two_phase => 2,
                _ => i.op.matrix().map_or(1, |(_, rows)| rows),
            };
        }
        if math > if pixel { 8 } else { 128 } || tex > if two_phase { 6 } else { 4 } {
            return Err(error("shader instruction slots exhausted"));
        }
        if two_phase {
            let phase_one = marker.is_some_and(|p| pc < p);
            for r in &i.inputs {
                if !sampling && r.reg.0 == 3
                    || phase_one && r.reg.0 == 1
                    || phase_one && sampling && r.reg.0 == 0
                {
                    return Err(error("operand unavailable in this phase"));
                }
            }
        }
        let available = if i.coissue { before } else { defined };
        before = defined;
        for (j, s) in i.inputs.iter().enumerate().filter(|(_, s)| s.reg.0 == 0) {
            let components = match i.op {
                Dp3 => 7,
                Dp4 => 15,
                Tex => {
                    if s.modifier == 10 {
                        11
                    } else {
                        7
                    }
                }
                Rcp | Rsq | Exp | Log | ExpP | LogP => 1,
                Cnd if j == 0 && !two_phase => 8,
                Lit => {
                    if w.mask & 4 != 0 {
                        11
                    } else {
                        (w.mask >> 1) & 1
                    }
                }
                Dst => w.mask & if j == 0 { 6 } else { 10 },
                _ => i.op.matrix().map_or(w.mask, |(cols, _)| (1 << cols) - 1),
            };
            let lanes = s
                .lanes
                .iter()
                .enumerate()
                .filter(|(n, _)| components & (1 << n) != 0)
                .fold(0, |set, (_, k)| set | (1 << k));
            let rows = if j == 1 {
                i.op.matrix().map_or(1, |(_, rows)| rows)
            } else {
                1
            };
            if available[s.reg.1 as usize..][..rows]
                .iter()
                .any(|mask| lanes & !mask != 0)
            {
                return Err(error("temporary register read before definition"));
            }
        }
        if w.reg.0 == 0 {
            if i.op == Kill {
                if available[w.reg.1 as usize] & 7 != 7 {
                    return Err(error("undefined kill coordinates"));
                }
            } else {
                defined[w.reg.1 as usize] |= w.mask
            }
        }
    }
    Ok(())
}
