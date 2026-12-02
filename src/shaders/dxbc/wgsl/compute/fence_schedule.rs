use super::super::{
    emit_action, emit_program_temporaries,
    flow::{Flow, State},
};
use super::{Shader, Stage};
use crate::shaders::dxbc::tokens::Step;
use std::fmt::Write;

pub(super) fn emit(result: &mut String, shader: &Shader) {
    let program = &shader.program;
    let steps = &program.instructions;
    let end = steps.len();
    let flow = Flow::new(program);
    let state = State::scalar(program);
    let registers = Stage::Compute.into();
    let borrow = program.fence_scratch_in_shared();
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
    result.push_str("loop {\n");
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
    writeln!(
        result,
        "atomicMax(&{scratch}[1], dx_pc | runnable);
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
    writeln!(result, "if first == {end}u {{ break; }}").unwrap();
    if rendezvous {
        // Divergent group synchronization has undefined results. Do not stall an
        // otherwise idle workgroup when retired lanes cannot reach the collective.
        writeln!(result, "if last <= {end}u && first != last {{ break; }}").unwrap();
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
