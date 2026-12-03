use super::super::{
    emit_action, emit_program_temporaries,
    flow::{Flow, State},
};
use super::{Shader, Stage};
use crate::shaders::dxbc::tokens::{AtomicTarget, Op, Program, Step};
use std::fmt::Write;

const ORDERED_SCRATCH_WORDS: u32 = 3;

pub(super) fn borrows_shared(program: &Program, ordered_images: bool) -> bool {
    if ordered_images {
        program.shared_words >= ORDERED_SCRATCH_WORDS
    } else {
        program.fence_scratch_in_shared()
    }
}

pub(super) fn scratch_words(program: &Program, ordered_images: bool) -> u32 {
    if borrows_shared(program, ordered_images) {
        0
    } else if ordered_images {
        ORDERED_SCRATCH_WORDS
    } else if program.schedule_fences {
        2
    } else {
        0
    }
}

fn accesses_texture(step: &Step) -> bool {
    match step {
        Step::Atomic(atomic) => matches!(atomic.target, AtomicTarget::Texture(_)),
        Step::StoreTyped { .. } => true,
        Step::Write(instruction) => matches!(instruction.operation, Op::LoadTyped),
        _ => false,
    }
}

pub(super) fn emit(result: &mut String, shader: &Shader, ordered_images: bool) {
    let program = &shader.program;
    let steps = &program.instructions;
    let end = steps.len();
    let flow = Flow::new(program);
    let state = State::scalar(program);
    let registers = Stage::Compute.into();
    let borrow = borrows_shared(program, ordered_images);
    let scratch = if borrow {
        "cs_shared"
    } else {
        "cs_fence_schedule"
    };
    emit_program_temporaries(result, shader);
    state.declare(result);
    let rendezvous = steps.iter().any(|step| {
        matches!(
            step,
            Step::Barrier {
                rendezvous: true,
                ..
            }
        )
    });
    let lanes = program.workgroup_size.unwrap().into_iter().product::<u32>();
    if ordered_images {
        result.push_str("var dx_texture_turn = 0u;\n");
    }
    result.push_str("loop {\n");
    if borrow {
        result.push_str("var saved = vec2<u32>();\n");
        if ordered_images {
            result.push_str("var saved_texture_turn = 0u;\n");
        }
    }
    result.push_str("if cs_index == 0u {\n");
    if borrow {
        result
            .push_str("saved = vec2<u32>(atomicLoad(&cs_shared[0]), atomicLoad(&cs_shared[1]));\n");
        if ordered_images {
            result.push_str("saved_texture_turn = atomicLoad(&cs_shared[2]);\n");
        }
    }
    if ordered_images {
        writeln!(result, "atomicStore(&{scratch}[2], {lanes}u);").unwrap();
    }
    writeln!(
        result,
        "atomicStore(&{scratch}[0], {end}u);
atomicStore(&{scratch}[1], 0u);
}}
workgroupBarrier();
atomicMin(&{scratch}[0], dx_pc);"
    )
    .unwrap();
    if rendezvous {
        result.push_str("var runnable = 0x80000000u;\nswitch dx_pc {\ncase ");
        for (pc, step) in steps.iter().enumerate() {
            if matches!(
                step,
                Step::Barrier {
                    rendezvous: true,
                    ..
                }
            ) {
                write!(result, "{pc}u, ").unwrap();
            }
        }
        writeln!(result, "{end}u: {{ runnable = 0u; }}\ndefault: {{}}\n}}").unwrap();
    } else {
        result.push_str("let runnable = 0u;\n");
    }
    writeln!(result, "atomicMax(&{scratch}[1], dx_pc | runnable);").unwrap();
    if ordered_images {
        // Only the selected lane may touch a storage texture in this round.
        // Rotate priority so a lane in a loop cannot starve its peers.
        result.push_str("var texture_pending = false;\nswitch dx_pc {\ncase ");
        for (pc, _) in steps
            .iter()
            .enumerate()
            .filter(|(_, step)| accesses_texture(step))
        {
            write!(result, "{pc}u, ").unwrap();
        }
        writeln!(
            result,
            "{end}u: {{ texture_pending = dx_pc != {end}u; }}
default: {{}}
}}
if texture_pending {{
    atomicMin(&{scratch}[2], (cs_index + {lanes}u - dx_texture_turn) % {lanes}u);
}}
let texture_rank = workgroupUniformLoad(&{scratch}[2]);
let texture_owner = (dx_texture_turn + texture_rank) % {lanes}u;
if texture_rank < {lanes}u {{ dx_texture_turn = (texture_owner + 1u) % {lanes}u; }}"
        )
        .unwrap();
    }
    writeln!(
        result,
        "let first = workgroupUniformLoad(&{scratch}[0]);
let last = workgroupUniformLoad(&{scratch}[1]);"
    )
    .unwrap();
    if borrow {
        result.push_str(
            "if cs_index == 0u {
atomicStore(&cs_shared[0], saved.x);
atomicStore(&cs_shared[1], saved.y);
",
        );
        if ordered_images {
            result.push_str("atomicStore(&cs_shared[2], saved_texture_turn);\n");
        }
        result.push_str("}\nworkgroupBarrier();\n");
    }
    // A guest lane may exit independently. Every physical lane keeps participating in
    // collectives until all guest lanes exit. A thread-group sync only releases all
    // lanes at the same rendezvous.
    writeln!(result, "if first == {end}u {{ break; }}").unwrap();
    if rendezvous {
        // Divergent group synchronization has undefined results. Do not stall an
        // otherwise idle workgroup when retired lanes cannot reach the collective.
        writeln!(result, "if last <= {end}u && first != last {{ break; }}").unwrap();
    }
    if ordered_images {
        result.push_str("if !texture_pending || cs_index == texture_owner {\n");
    }
    result.push_str("switch dx_pc {\n");
    for (pc, step) in steps.iter().enumerate() {
        writeln!(result, "case {pc}u: {{").unwrap();
        if let Step::Barrier { rendezvous, .. } = step {
            let next = pc + 1;
            if *rendezvous {
                writeln!(result, "if first == last {{ dx_pc = {next}u; }}").unwrap();
            } else {
                state.advance(result, next);
            }
        } else if !flow.control(result, pc, step, "discard;", registers, &state) {
            emit_action(result, shader, pc, step, registers);
            state.advance(result, pc + 1);
        }
        result.push_str("}\n");
    }
    result.push_str("default: {}\n}\n");
    if ordered_images {
        writeln!(
            result,
            "}}\nif texture_rank < {lanes}u {{ textureBarrier(); }}"
        )
        .unwrap();
    }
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
