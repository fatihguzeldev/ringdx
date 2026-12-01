use super::{
    ShaderError, ShaderModule, ShaderUniforms,
    tokens::{Instruction, Op},
};
use std::collections::BTreeSet;

#[derive(Clone, Debug)]
enum Test {
    Known(bool),
    Bool(usize, bool),
    Repeat(usize),
}
impl Test {
    fn matches(&self, bank: &ShaderUniforms) -> bool {
        match *self {
            Self::Known(v) => v,
            Self::Bool(slot, inverse) => (bank.bool_[slot][0] != 0) ^ inverse,
            Self::Repeat(slot) => bank.int[slot][0] > 0,
        }
    }
}
#[derive(Clone, Debug)]
enum Step {
    Write(u8),
    Unless(Test, usize),
    Jump(usize),
}
#[derive(Clone, Debug, Default)]
pub(super) struct ColorWrites(Vec<Step>);
impl ColorWrites {
    pub fn active(&self, fallback: u8, bank: &ShaderUniforms) -> u8 {
        if self.0.is_empty() {
            return fallback;
        }
        let mut mask = 0;
        let mut pc = 0;
        while let Some(op) = self.0.get(pc) {
            match op {
                Step::Write(bits) => mask |= bits,
                Step::Unless(test, jump) if !test.matches(bank) => {
                    pc = *jump;
                    continue;
                }
                Step::Jump(jump) => {
                    pc = *jump;
                    continue;
                }
                _ => {}
            }
            pc += 1;
        }
        mask
    }
}
#[derive(Clone, Debug, Default)]
pub(super) struct PixelFlow {
    pub colors: ColorWrites,
    pub gradients: BTreeSet<usize>,
}
fn varying_if(i: &Instruction) -> bool {
    i.op == Op::IfC || i.op == Op::If && i.inputs[0].reg.0 == 19
}
// Shared gradient instructions are safe when all call sites are uniform.
pub(super) fn may_diverge(code: &[Instruction]) -> bool {
    code.iter().any(|i| {
        varying_if(i)
            || matches!(i.op, Op::BreakC | Op::BreakP)
            || i.op == Op::CallNz && i.inputs[1].reg.0 == 19
            || i.condition.is_some()
    })
}
fn pixel_writes(m: &ShaderModule, i: &Instruction) -> super::flow::PixelWrites {
    if i.op == Op::Call {
        m.subroutines[&i.inputs[0].reg.1].writes
    } else {
        super::flow::PixelWrites::instruction(i)
    }
}
fn varying_loops(code: &[Instruction]) -> BTreeSet<usize> {
    use Op::*;
    let mut result = BTreeSet::new();
    let mut loops = vec![];
    let mut branches = vec![];
    for (pc, i) in code.iter().enumerate() {
        match i.op {
            Loop | Rep => loops.push(pc),
            EndLoop | EndRep => {
                loops.pop();
            }
            If | IfC => branches.push(varying_if(i)),
            EndIf => {
                branches.pop();
            }
            Break | BreakC | BreakP if i.op != Break || branches.contains(&true) => {
                result.insert(*loops.last().expect("flow was resolved"));
            }
            _ => {}
        }
    }
    result
}
impl PixelFlow {
    pub fn analyze(m: &ShaderModule) -> Result<Self, ShaderError> {
        use Op::*;
        if m.version().0 == 1
            || m.stage() != super::ShaderStage::Pixel
            || !m
                .code
                .iter()
                .any(|i| matches!(i.op, If | IfC | Loop | Rep) || i.condition.is_some())
        {
            return Ok(Self::default());
        }
        let varying_budget = m.meter_entry && may_diverge(&m.code);
        let loops = varying_loops(&m.code);
        let mut varying = Vec::new();
        let mut ends = Vec::new();
        let mut instructions = Vec::new();
        let mut locations = Vec::with_capacity(m.code.len() + 1);
        let mut has_conditional_writes = false;
        let mut gradients = BTreeSet::new();
        for (pc, i) in m.code.iter().enumerate() {
            locations.push(instructions.len());
            match i.op {
                If | IfC => {
                    let v = varying_if(i);
                    varying.push(v);
                    if v {
                        let end = if m.code[i.jump - 1].op == Else {
                            m.code[i.jump - 1].jump
                        } else {
                            i.jump
                        };
                        instructions.push(Step::Jump(end));
                    } else {
                        let reg = i.inputs[0].reg;
                        let inv = i.inputs[0].modifier == 13;
                        let test = m
                            .literals
                            .get(&reg)
                            .map_or(Test::Bool(reg.1 as usize, inv), |v| {
                                Test::Known((v[0] != 0) ^ inv)
                            });
                        instructions.push(Step::Unless(test, i.jump));
                    }
                }
                Else => instructions.push(Step::Jump(i.jump)),
                EndIf => {
                    varying.pop();
                }
                Loop | Rep => {
                    let v = loops.contains(&pc);
                    varying.push(v);
                    ends.push(i.jump);
                    let reg = i.inputs.last().unwrap().reg;
                    let test = m
                        .literals
                        .get(&reg)
                        .map_or(Test::Repeat(reg.1 as usize), |v| {
                            Test::Known((v[0] as i32) > 0)
                        });
                    instructions.push(if v {
                        Step::Jump(i.jump)
                    } else {
                        Step::Unless(test, i.jump)
                    });
                }
                EndLoop | EndRep => {
                    ends.pop();
                    varying.pop();
                }
                Break => instructions.push(Step::Jump(*ends.last().unwrap())),
                _ => {
                    let diverges = varying.contains(&true) || i.condition.is_some();
                    let writes = pixel_writes(m, i);
                    if writes.colors != 0 {
                        if diverges {
                            return Err(ShaderError::invalid(
                                i.at,
                                "color output in per-pixel flow",
                            ));
                        }
                        has_conditional_writes |= !varying.is_empty();
                        instructions.push(Step::Write(writes.colors));
                    }
                    if writes.depth != 0
                        && m.version().0 == 2
                        && (!varying.is_empty() || i.condition.is_some())
                    {
                        return Err(ShaderError::invalid(
                            i.at,
                            "shader model 2 depth output inside flow",
                        ));
                    }
                    if (diverges || varying_budget) && matches!(i.op, Tex | Ddx | Ddy) {
                        // A budget exit may split lanes after they reconverged. Gradients
                        // of interpolants can still be computed before the first branch.
                        if !diverges && i.inputs[0].reg.0 == 0 {
                            return Err(ShaderError::unsupported(
                                i.at,
                                "mutable gradient across per-pixel execution budget",
                            ));
                        }
                        if i.inputs[0].reg.0 == 0 {
                            return Err(ShaderError::invalid(
                                i.at,
                                "temporary-register gradient in per-pixel flow",
                            ));
                        }
                        gradients.insert(pc);
                    }
                }
            }
        }
        locations.push(instructions.len());
        if has_conditional_writes {
            // Only bool constants and loop counts may govern MRT writes. Each static loop
            // has the same write set on every iteration, so one pass determines it.
            for op in &mut instructions {
                if let Step::Jump(jump) | Step::Unless(_, jump) = op {
                    *jump = locations[*jump];
                }
            }
        } else {
            instructions = Vec::new();
        }
        Ok(Self {
            colors: ColorWrites(instructions),
            gradients,
        })
    }
}

