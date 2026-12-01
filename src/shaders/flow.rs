use super::tokens::{Instruction, Op};
use super::{ShaderError, ShaderModule};
use std::{collections::BTreeMap, ops::Range};

/// Resolve structured jumps once for the CPU. WGSL uses the same validated block sequence.
fn block_targets(code: &mut [Instruction]) -> Result<(), ShaderError> {
    use Op::*;
    let mut stack = Vec::new();
    let mut depth = [0usize; 3];
    for pc in 0..code.len() {
        let op = code[pc].op;
        let at = code[pc].at;
        let fail = || ShaderError::invalid(at, "invalid shader control nesting");
        match op {
            Loop | Rep | If | IfC => {
                let class = match op {
                    Loop | Rep => 2,
                    If if code[pc].inputs[0].reg.0 == 14 => 0,
                    _ => 1,
                };
                depth[class] += 1;
                if depth[class] > [24, 24, 4][class] {
                    return Err(fail());
                }
                stack.push((op, pc, class));
            }
            EndIf | Else | EndRep | EndLoop => {
                let (opened, first, class) = stack.pop().ok_or_else(fail)?;
                if !matches!(
                    (opened, op),
                    (Loop, EndLoop) | (Rep, EndRep) | (If | IfC, EndIf | Else) | (Else, EndIf)
                ) {
                    return Err(fail());
                }
                code[first].jump = pc + 1;
                code[pc].jump = first;
                if op == Else {
                    stack.push((Else, pc, class))
                } else {
                    depth[class] -= 1;
                }
            }
            Break | BreakC | BreakP if !stack.iter().any(|entry| matches!(entry.0, Loop | Rep)) => {
                return Err(fail());
            }
            _ => (),
        }
    }
    if let Some((_, pc, _)) = stack.pop() {
        return Err(ShaderError::invalid(
            code[pc].at,
            "unterminated control block",
        ));
    }
    Ok(())
}

#[derive(Clone, Copy, Default)]
struct Expansion {
    visited: usize,
    emitted: usize,
    call_depth: usize,
}
struct Subroutine {
    body: Range<usize>,
    size: Option<Expansion>,
}

// A forward call graph can multiply a short token stream many times. Count each
// body once, in reverse definition order, before allocating any expanded IR.
fn expansion(
    code: &[Instruction],
    labels: &mut BTreeMap<u16, Subroutine>,
) -> Result<Expansion, ShaderError> {
    use Op::*;
    let mut size = Expansion::default();
    for i in code.iter().rev() {
        match i.op {
            Ret => (),
            Label => {
                labels.get_mut(&i.inputs[0].reg.1).unwrap().size = Some(std::mem::take(&mut size))
            }
            Call | CallNz => {
                let callee = labels
                    .get(&i.inputs[0].reg.1)
                    .and_then(|f| f.size)
                    .ok_or_else(|| ShaderError::invalid(i.at, "unresolved forward call"))?;
                size.visited = size
                    .visited
                    .saturating_add(1)
                    .saturating_add(callee.visited);
                size.emitted = size
                    .emitted
                    .saturating_add(callee.emitted)
                    .saturating_add(if i.op == CallNz { 2 } else { 0 });
                size.call_depth = size.call_depth.max(1 + callee.call_depth);
            }
            _ => {
                size.visited = size.visited.saturating_add(1);
                size.emitted = size.emitted.saturating_add(1);
            }
        }
    }
    Ok(size)
}

fn emit(
    code: &[Instruction],
    body: Range<usize>,
    labels: &BTreeMap<u16, Subroutine>,
    out: &mut Vec<Instruction>,
) {
    use Op::*;
    for node in &code[body] {
        if matches!(node.op, Call | CallNz) {
            let branch = |op, inputs| Instruction {
                op,
                at: node.at,
                inputs,
                output: None,
                condition: None,
                control: 0,
                jump: 0,
                coissue: false,
            };
            if node.op == CallNz {
                out.push(branch(If, vec![node.inputs[1]]));
            }
            emit(
                code,
                labels[&node.inputs[0].reg.1].body.clone(),
                labels,
                out,
            );
            if node.op == CallNz {
                out.push(branch(EndIf, vec![]));
            }
        } else {
            out.push(node.clone());
        }
    }
}
pub(super) fn resolve(shader: &mut ShaderModule) -> Result<(), ShaderError> {
    use Op::*;
    let Some(first_ret) = shader.code.iter().position(|i| i.op == Ret) else {
        if let Some(i) = shader
            .code
            .iter()
            .find(|i| matches!(i.op, Label | Call | CallNz))
        {
            return Err(ShaderError::invalid(i.at, "missing shader return"));
        }
        return block_targets(&mut shader.code);
    };
    let mut labels = BTreeMap::new();
    let mut start = first_ret + 1;
    block_targets(&mut shader.code[..first_ret])?;
    while start < shader.code.len() {
        let marker = &shader.code[start];
        if marker.op != Label {
            return Err(ShaderError::invalid(
                marker.at,
                "subroutine must start with a label",
            ));
        }
        let end = shader.code[start + 1..]
            .iter()
            .position(|i| i.op == Ret)
            .map(|i| i + start + 1)
            .ok_or_else(|| ShaderError::invalid(marker.at, "missing subroutine return"))?;
        let range = start + 1..end;
        if labels
            .insert(
                marker.inputs[0].reg.1,
                Subroutine {
                    body: range.clone(),
                    size: None,
                },
            )
            .is_some()
        {
            return Err(ShaderError::invalid(marker.at, "label already defined"));
        }
        if shader.code[range.clone()].iter().any(|i| i.op == Label) {
            return Err(ShaderError::invalid(marker.at, "overlapping subroutines"));
        }
        block_targets(&mut shader.code[range])?;
        start = end + 1;
    }
    if let Some(i) = shader.code[..first_ret].iter().find(|i| i.op == Label) {
        return Err(ShaderError::invalid(i.at, "label in main program"));
    }
    let plan = expansion(&shader.code, &mut labels)?;
    let limit = super::MAX_EXECUTED_INSTRUCTIONS as usize;
    if plan.call_depth > if shader.version() == (2, 0) { 1 } else { 4 } {
        return Err(ShaderError::invalid(0, "invalid subroutine call depth"));
    }
    // Every visited instruction emits at most one IR node except CALLNZ, which
    // emits its IF/ENDIF pair. Attribute the synthetic markers to that call.
    if plan.visited > limit {
        return Err(ShaderError::unsupported(
            0,
            "subroutine expansion exceeds instruction capacity",
        ));
    }
    debug_assert!(plan.emitted <= 2 * limit);
    let mut flat = Vec::with_capacity(plan.emitted);
    emit(&shader.code, 0..first_ret, &labels, &mut flat);
    block_targets(&mut flat)?;
    shader.code = flat;
    Ok(())
}
