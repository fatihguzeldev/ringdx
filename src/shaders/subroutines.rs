// SM2/3 only permit forward calls with one trailing return per routine.
// Inline their bounded instruction sequences so register writes retain caller scope.
use super::ShaderError;
use super::decode::{Instruction, Profile, op};
use std::collections::BTreeMap;

pub(super) fn expand(
    code: &[Instruction],
    profile: Profile,
    limit: usize,
) -> Result<Vec<Instruction>, ShaderError> {
    let mut labels = BTreeMap::new();
    for (index, ins) in code.iter().enumerate() {
        if ins.opcode == op::LABEL
            && labels
                .insert(ins.sources[0].register.index, index + 1)
                .is_some()
        {
            return Err(ShaderError::invalid(ins.offset, "duplicate shader label"));
        }
    }
    let mut targets = BTreeMap::new();
    for (index, ins) in code.iter().enumerate() {
        if matches!(ins.opcode, op::CALL | op::CALLNZ) {
            let start = labels
                .get(&ins.sources[0].register.index)
                .filter(|&&start| start > index + 1)
                .ok_or_else(|| ShaderError::invalid(ins.offset, "call requires a forward label"))?;
            targets.insert(index, *start);
        }
    }
    let depth_limit = if profile.major == 2 && profile.minor == 0 {
        1
    } else {
        4
    };
    let mut expanded = Vec::new();
    let mut returns = Vec::new();
    let mut cursor = 0;
    let mut visited = 0;
    while let Some(ins) = code.get(cursor) {
        visited += 1;
        if visited > limit || expanded.len() >= limit {
            return Err(ShaderError::unsupported(
                ins.offset,
                "expanded shader exceeds instruction budget",
            ));
        }
        let next = cursor + 1;
        match ins.opcode {
            op::RET => match returns.pop() {
                Some((continuation, conditional)) => {
                    if conditional {
                        let mut end = ins.clone();
                        end.opcode = op::ENDIF;
                        expanded.push(end);
                    }
                    cursor = continuation;
                }
                None => break,
            },
            op::CALL | op::CALLNZ => {
                if returns.len() == depth_limit {
                    return Err(ShaderError::invalid(
                        ins.offset,
                        "shader call nesting exceeds the profile limit",
                    ));
                }
                let conditional = ins.opcode == op::CALLNZ;
                if conditional {
                    let mut branch = ins.clone();
                    branch.opcode = op::IF;
                    branch.sources.remove(0);
                    expanded.push(branch);
                }
                returns.push((next, conditional));
                cursor = targets[&cursor];
            }
            _ => {
                expanded.push(ins.clone());
                cursor = next;
            }
        }
    }
    Ok(expanded)
}

/// A loop with a divergent exit needs uniformity checks across the entire loop,
/// including gradient instructions before the exit on the next iteration.
pub(super) fn validate_pixel_flow(code: &[Instruction]) -> Result<(), ShaderError> {
    use super::decode::{File, op::*};
    let mut loops = Vec::new();
    let mut branches = Vec::new();
    let mut divergent_loops = std::collections::BTreeSet::new();
    for (index, instruction) in code.iter().enumerate() {
        match instruction.opcode {
            LOOP | REP => loops.push(index),
            ENDLOOP | ENDREP => {
                loops.pop();
            }
            IF | IFC => branches.push(
                instruction.opcode == IFC
                    || instruction.sources[0].register.file == File::Predicate,
            ),
            ENDIF => {
                branches.pop();
            }
            BREAK | BREAKC | BREAKP if instruction.opcode != BREAK || branches.contains(&true) => {
                if let Some(&start) = loops.last() {
                    divergent_loops.insert(start);
                }
            }
            _ => {}
        }
    }
    let mut flow = Vec::new();
    for (index, instruction) in code.iter().enumerate() {
        match instruction.opcode {
            IF | IFC => flow.push(
                instruction.opcode == IFC
                    || instruction.sources[0].register.file == File::Predicate,
            ),
            LOOP | REP => flow.push(divergent_loops.contains(&index)),
            ENDIF | ENDLOOP | ENDREP => {
                flow.pop();
            }
            _ if flow.contains(&true) && matches!(instruction.opcode, TEX | DSX | DSY) => {
                return Err(ShaderError::invalid(
                    instruction.offset,
                    "gradient operation in divergent pixel flow",
                ));
            }
            _ if instruction
                .destination
                .is_some_and(|dst| dst.register.file == File::Color)
                && (flow.contains(&true) || instruction.predicate.is_some()) =>
            {
                return Err(ShaderError::invalid(
                    instruction.offset,
                    "color output in divergent or predicated pixel flow",
                ));
            }
            _ => {}
        }
    }
    Ok(())
}

/// Straight-line and statically bounded programs need no runtime loop accounting.
/// Only programs whose worst-case cost exceeds the limit receive a budget.
/// Charge each loop for its own lexical body; the inner loops charge themselves.
pub(super) fn bounded_loops(shader: &super::Shader) -> BTreeMap<usize, usize> {
    use super::decode::{MAX_EXECUTION_COST, op::*};
    let mut loops = Vec::new();
    let mut costs = BTreeMap::new();
    let mut multiplier = 1usize;
    let mut worst_case = 0usize;
    for (index, ins) in shader.instructions.iter().enumerate() {
        worst_case = worst_case.saturating_add(multiplier);
        if let Some(&(start, _)) = loops.last() {
            *costs.entry(start).or_insert(0) += 1;
        }
        match ins.opcode {
            LOOP | REP => {
                let count = shader
                    .definitions
                    .get(&ins.sources.last().unwrap().register)
                    .map_or(255, |bits| (bits[0] as i32).clamp(0, 255) as usize);
                loops.push((index, multiplier));
                multiplier = multiplier.saturating_mul(count);
            }
            ENDLOOP | ENDREP => {
                multiplier = loops.pop().unwrap().1;
            }
            _ => {}
        }
    }
    if worst_case <= MAX_EXECUTION_COST {
        costs.clear();
    }
    costs
}
