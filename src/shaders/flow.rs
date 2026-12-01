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
    path: usize,
    needs_inlining: bool,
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
    stage: super::ShaderStage,
) -> Result<Expansion, ShaderError> {
    use Op::*;
    let mut size = Expansion::default();
    let mut branches = Vec::new();
    for i in code.iter().rev() {
        match i.op {
            Ret => size.path = 1,
            Label => {
                labels.get_mut(&i.inputs[0].reg.1).unwrap().size = Some(std::mem::take(&mut size))
            }
            Call | CallNz => {
                let callee = labels
                    .get(&i.inputs[0].reg.1)
                    .and_then(|f| f.size)
                    .ok_or_else(|| ShaderError::invalid(i.at, "unresolved forward call"))?;
                size.path = size.path.saturating_add(1).saturating_add(callee.path);
                size.visited = size.visited.saturating_add(1);
                size.emitted = size.emitted.saturating_add(usize::from(i.op == CallNz) * 2);
                if callee.needs_inlining {
                    size.visited = size.visited.saturating_add(callee.visited);
                    size.emitted = size.emitted.saturating_add(callee.emitted);
                } else {
                    size.emitted = size.emitted.saturating_add(1);
                }
                size.needs_inlining |= callee.needs_inlining || i.op == CallNz;
                size.call_depth = size.call_depth.max(1 + callee.call_depth);
            }
            _ => {
                // Native execution takes only one arm. Count each arm independently.
                match i.op {
                    EndIf => branches.push((std::mem::take(&mut size.path), 0)),
                    Else => branches.last_mut().unwrap().1 = std::mem::take(&mut size.path),
                    If | IfC => {
                        let (suffix, other) = branches.pop().unwrap();
                        size.path = suffix.saturating_add(size.path.max(other));
                    }
                    _ => (),
                }
                size.path = size.path.saturating_add(1);
                // Keep the instructions which affect gradient uniformity, MRT/depth
                // writes, predicates, or the caller's flow visible to those analyses.
                size.needs_inlining |= i.op != Nop
                    && (i.output.is_none()
                        || stage == super::ShaderStage::Pixel
                            && (i.output.is_some_and(|w| w.reg.0 != 0)
                                || matches!(i.op, Tex | Ddx | Ddy | Kill)));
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
    shared: &mut BTreeMap<u16, Vec<Instruction>>,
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
            let id = node.inputs[0].reg.1;
            let callee = &labels[&id];
            if callee.size.unwrap().needs_inlining {
                emit(code, callee.body.clone(), labels, out, shared);
            } else {
                if !shared.contains_key(&id) {
                    let mut body = Vec::with_capacity(callee.body.len());
                    emit(code, callee.body.clone(), labels, &mut body, shared);
                    shared.insert(id, body);
                }
                let mut call = node.clone();
                call.op = Call;
                call.jump = 1 + callee.size.unwrap().path;
                call.inputs.truncate(1);
                out.push(call);
            }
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
    let plan = expansion(&shader.code, &mut labels, shader.stage())?;
    let limit = super::MAX_EXECUTED_INSTRUCTIONS as usize;
    if plan.call_depth > if shader.version() == (2, 0) { 1 } else { 4 } {
        return Err(ShaderError::invalid(0, "invalid subroutine call depth"));
    }
    if plan.visited > limit || plan.path > limit {
        return Err(ShaderError::unsupported(
            0,
            "subroutine expansion exceeds instruction capacity",
        ));
    }
    // CALLNZ contributes at most IF, a shared CALL, and ENDIF.
    debug_assert!(plan.emitted <= 3 * limit);
    let mut flat = Vec::with_capacity(plan.emitted);
    emit(
        &shader.code,
        0..first_ret,
        &labels,
        &mut flat,
        &mut shader.subroutines,
    );
    block_targets(&mut flat)?;
    shader.code = flat;
    Ok(())
}

// Charge a straight-line block once per loop iteration. The cost of a shared
// subroutine includes its nested calls, so looping over a large function
// cannot multiply the shader execution budget.
pub(super) fn loop_costs(code: &[Instruction]) -> Vec<u32> {
    use Op::*;
    if !code.iter().any(|i| matches!(i.op, Loop | Rep)) {
        return Vec::new();
    }
    let mut costs = vec![0u32; code.len()];
    let mut loops = 0;
    let mut start = None;
    for (pc, i) in code.iter().enumerate() {
        match i.op {
            Loop | Rep => {
                loops += 1;
                start = None;
            }
            EndLoop | EndRep => {
                loops -= 1;
                start = None;
            }
            If | IfC | Else | EndIf | Break | BreakC | BreakP => start = None,
            _ if loops != 0 => {
                let first = *start.get_or_insert(pc);
                let cost = if i.op == Call { i.jump as u32 } else { 1 };
                costs[first] = costs[first].saturating_add(cost);
            }
            _ => (),
        }
    }
    costs
}
