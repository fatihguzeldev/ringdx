use super::super::{case_label, emit_action, emit_program_temporaries};
use super::{Shader, Stage, source_bits};
use crate::shaders::dxbc::tokens::{Source, Step};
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

struct Flow<'a> {
    targets: Vec<usize>,
    cases: BTreeMap<usize, Cases<'a>>,
}

impl<'a> Flow<'a> {
    fn new(steps: &'a [Step]) -> Self {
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
                Step::Loop => {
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
                Step::Return(_) => targets[pc] = steps.len(),
                _ => {}
            }
        }
        Self { targets, cases }
    }
}

pub(super) fn emit(result: &mut String, shader: &Shader) {
    let program = &shader.program;
    let steps = &program.instructions;
    let end = steps.len();
    let flow = Flow::new(steps);
    let borrow = program.fence_scratch_in_shared();
    let scratch = if borrow {
        "cs_shared"
    } else {
        "cs_fence_schedule"
    };
    emit_program_temporaries(result, shader);
    result.push_str("var cs_pc = 0u;\nloop {\n");
    if borrow {
        result.push_str("var saved = vec2<u32>();\n");
    }
    result.push_str("if cs_index == 0u {\n");
    if borrow {
        result
            .push_str("saved = vec2<u32>(atomicLoad(&cs_shared[0]), atomicLoad(&cs_shared[1]));\n");
    }
    writeln!(
        result,
        "atomicStore(&{scratch}[0], {end}u);
atomicStore(&{scratch}[1], 0u);
}}
workgroupBarrier();
atomicMin(&{scratch}[0], cs_pc);
atomicMax(&{scratch}[1], cs_pc);
let first = workgroupUniformLoad(&{scratch}[0]);
let last = workgroupUniformLoad(&{scratch}[1]);"
    )
    .unwrap();
    if borrow {
        result.push_str(
            "if cs_index == 0u {
atomicStore(&cs_shared[0], saved.x);
atomicStore(&cs_shared[1], saved.y);
}
workgroupBarrier();\n",
        );
    }
    // A guest lane may exit independently. Every physical lane keeps participating in
    // collectives until all guest lanes exit. A thread-group sync only releases all
    // lanes at the same rendezvous.
    writeln!(result, "if first == {end}u {{ break; }}\nswitch cs_pc {{").unwrap();
    for (pc, step) in steps.iter().enumerate() {
        let target = flow.targets[pc];
        writeln!(result, "case {pc}u: {{").unwrap();
        match step {
            Step::If { condition, nonzero } => {
                emit_jump(result, condition, *nonzero, target, pc + 1);
            }
            Step::Jump {
                condition: Some((condition, nonzero)),
                ..
            }
            | Step::Return(Some((condition, nonzero))) => {
                emit_jump(result, condition, *nonzero, pc + 1, target);
            }
            Step::Switch(source) => {
                let selector = source_bits(*source, Stage::Compute);
                writeln!(result, "switch {selector}.x {{").unwrap();
                let mut has_default = false;
                for (target, labels) in &flow.cases[&pc] {
                    case_label(result, labels);
                    has_default |= labels.contains(&None);
                    writeln!(result, "cs_pc = {target}u;\n}}").unwrap();
                }
                if !has_default {
                    writeln!(result, "default: {{ cs_pc = {target}u; }}").unwrap();
                }
                result.push_str("}\n");
            }
            Step::Barrier { rendezvous, .. } if *rendezvous => {
                writeln!(result, "if first == last {{ cs_pc = {target}u; }}").unwrap();
            }
            Step::Else
            | Step::EndIf
            | Step::Loop
            | Step::EndLoop
            | Step::SwitchCases(_)
            | Step::EndSwitch
            | Step::Jump { .. }
            | Step::Return(_)
            | Step::Barrier { .. } => {
                writeln!(result, "cs_pc = {target}u;").unwrap();
            }
            _ => {
                emit_action(result, shader, pc, step, Stage::Compute.into());
                writeln!(result, "cs_pc = {target}u;").unwrap();
            }
        }
        result.push_str("}\n");
    }
    result.push_str("default: {}\n}\n");
    // Fences go between scheduled instructions, under uniform workgroup control.
    if steps
        .iter()
        .any(|step| matches!(step, Step::Barrier { storage: true, .. }))
    {
        result.push_str("storageBarrier();\n");
        if program.has_storage_textures() {
            result.push_str("textureBarrier();\n");
        }
    }
    if borrow {
        result.push_str("workgroupBarrier();\n");
    }
    result.push_str("}\n");
}

fn emit_jump(result: &mut String, source: &Source, nonzero: bool, other: usize, target: usize) {
    let value = source_bits(*source, Stage::Compute);
    let sign = if nonzero { "!=" } else { "==" };
    writeln!(
        result,
        "cs_pc = select({other}u, {target}u, {value}.x {sign} 0u);"
    )
    .unwrap();
}
