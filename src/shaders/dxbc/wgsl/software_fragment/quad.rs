use super::super::{
    BITS, FLOAT, Registers, case_label, emit_action,
    flow::{Flow, State},
    source_bits,
};
use crate::shaders::dxbc::{
    Shader,
    tokens::{Op, Source, Step},
};
use std::fmt::Write;

mod packing;

struct Block {
    index: usize,
    iteration: bool,
}

pub(super) fn emit(result: &mut String, shader: &Shader) {
    if shader
        .program
        .instructions
        .iter()
        .any(|step| matches!(step, Step::Switch(_)))
    {
        result.push_str(
            "fn dx_case_mask(cases: vec4<u32>, target_case: u32) -> u32 {
    let lanes = select(vec4<u32>(0u), vec4<u32>(1u, 2u, 4u, 8u), cases == vec4<u32>(target_case));
    return lanes.x | lanes.y | lanes.z | lanes.w;
}\n",
        );
    }
    let interpolation = if shader.pulls_interpolation() {
        ", dx_interpolation: array<SoftwareInterpolation,4>"
    } else {
        ""
    };
    writeln!(result, "fn dx_software_fragment(inputs: array<array<{BITS}, 32>, 4>, interpolated_depth: f32, input_coverage: vec4<u32>, dx_active: u32{interpolation}) -> DxSoftwareFragment {{").unwrap();
    for (slot, &read) in shader.program.input_read.iter().enumerate() {
        if read != 0 {
            writeln!(result, "let v{slot} = array(inputs[0][{slot}], inputs[1][{slot}], inputs[2][{slot}], inputs[3][{slot}]);").unwrap();
        }
    }
    for (slot, &mask) in shader.program.declared_outputs.iter().enumerate() {
        if mask != 0 {
            writeln!(result, "var o{slot}: array<{BITS}, 4>;").unwrap();
        }
    }
    if shader.program.depth_output.is_some() {
        writeln!(result, "var o_depth: array<{BITS}, 4>;").unwrap();
    }
    if shader.program.output_coverage {
        writeln!(result, "var o_coverage = array({BITS}(0xffffffffu), {BITS}(0xffffffffu), {BITS}(0xffffffffu), {BITS}(0xffffffffu));").unwrap();
    }
    if shader.program.output_stencil_ref {
        writeln!(result, "var o_stencil_ref: array<{BITS}, 4>;").unwrap();
    }
    let packed = packing::pack(&shader.program);
    let (instructions, temporaries) = packed.as_ref().map_or(
        (&shader.program.instructions, shader.program.temporaries),
        |(code, count)| (code, *count),
    );
    for temp in 0..temporaries {
        writeln!(result, "var r{temp}: array<{BITS}, 4>;").unwrap();
    }
    for array in &shader.program.temp_arrays {
        let bank = array.bank;
        let registers = array.registers;
        writeln!(result, "var x{bank}: array<array<{BITS}, {registers}>, 4>;").unwrap();
        writeln!(result, "let x{bank}_count = {registers}u;").unwrap();
    }
    let registers = Registers::pixel_lane("dx_lane");
    result.push_str("var dx_survives = 15u;\n");
    if !shader.program.subroutines.is_empty() {
        emit_subroutines(result, shader, registers);
        return;
    }
    if shader.uses_pixel_waves() {
        result.push_str("let dx_bits = select(vec4u(0u), vec4u(1u, 2u, 4u, 8u), input_coverage != vec4u(0u));\nlet dx_covered = dx_bits.x | dx_bits.y | dx_bits.z | dx_bits.w;\n");
    }
    result.push_str("var dx_mask = 15u;\nvar dx_executing = 15u;\n");
    let mut branches = Vec::new();
    let mut blocks = Vec::new();
    // Keep all four register files through reconvergence. A discarded or
    // uncovered lane can contribute derivatives, while only the owner can
    // modify a UAV.
    for (i, step) in instructions.iter().enumerate() {
        match step {
            Step::If { condition, nonzero } => {
                result.push_str("{\n");
                writeln!(result, "let dx_parent{i} = dx_mask;").unwrap();
                condition_mask(result, i, *condition, *nonzero, registers);
                writeln!(result, "dx_mask = dx_condition{i};").unwrap();
                branches.push(i);
            }
            Step::Else => {
                let branch = branches.last().unwrap();
                writeln!(
                    result,
                    "dx_mask = dx_parent{branch} & ~dx_condition{branch} & {};",
                    live(&blocks)
                )
                .unwrap();
            }
            Step::EndIf => {
                let branch = branches.pop().unwrap();
                writeln!(
                    result,
                    "dx_mask = dx_parent{branch} & {};\n}}",
                    live(&blocks)
                )
                .unwrap();
            }
            Step::Loop { .. } => {
                writeln!(result, "{{\nlet dx_before{i} = dx_mask;\nvar dx_pending{i} = dx_mask;\nwhile dx_pending{i} != 0u {{\nvar dx_current{i} = dx_pending{i};\ndx_mask = dx_current{i};").unwrap();
                blocks.push(Block {
                    index: i,
                    iteration: true,
                });
            }
            Step::EndLoop => {
                let index = blocks.pop().unwrap().index;
                writeln!(
                    result,
                    "}}\ndx_mask = dx_before{index} & {};\n}}",
                    live(&blocks)
                )
                .unwrap();
            }
            Step::Switch(source) => {
                emit_case_selection(result, shader, i, *source, registers);
                blocks.push(Block {
                    index: i,
                    iteration: false,
                });
            }
            Step::SwitchCases(_) => {
                let index = blocks.last().unwrap().index;
                let outer = live(&blocks[..blocks.len() - 1]);
                writeln!(result, "dx_current{index} = dx_before{index} & {outer} & dx_case_mask(dx_cases{index}, {i}u);\ndx_mask = dx_current{index};").unwrap();
            }
            Step::EndSwitch => {
                let index = blocks.pop().unwrap().index;
                writeln!(
                    result,
                    "dx_mask = dx_before{index} & {};\n}}",
                    live(&blocks)
                )
                .unwrap();
            }
            Step::Jump { exits, condition } => {
                if let Some((condition, nonzero)) = condition {
                    condition_mask(result, i, *condition, *nonzero, registers);
                } else {
                    writeln!(result, "let dx_condition{i} = dx_mask;").unwrap();
                }
                let target = blocks
                    .iter()
                    .rposition(|block| *exits || block.iteration)
                    .unwrap();
                let Block { index, iteration } = blocks[target];
                if *exits && iteration {
                    writeln!(result, "dx_pending{index} &= ~dx_condition{i};").unwrap();
                }
                for Block { index, .. } in &blocks[target..] {
                    writeln!(result, "dx_current{index} &= ~dx_condition{i};").unwrap();
                }
                writeln!(result, "dx_mask &= ~dx_condition{i};").unwrap();
            }
            Step::Discard { condition, nonzero } => {
                condition_mask(result, i, *condition, *nonzero, registers);
                writeln!(result, "dx_survives &= ~dx_condition{i};").unwrap();
            }
            Step::Return(condition) => {
                if let Some((condition, nonzero)) = condition {
                    condition_mask(result, i, *condition, *nonzero, registers);
                } else {
                    writeln!(result, "let dx_condition{i} = dx_mask;").unwrap();
                }
                writeln!(
                    result,
                    "dx_executing &= ~dx_condition{i};\ndx_mask &= ~dx_condition{i};"
                )
                .unwrap();
                for Block { index, .. } in blocks.iter().filter(|block| block.iteration) {
                    writeln!(result, "dx_pending{index} &= ~dx_condition{i};\ndx_current{index} &= ~dx_condition{i};").unwrap();
                }
            }
            Step::Feedback(_)
            | Step::Atomic(_)
            | Step::Counter { .. }
            | Step::Store { .. }
            | Step::StoreTyped { .. } => {
                result.push_str("{\n");
                emit_quad_values(result, step, registers);
                result.push_str("if (dx_mask & dx_survives & (1u << dx_active)) != 0u {\nlet dx_lane = dx_active;\n");
                emit_action(result, shader, i, step, registers);
                result.push_str("}\n}\n");
            }
            _ => {
                result.push_str("{\n");
                emit_quad_values(result, step, registers);
                result.push_str("for (var dx_lane = 0u; dx_lane < 4u; dx_lane++) {\nif (dx_mask & (1u << dx_lane)) != 0u {\n");
                emit_action(result, shader, i, step, registers);
                result.push_str("}\n}\n}\n");
            }
        }
    }
}

