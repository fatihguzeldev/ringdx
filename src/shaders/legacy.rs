use super::decode::{File, Instruction, matrix_dimensions, op::*};
use super::{Shader, ShaderError, Stage};

pub(super) fn validate(shader: &Shader) -> Result<(), ShaderError> {
    let vertex = shader.stage() == Stage::Vertex;
    let ps14 = !vertex && shader.minor() == 4;
    let marker = shader.instructions.iter().position(|i| i.opcode == PHASE);
    let mut written = [0u8; 12];
    let mut previous = written;
    let mut arithmetic = 0;
    let mut texture = 0;
    let mut seen_arithmetic = false;
    for (i, ins) in shader.instructions.iter().enumerate() {
        let invalid = |msg| ShaderError::invalid(ins.offset, msg);
        if ins.opcode == PHASE {
            arithmetic = 0;
            texture = 0;
            seen_arithmetic = false;
            for mask in &mut written {
                *mask &= 7;
            }
            continue;
        }
        let phase_one = marker.is_some_and(|m| i < m);
        let addressing = matches!(ins.opcode, TEXCOORD..=TEXM3X3VSPEC | TEXREG2RGB..=TEXDEPTH);
        if vertex {
            arithmetic += match ins.opcode {
                EXP | LOG => 10,
                FRC => 3,
                M4X4..=M3X2 => matrix_dimensions(ins.opcode).1 as usize,
                _ => 1,
            };
            if arithmetic > 128 {
                return Err(invalid("vertex shader exceeds 128 instruction slots"));
            }
        } else {
            if addressing {
                if seen_arithmetic {
                    return Err(invalid(
                        "texture addressing after arithmetic in the same phase",
                    ));
                }
                texture += 1;
                if ins.opcode == TEXBEML {
                    arithmetic += 1;
                }
            } else if ins.opcode != NOP {
                seen_arithmetic = true;
                if !ins.coissue {
                    arithmetic += if ins.opcode == BEM || matches!(ins.opcode, DP4 | CMP) && !ps14 {
                        2
                    } else {
                        1
                    };
                }
            }
            if arithmetic > 8 || texture > if ps14 { 6 } else { 4 } {
                return Err(invalid("pixel shader exceeds its phase instruction slots"));
            }
            if ps14
                && (ins.opcode == TEX
                    && phase_one
                    && ins
                        .sources
                        .first()
                        .is_some_and(|s| s.register.file == File::Temp)
                    || ins.opcode == BEM && !phase_one
                    || ins.opcode == TEXDEPTH && phase_one
                    || ins.sources.iter().any(|s| {
                        phase_one && s.register.file == File::Input
                            || !addressing && s.register.file == File::Texture
                    })
                    || !addressing
                        && ins
                            .destination
                            .is_some_and(|d| d.register.file == File::Texture))
            {
                return Err(invalid(
                    "register or opcode is unavailable in this shader phase",
                ));
            }
        }
        // Both co-issued instructions read the register file as it stood before the pair.
        let before = if ins.coissue { previous } else { written };
        previous = written;
        for (j, s) in ins
            .sources
            .iter()
            .enumerate()
            .filter(|(_, s)| s.register.file == File::Temp)
        {
            let lanes = if ins.opcode == CND && j == 0 && !ps14 {
                8
            } else {
                source_lanes(ins, j)
            };
            let need = (0..4)
                .filter(|n| lanes & (1 << n) != 0)
                .fold(0, |m, n| m | (1 << s.swizzle[n]));
            let rows = if matches!(ins.opcode, M4X4..=M3X2) && j == 1 {
                matrix_dimensions(ins.opcode).1
            } else {
                1
            };
            for r in 0..rows {
                if before[(s.register.index + u32::from(r)) as usize] & need != need {
                    return Err(invalid(
                        "read of an uninitialized temporary register component",
                    ));
                }
            }
        }
        if let Some(dst) = ins.destination.filter(|d| d.register.file == File::Temp) {
            let mask = &mut written[dst.register.index as usize];
            if matches!(ins.opcode, TEXKILL | TEXDEPTH) {
                let needed = if ins.opcode == TEXDEPTH { 3 } else { 7 };
                if *mask & needed != needed {
                    return Err(invalid("uninitialized texture test operand"));
                }
            } else {
                *mask |= dst.mask;
            }
        }
    }
    Ok(())
}

fn source_lanes(ins: &Instruction, source: usize) -> u8 {
    let mask = ins.destination.map_or(15, |d| d.mask);
    match ins.opcode {
        RCP | RSQ | EXP | LOG | EXPP | LOGP => 1,
        DP3 => 7,
        DP4 => 15,
        M4X4..=M3X2 => (1 << matrix_dimensions(ins.opcode).0) - 1,
        LIT => {
            if mask & 4 != 0 {
                11
            } else {
                mask >> 1 & 1
            }
        }
        DST => {
            if source == 0 {
                mask & 6
            } else {
                mask & 10
            }
        }
        BEM => 3,
        TEX => {
            if ins.sources[0].modifier == 10 {
                11
            } else {
                7
            }
        }
        _ => mask,
    }
}
