use super::{Registers, case_label, emit_action, source_bits};
use crate::shaders::dxbc::{
    Shader,
    tokens::{Program, Source, Step},
};
use std::{collections::BTreeMap, fmt::Write};

type Cases<'a> = Vec<(usize, &'a [Option<u32>])>;

enum Block<'a> {
    If {
        end: usize,
        alternative: Option<usize>,
    },
    Loop(usize),
    Switch {
        end: usize,
        cases: Cases<'a>,
    },
}

pub(super) struct Flow<'a> {
    targets: Vec<usize>,
    cases: BTreeMap<usize, Cases<'a>>,
}

impl<'a> Flow<'a> {
    pub(super) fn new(program: &'a Program) -> Self {
        let steps = &program.instructions;
        let mut targets: Vec<_> = (1..=steps.len()).collect();
        let mut cases = BTreeMap::new();
        let mut blocks = Vec::new();
        for (pc, step) in steps.iter().enumerate().rev() {
            match step {
                Step::EndIf => blocks.push(Block::If {
                    end: pc,
                    alternative: None,
                }),
                Step::Else => {
                    let Some(Block::If { end, alternative }) = blocks.last_mut() else {
                        unreachable!("validated DXBC else");
                    };
                    *alternative = Some(pc);
                    targets[pc] = *end + 1;
                }
                Step::If { .. } => {
                    let Some(Block::If { end, alternative }) = blocks.pop() else {
                        unreachable!("validated DXBC if");
                    };
                    targets[pc] = alternative.unwrap_or(end) + 1;
                }
                Step::EndLoop => blocks.push(Block::Loop(pc)),
                Step::Loop { .. } => {
                    let Some(Block::Loop(end)) = blocks.pop() else {
                        unreachable!("validated DXBC loop");
                    };
                    targets[end] = pc + 1;
                }
                Step::EndSwitch => blocks.push(Block::Switch {
                    end: pc,
                    cases: Vec::new(),
                }),
                Step::SwitchCases(labels) => {
                    let Some(Block::Switch { cases, .. }) = blocks.last_mut() else {
                        unreachable!("validated DXBC switch label");
                    };
                    cases.push((pc + 1, labels));
                }
                Step::Switch(_) => {
                    let Some(Block::Switch { end, cases: labels }) = blocks.pop() else {
                        unreachable!("validated DXBC switch");
                    };
                    targets[pc] = end + 1;
                    cases.insert(pc, labels);
                }
                Step::Jump { exits, .. } => {
                    targets[pc] = blocks
                        .iter()
                        .rev()
                        .find_map(|block| match block {
                            Block::Loop(end) => Some(end + usize::from(*exits)),
                            Block::Switch { end, .. } if *exits => Some(end + 1),
                            _ => None,
                        })
                        .expect("validated DXBC jump target");
                }
                Step::Call { label, .. } => targets[pc] = program.subroutines[label],
                Step::Return(_) => targets[pc] = steps.len(),
                _ => {}
            }
        }
        Self { targets, cases }
    }
}

