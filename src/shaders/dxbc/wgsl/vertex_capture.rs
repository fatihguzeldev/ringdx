use super::{
    compute, emit_constants, emit_numeric_helpers, emit_program, emit_registers, emit_unpack,
};
use crate::shaders::dxbc::{
    PackedUavs, Shader, StorageAccess, StorageKind, StorageUse, SystemValue,
};
use std::{fmt::Write, ops::Range};

pub(in crate::shaders::dxbc) const INPUT: StorageUse = StorageUse {
    slot: 0,
    access: StorageAccess::ReadOnly,
    kind: StorageKind::Structured { stride: 16 },
};
pub(in crate::shaders::dxbc) const OUTPUT: StorageUse = StorageUse {
    slot: 0,
    access: StorageAccess::ReadWrite,
    kind: StorageKind::Structured { stride: 16 },
};

pub(in crate::shaders::dxbc) fn emit_vertex_capture(
    vertex: &Shader,
    input: StorageUse,
    output: StorageUse,
    packed_uavs: Option<&PackedUavs>,
) -> (String, Range<usize>) {
    let (input_registers, output_registers) = vertex.capture_registers();
    let mut result = String::new();
    emit_constants(&mut result, vertex);
    super::textures::emit(&mut result, &[vertex], vertex.uses_texture_load());
    emit_numeric_helpers(&mut result, &[vertex]);
    let (wave_inputs, wave_init) = super::pixel_wave::compute_inputs(&mut result, &[vertex]);
    let srv_source = compute::emit_capture_storage(&mut result, vertex, packed_uavs);
    compute::emit_storage(&mut result, input);
    compute::emit_storage(&mut result, output);
    let in_stride = input_registers + 1;
    writeln!(result,
        "@compute @workgroup_size(64)
         fn compute_main(@builtin(global_invocation_id) id: vec3<u32>, @builtin(num_workgroups) grid: vec3<u32>{wave_inputs}) {{ {wave_init}
           let record = id.x + grid.x * 64u * (id.y + grid.y * id.z);
           if record >= cs_bounds[{}].y / {}u || record >= cs_bounds[{}].y / {}u {{ return; }}
           let input = record * {in_stride}u;
           let output = record * {output_registers}u;",
        input.bounds_index(), in_stride * 4, output.bounds_index(), output_registers * 4).unwrap();
    if vertex.reads_system_value(SystemValue::VertexId)
        || vertex.reads_system_value(SystemValue::InstanceId)
    {
        writeln!(
            result,
            "let system = cs_load{}(input + {input_registers}u, 0u, 3u);",
            input.binding()
        )
        .unwrap();
    }
    emit_registers(&mut result, vertex);
    for attribute in &vertex.input {
        let slot = attribute.location;
        let read = vertex.program.input_read[slot as usize] & attribute.mask;
        if read == 0 {
            continue;
        }
        match attribute.system_value {
            SystemValue::VertexId => {
                emit_unpack(&mut result, attribute, "system.x", read, attribute.mask)
            }
            SystemValue::InstanceId => {
                emit_unpack(&mut result, attribute, "system.y", read, attribute.mask)
            }
            SystemValue::Arbitrary => writeln!(
                result,
                "v{slot} = cs_load{}(input + {slot}u, 0u, {read}u);",
                input.binding()
            )
            .unwrap(),
            _ => unreachable!(),
        }
    }

    emit_program(&mut result, vertex);
    for (slot, mask) in vertex.program.declared_outputs.iter().copied().enumerate() {
        if mask != 0 {
            writeln!(
                result,
                "cs_store{}(output + {slot}u, 0u, o{slot}, 4u);",
                output.binding()
            )
            .unwrap();
        }
    }
    result.push_str("}\n");
    (result, srv_source)
}