// A ps_3_0 shader which selects its own depth must write it on every surviving
// path. Track the sixteen possible p0 truth vectors on paths still lacking it.
pub(super) fn validate_depth(m: &ShaderModule) -> Result<(), ShaderError> {
    use Op::*;
    if m.version().0 < 2 || !m.writes_depth() {
        return Ok(());
    }
    let invalid = |at| ShaderError::invalid(at, "depth is not assigned on every shader path");
    let mut remaining = vec![0u16; m.code.len() + 1];
    remaining[0] = u16::MAX;
    let mut ends = Vec::new();
    let mut writes = 0usize;
    for (pc, i) in m.code.iter().enumerate() {
        let mut next = remaining[pc];
        let split = |s: super::tokens::Read, paths: u16| {
            let bit = 1u8 << s.lanes[0];
            let mut result = 0;
            for pred in 0..16u8 {
                if ((pred & bit) != 0) ^ (s.modifier == 13) {
                    result |= 1u16 << pred;
                }
            }
            result & paths
        };
        match i.op {
            Loop | Rep => {
                ends.push(i.jump);
                let literal = m
                    .literals
                    .get(&i.inputs.last().unwrap().reg)
                    .map(|v| v[0] as i32);
                if literal.is_none_or(|n| n <= 0) {
                    remaining[i.jump] |= next;
                }
                if literal.is_some_and(|n| n <= 0) {
                    next = 0;
                }
            }
            EndLoop | EndRep => {
                ends.pop();
            }
            If if i.inputs[0].reg.0 == 19 => {
                let yes = split(i.inputs[0], next);
                remaining[i.jump] |= next & !yes;
                next = yes;
            }
            If => {
                let test = m
                    .literals
                    .get(&i.inputs[0].reg)
                    .map(|v| (v[0] != 0) ^ (i.inputs[0].modifier == 13));
                if test != Some(true) {
                    remaining[i.jump] |= next;
                }
                if test == Some(false) {
                    next = 0;
                }
            }
            IfC => remaining[i.jump] |= next,
            Else => {
                remaining[i.jump] |= next;
                next = 0;
            }
            Break | BreakC | BreakP => {
                let taken = if i.op == BreakP {
                    split(i.inputs[0], next)
                } else {
                    next
                };
                remaining[*ends.last().unwrap()] |= taken;
                if i.op != BreakC {
                    next &= !taken;
                }
            }
            SetP if next != 0 => {
                // Only rewritten predicate lanes become unknown.
                let mask = i.output.unwrap().mask;
                for old in 0..16u8 {
                    if remaining[pc] & (1 << old) != 0 {
                        for new in 0..16u8 {
                            if old & !mask == new & !mask {
                                next |= 1 << new;
                            }
                        }
                    }
                }
            }
            _ if pixel_writes(m, i).depth != 0 => {
                writes += usize::from(pixel_writes(m, i).depth);
                if m.version().0 == 2 && writes > 1 {
                    return Err(invalid(i.at));
                }
                next = i.condition.map_or(0, |pred| next & !split(pred, next));
            }
            _ => {}
        }
        remaining[pc + 1] |= next;
    }
    if remaining[m.code.len()] == 0 {
        Ok(())
    } else {
        Err(invalid(0))
    }
}
