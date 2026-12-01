use super::{
    ShaderError, ShaderModule, ShaderUniforms,
    tokens::{Instruction, Op, Reg},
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
                    if let Some(w) = i.output {
                        if w.reg.0 == 8 {
                            if diverges {
                                return Err(ShaderError::invalid(
                                    i.at,
                                    "color output in per-pixel flow",
                                ));
                            }
                            has_conditional_writes |= !varying.is_empty();
                            instructions.push(Step::Write(1 << w.reg.1));
                        }
                        if w.reg == Reg(9, 0)
                            && m.version().0 == 2
                            && (!varying.is_empty() || i.condition.is_some())
                        {
                            return Err(ShaderError::invalid(
                                i.at,
                                "shader model 2 depth output inside flow",
                            ));
                        }
                    }
                    if diverges && matches!(i.op, Tex | Ddx | Ddy) {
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
