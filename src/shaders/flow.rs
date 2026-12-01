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

struct Functions<'a> {
    code: &'a [Instruction],
    labels: BTreeMap<u16, Range<usize>>,
    depth: usize,
}
impl Functions<'_> {
    fn emit(
        &self,
        body: Range<usize>,
        level: usize,
        budget: &mut usize,
        out: &mut Vec<Instruction>,
    ) -> Result<(), ShaderError> {
        use Op::*;
        for pc in body {
            let node = &self.code[pc];
            if *budget == 0 || out.len() >= 8192 {
                return Err(ShaderError::unsupported(
                    node.at,
                    "inlined shader exceeds instruction capacity",
                ));
            }
            *budget -= 1;
            if matches!(node.op, Call | CallNz) {
                let target = self
                    .labels
                    .get(&node.inputs[0].reg.1)
                    .ok_or_else(|| ShaderError::invalid(node.at, "unresolved subroutine"))?;
                if target.start <= pc || level >= self.depth {
                    return Err(ShaderError::invalid(
                        node.at,
                        "invalid call direction or call depth",
                    ));
                }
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
                    out.push(branch(If, vec![node.inputs[1]]))
                }
                self.emit(target.clone(), level + 1, budget, out)?;
                if node.op == CallNz {
                    out.push(branch(EndIf, vec![]))
                }
            } else {
                out.push(node.clone())
            }
        }
        Ok(())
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
            .insert(marker.inputs[0].reg.1, range.clone())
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
    for (pc, i) in shader
        .code
        .iter()
        .enumerate()
        .filter(|(_, i)| matches!(i.op, Call | CallNz))
    {
        if labels
            .get(&i.inputs[0].reg.1)
            .is_none_or(|target| target.start <= pc)
        {
            return Err(ShaderError::invalid(i.at, "unresolved forward call"));
        }
    }
    let funcs = Functions {
        code: &shader.code,
        labels,
        depth: if shader.version() == (2, 0) { 1 } else { 4 },
    };
    let mut flat = Vec::new();
    funcs.emit(0..first_ret, 0, &mut 8192, &mut flat)?;
    block_targets(&mut flat)?;
    shader.code = flat;
    Ok(())
}