fn emit_subroutines(result: &mut String, shader: &Shader, registers: Registers) {
    let flow = Flow::new(&shader.program);
    let state = State::quad();
    let end = shader.program.instructions.len();
    state.declare(result);
    // Finish the current call before advancing its caller. Within a frame, the
    // earlier instruction orders branch arms and keeps loop exits reconvergent.
    writeln!(
        result,
        "loop {{
let parked = vec4<u32>({end}u);
let depth = select(vec4<u32>(0u), dx_depth, dx_pc < parked);
let deepest = max(max(depth.x, depth.y), max(depth.z, depth.w));
let eligible = select(parked, dx_pc, dx_depth == vec4<u32>(deepest));
let next = min(min(eligible.x, eligible.y), min(eligible.z, eligible.w));
if next == {end}u {{ break; }}
switch next {{"
    )
    .unwrap();
    for (index, step) in shader.program.instructions.iter().enumerate() {
        writeln!(result, "case {index}u: {{").unwrap();
        let writes_uav = matches!(
            step,
            Step::Feedback(_)
                | Step::Atomic(_)
                | Step::Counter { .. }
                | Step::Store { .. }
                | Step::StoreTyped { .. }
        );
        emit_quad_values(result, step, registers);
        result.push_str(
            "for (var dx_lane = 0u; dx_lane < 4u; dx_lane++) {\nif eligible[dx_lane] == next {\n",
        );
        if !flow.control(
            result,
            index,
            step,
            "dx_survives &= ~(1u << dx_lane);",
            registers,
            &state,
        ) {
            if writes_uav {
                result.push_str(
                    "if dx_lane == dx_active && (dx_survives & (1u << dx_lane)) != 0u {\n",
                );
            }
            emit_action(result, shader, index, step, registers);
            if writes_uav {
                result.push_str("}\n");
            }
            state.advance(result, index + 1);
        }
        result.push_str("}\n}\n}\n");
    }
    result.push_str("default: {}\n}\n}\n");
}

fn emit_quad_values(result: &mut String, step: &Step, registers: Registers) {
    if let Step::Write(inst) = step
        && let Op::Wave(op) = inst.operation
    {
        return super::wave::prepare(result, op, &inst.sources[..inst.source_count], registers);
    }
    let (source, operation) = match step {
        Step::Feedback(write) if write.implicit() => (write.uv, None),
        Step::Write(inst) if inst.operation.needs_quad() => (inst.sources[0], Some(inst.operation)),
        _ => return,
    };
    // Snapshot all lanes before writing aliased destinations. Quad reads
    // preserve raw bits, even integers that would encode NaNs as floats.
    let bits = source_bits(source, registers);
    let (ty, value) = match operation {
        Some(Op::QuadRead(_)) => (BITS, bits),
        Some(Op::Derivative(_)) => (FLOAT, format!("dx_float({bits})")),
        _ => (FLOAT, format!("bitcast<{FLOAT}>({bits})")),
    };
    writeln!(result, "var dx_quad_values: array<{ty}, 4>;\nfor (var dx_lane = 0u; dx_lane < 4u; dx_lane++) {{\ndx_quad_values[dx_lane] = {value};\n}}").unwrap();
}

fn live(blocks: &[Block]) -> String {
    let mut expression = "dx_executing".to_owned();
    for block in blocks {
        write!(expression, " & dx_current{}", block.index).unwrap();
    }
    expression
}

fn emit_case_selection(
    result: &mut String,
    shader: &Shader,
    index: usize,
    selector: Source,
    registers: Registers,
) {
    let bits = source_bits(selector, registers);
    writeln!(result, "{{\nlet dx_before{index} = dx_mask;\nvar dx_current{index} = dx_mask;\nvar dx_cases{index} = vec4<u32>(0xffffffffu);\nfor (var dx_lane = 0u; dx_lane < 4u; dx_lane++) {{\nswitch {bits}.x {{").unwrap();
    let mut depth = 0;
    let mut default = false;
    for (case, step) in shader
        .program
        .instructions
        .iter()
        .enumerate()
        .skip(index + 1)
    {
        match step {
            Step::Switch(_) => depth += 1,
            Step::EndSwitch if depth == 0 => break,
            Step::EndSwitch => depth -= 1,
            Step::SwitchCases(values) if depth == 0 => {
                case_label(result, values);
                writeln!(result, "dx_cases{index}[dx_lane] = {case}u;\n}}").unwrap();
                default |= values.contains(&None);
            }
            _ => {}
        }
    }
    if !default {
        result.push_str("default: {}\n");
    }
    result.push_str("}\n}\n");
}

fn condition_mask(
    result: &mut String,
    index: usize,
    condition: Source,
    nonzero: bool,
    registers: Registers,
) {
    let bits = source_bits(condition, registers);
    let test = if nonzero { "!=" } else { "==" };
    writeln!(result, "var dx_condition{index} = 0u;\nfor (var dx_lane = 0u; dx_lane < 4u; dx_lane++) {{\nif {bits}.x {test} 0u {{ dx_condition{index} |= 1u << dx_lane; }}\n}}\ndx_condition{index} &= dx_mask;").unwrap();
}
