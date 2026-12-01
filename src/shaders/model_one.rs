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
    let mut arithmetic_started = false;
    let mut tex = 0;
    let mut seen_bem = false;
    let mut ended = None;
    let mut row_group: Option<(Op, u16, u16, usize)> = None;
    for (pc, i) in m.code.iter().enumerate() {
        let error = |s| ShaderError::invalid(i.at, s);
        if i.op == Phase {
            for lanes in &mut defined {
                *lanes &= 7
            }
            math = 0;
            arithmetic_started = false;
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
        let sampling = pixel && i.op.legacy_texture();
        if ended.is_some_and(|r| i.inputs.iter().any(|s| s.reg == r) || w.reg == r) {
            return Err(error("read or write to terminated depth register"));
        }
        if i.op == Bem
            && (w.mask != 3
                || marker.is_none_or(|p| pc >= p)
                || std::mem::replace(&mut seen_bem, true))
        {
            return Err(error("invalid bem destination or phase"));
        }
        if i.op == TexDepth
            && (w.reg != super::tokens::Reg(0, 5)
                || marker.is_none_or(|p| pc < p)
                || defined[5] & 3 != 3)
        {
            return Err(error("texdepth requires initialized r5 in phase two"));
        }
        if matches!(i.op, TexDepth | Depth32) {
            ended = Some(w.reg)
        }
        if pixel
            && !two_phase
            && sampling
            && i.inputs
                .first()
                .is_some_and(|s| s.reg.0 != 3 || s.reg.1 >= w.reg.1)
        {
            return Err(error(
                "dependent texture read must use an earlier texture register",
            ));
        }
        if let Some((pad, stage, input, count)) = row_group {
            if w.reg.1 != stage + count as u16
                || i.inputs.first().is_none_or(|s| s.reg.1 != input)
                || !matches!(
                    (pad, count, i.op),
                    (Pad32, 1, Sample32 | Depth32)
                        | (Pad33, 1, Pad33)
                        | (Pad33, 2, Sample33 | Spec33 | VSpec33 | Tex33)
                )
            {
                return Err(error("nonconsecutive texture matrix rows"));
            }
            row_group = (i.op == Pad33).then_some((pad, stage, input, 2));
        } else if matches!(i.op, Pad32 | Pad33) {
            row_group = Some((i.op, w.reg.1, i.inputs[0].reg.1, 1));
        } else if matches!(
            i.op,
            Sample32 | Depth32 | Sample33 | Spec33 | VSpec33 | Tex33
        ) {
            return Err(error("missing texture matrix row"));
        }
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
            if arithmetic_started {
                return Err(error(
                    "texture instruction follows arithmetic in this phase",
                ));
            }
            tex += 1;
            if i.op == BumpL {
                math += 1;
            }
        } else if !i.coissue {
            arithmetic_started = true;
            math += match (pixel, i.op) {
                (false, Exp | Log) => 10,
                (false, Frc) => 3,
                (true, Dp4 | Cmp) if !two_phase => 2,
                (true, Bem) => 2,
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
    if row_group.is_some() {
        return Err(ShaderError::invalid(
            m.bytecode().len(),
            "incomplete texture matrix",
        ));
    }
    Ok(())
}

pub(super) fn texture_value(
    op: Op,
    slot: u16,
    args: &[String],
    textures: &[super::TextureSlot],
) -> String {
    use Op::*;
    let src = &args[0];
    let incoming = format!("iterator[{slot}]");
    let row = format!("dot({incoming}.xyz,{src}.xyz)");
    if matches!(op, Pad32 | Pad33 | TexDot) {
        return format!("vec4f({row})");
    }
    let normal = || format!("vec3f(b3[{}].x,b3[{}].x,{row})", slot - 2, slot - 1);
    if op == Tex33 {
        return format!("vec4f({},1.)", normal());
    }
    let dim = textures
        .iter()
        .find(|s| s.stage == ShaderStage::Pixel && s.register == slot as u8)
        .unwrap()
        .dimension;
    let coords = match op {
        Sample32 => format!("vec3f(b3[{}].x,{row},0.)", slot - 1),
        Sample33 => normal(),
        Spec33 | VSpec33 => {
            let eye = if op == VSpec33 {
                format!(
                    "vec3f(iterator[{}].w,iterator[{}].w,{incoming}.w)",
                    slot - 2,
                    slot - 1
                )
            } else {
                format!("{}.xyz", args[1])
            };
            format!("-reflect({eye},normalize({}))", normal())
        }
        Bump | BumpL => format!(
            "vec3f({incoming}.xy+vec2f(dot(ff.bump_matrix[{slot}].xz,{src}.xy),dot(ff.bump_matrix[{slot}].yw,{src}.xy)),{incoming}.z)"
        ),
        DotSample => format!("vec3f({row},0.,0.)"),
        _ => unreachable!(),
    };
    let axes = if dim == super::SamplerDimension::D2 {
        "xy"
    } else {
        "xyz"
    };
    let sample = format!("textureSample(pst{slot},pss{slot},({coords}).{axes})");
    let sample = if dim == super::SamplerDimension::D2 {
        format!("filter_mono({sample},pst{slot},({coords}).xy,{slot}u)")
    } else {
        sample
    };
    if op == BumpL {
        format!(
            "({sample}*clamp({src}.z*ff.bump_luminance[{slot}].x+ff.bump_luminance[{slot}].y,0.,1.))"
        )
    } else {
        sample
    }
}