impl Flow<'_> {
    pub(super) fn control(
        &self,
        result: &mut String,
        index: usize,
        step: &Step,
        discard: &str,
        registers: Registers,
        state: &State,
    ) -> bool {
        let next = index + 1;
        let target = self.targets[index];
        match step {
            Step::If { condition, nonzero } => {
                state.choose(
                    result,
                    condition_test(*condition, *nonzero, registers),
                    target,
                    next,
                );
            }
            Step::Jump {
                condition: Some((condition, nonzero)),
                ..
            } => {
                state.choose(
                    result,
                    condition_test(*condition, *nonzero, registers),
                    next,
                    target,
                );
            }
            Step::Return(condition) => {
                let main_return = || format!("{} = {target}u;", state.pc);
                let leave = if let (Some(depth), Some(stack)) = (state.depth, state.stack) {
                    let pc = state.pc;
                    format!(
                        "if {depth} == 0u {{ {} }} else {{ {depth} -= 1u; {pc} = {stack}[{depth}]; }}",
                        main_return()
                    )
                } else {
                    main_return()
                };
                if let Some((condition, nonzero)) = condition {
                    let test = condition_test(*condition, *nonzero, registers);
                    state.advance(result, next);
                    writeln!(result, "if {test} {{ {leave} }}").unwrap();
                } else {
                    writeln!(result, "{leave}").unwrap();
                }
            }
            Step::Call { condition, .. } => {
                let (Some(depth), Some(stack)) = (state.depth, state.stack) else {
                    unreachable!("validated DXBC subroutine");
                };
                let pc = state.pc;
                state.advance(result, next);
                let test = condition.map_or_else(String::new, |(condition, nonzero)| {
                    let test = condition_test(condition, nonzero, registers);
                    format!(" && ({test})")
                });
                writeln!(result, "if {depth} < 32u{test} {{ {stack}[{depth}] = {pc}; {depth} += 1u; {pc} = {target}u; }}").unwrap();
            }
            Step::Switch(source) => {
                let selector = source_bits(*source, registers);
                writeln!(result, "switch {selector}.x {{").unwrap();
                let mut has_default = false;
                for (target, labels) in &self.cases[&index] {
                    case_label(result, labels);
                    has_default |= labels.contains(&None);
                    state.advance(result, *target);
                    result.push_str("}\n");
                }
                if !has_default {
                    writeln!(result, "default: {{ {} = {target}u; }}", state.pc).unwrap();
                }
                result.push_str("}\n");
            }
            Step::Discard { condition, nonzero } => {
                let test = condition_test(*condition, *nonzero, registers);
                writeln!(result, "if {test} {{ {discard} }}").unwrap();
                state.advance(result, next);
            }
            Step::Else
            | Step::EndIf
            | Step::Loop { .. }
            | Step::EndLoop
            | Step::SwitchCases(_)
            | Step::EndSwitch
            | Step::Jump { .. } => state.advance(result, target),
            _ => return false,
        }
        true
    }
}

pub(super) struct State {
    pub pc: &'static str,
    depth: Option<&'static str>,
    stack: Option<&'static str>,
    quad: bool,
}

impl State {
    pub(super) fn scalar(program: &Program) -> Self {
        let calls = !program.subroutines.is_empty();
        Self {
            pc: "dx_pc",
            depth: calls.then_some("dx_depth"),
            stack: calls.then_some("dx_returns"),
            quad: false,
        }
    }

    pub(super) fn quad() -> Self {
        Self {
            pc: "dx_pc[dx_lane]",
            depth: Some("dx_depth[dx_lane]"),
            stack: Some("dx_returns[dx_lane]"),
            quad: true,
        }
    }

    pub(super) fn declare(&self, result: &mut String) {
        if self.quad {
            result.push_str("var dx_pc = vec4<u32>(0u);\nvar dx_depth = vec4<u32>(0u);\nvar dx_returns: array<array<u32, 32>, 4>;\n");
        } else {
            result.push_str("var dx_pc = 0u;\n");
            if self.depth.is_some() {
                result.push_str("var dx_depth = 0u;\nvar dx_returns: array<u32, 32>;\n");
            }
        }
    }

    pub(super) fn advance(&self, result: &mut String, target: usize) {
        writeln!(result, "{} = {target}u;", self.pc).unwrap();
    }

    fn choose(&self, result: &mut String, condition: String, other: usize, target: usize) {
        writeln!(
            result,
            "{} = select({other}u, {target}u, {condition});",
            self.pc
        )
        .unwrap();
    }
}

pub(super) fn emit_scalar(
    result: &mut String,
    shader: &Shader,
    discard: &str,
    registers: Registers,
) {
    let state = State::scalar(&shader.program);
    let flow = Flow::new(&shader.program);
    let steps = &shader.program.instructions;
    state.declare(result);
    writeln!(result, "while dx_pc < {}u {{\nswitch dx_pc {{", steps.len()).unwrap();
    for (index, step) in steps.iter().enumerate() {
        writeln!(result, "case {index}u: {{").unwrap();
        if !flow.control(result, index, step, discard, registers, &state) {
            emit_action(result, shader, index, step, registers);
            state.advance(result, index + 1);
        }
        result.push_str("}\n");
    }
    result.push_str("default: {}\n}\n}\n");
}

fn condition_test(source: Source, nonzero: bool, registers: Registers) -> String {
    let value = source_bits(source, registers);
    let sign = if nonzero { "!=" } else { "==" };
    format!("{value}.x {sign} 0u")
}
