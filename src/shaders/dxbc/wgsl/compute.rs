use super::{BITS, emit_constants, emit_numeric_helpers, emit_program, lane, source_bits};
use crate::shaders::dxbc::{
    STORAGE_BOUNDS_BINDING, STORAGE_COUNTERS_BINDING, Shader, Stage, StorageAccess, StorageKind,
    StorageUse,
    tokens::{ComputeInput, Source, Storage},
};
use std::fmt::Write;

mod atomic;
pub(super) use atomic::evaluate as evaluate_atomic;

fn input(input: ComputeInput) -> (&'static str, &'static str, &'static str) {
    match input {
        ComputeInput::Dispatch => ("global_invocation_id", "cs_dispatch", "vec3<u32>"),
        ComputeInput::Group => ("workgroup_id", "cs_group", "vec3<u32>"),
        ComputeInput::Local => ("local_invocation_id", "cs_local", "vec3<u32>"),
        ComputeInput::Index => ("local_invocation_index", "cs_index", "u32"),
    }
}

pub(super) fn input_vector(kind: ComputeInput) -> String {
    let (_, name, _) = input(kind);
    if kind == ComputeInput::Index {
        format!("{BITS}({name}, 0u, 0u, 0u)")
    } else {
        format!("{BITS}({name}, 0u)")
    }
}

pub(super) fn storage_address(address: Source, offset: Option<Source>) -> (String, String) {
    (
        format!("{}.x", source_bits(address, Stage::Compute)),
        offset.map_or_else(
            || "0u".into(),
            |offset| format!("{}.x", source_bits(offset, Stage::Compute)),
        ),
    )
}

pub(super) fn storage_load(shader: &Shader, sources: &[Source], mask: u8) -> String {
    let resource = sources.last().unwrap();
    let binding = storage_label(shader.program.storage_at(resource.register).unwrap());
    let (address, offset) = storage_address(sources[0], (sources.len() == 3).then(|| sources[1]));
    let read = resource
        .swizzle
        .iter()
        .enumerate()
        .fold(0, |read, (i, &lane)| {
            if mask & (1 << i) != 0 {
                read | (1 << lane)
            } else {
                read
            }
        });
    let swizzle: String = resource.swizzle.into_iter().map(lane).collect();
    format!("cs_load{binding}({address}, {offset}, {read}u).{swizzle}")
}

pub(super) fn storage_label(storage: Storage) -> String {
    match storage {
        Storage::External(storage) => storage.binding().to_string(),
        Storage::Shared(storage) => format!("_g{}", storage.slot),
    }
}

pub(super) fn emit_storage(result: &mut String, storage: StorageUse) {
    emit_storage_buffer(result, storage, false);
}

fn emit_storage_buffer(result: &mut String, storage: StorageUse, atomic: bool) {
    let binding = storage.binding();
    let index = storage.bounds_index();
    let access = if storage.access == StorageAccess::ReadOnly {
        "read"
    } else {
        "read_write"
    };
    let word = if atomic { "atomic<u32>" } else { "u32" };
    writeln!(
        result,
        "@group(0) @binding({binding}) var<storage, {access}> cs_buffer{binding}: array<{word}>;"
    )
    .unwrap();
    emit_access(
        result,
        &binding.to_string(),
        &format!("cs_buffer{binding}"),
        &format!("cs_bounds[{index}]"),
        storage.kind,
        storage.access == StorageAccess::ReadWrite,
        atomic,
    );
}

fn emit_access(
    result: &mut String,
    binding: &str,
    buffer: &str,
    bounds: &str,
    kind: StorageKind,
    writable: bool,
    atomic: bool,
) {
    writeln!(result, "fn cs_range{binding}(address: u32, offset: u32) -> vec2<u32> {{\n    let bounds = {bounds};").unwrap();
    match kind {
        StorageKind::Raw => write!(
            result,
            "    let word = address >> 2u;
    if word >= bounds.y {{ return vec2<u32>(0u); }}
    return vec2<u32>(bounds.x + word, bounds.y - word);
}}\n"
        )
        .unwrap(),
        StorageKind::Structured { stride } => {
            let stride = stride / 4;
            writeln!(
                result,
                "    let word = offset >> 2u;
    if address >= bounds.y / {stride}u || word >= {stride}u {{ return vec2<u32>(0u); }}
    return vec2<u32>(bounds.x + address * {stride}u + word, {stride}u - word);
}}"
            )
            .unwrap();
        }
    }
    let item = format!("{buffer}[span.x + lane]");
    let read = if atomic {
        format!("atomicLoad(&{item})")
    } else {
        item.clone()
    };
    writeln!(
        result,
        "fn cs_load{binding}(address: u32, offset: u32, mask: u32) -> {BITS} {{
    let span = cs_range{binding}(address, offset);
    var value = {BITS}(0u);
    for (var lane = 0u; lane < min(4u, span.y); lane++) {{
        if ((1u << lane) & mask) != 0u {{ value[lane] = {read}; }}
    }}
    return value;
}}"
    )
    .unwrap();
    if writable {
        let write = if atomic {
            format!("atomicStore(&{item}, value[lane]);")
        } else {
            format!("{item} = value[lane];")
        };
        writeln!(
            result,
            "fn cs_store{binding}(address: u32, offset: u32, value: {BITS}, count: u32) {{
    let span = cs_range{binding}(address, offset);
    for (var lane = 0u; lane < min(count, span.y); lane++) {{
        {write}
    }}
}}"
        )
        .unwrap();
    }
}

pub(in crate::shaders::dxbc) fn emit_compute(shader: &Shader) -> String {
    let program = &shader.program;
    let atomics = atomic::uses(shader);
    let mut result = String::new();
    emit_constants(&mut result, shader);
    super::textures::emit(&mut result, &[shader], shader.uses_texture_load());
    if !program.storage.is_empty() {
        writeln!(result, "@group(0) @binding({STORAGE_BOUNDS_BINDING}) var<uniform> cs_bounds: array<{BITS}, 136>;").unwrap();
        for &storage in &program.storage {
            let binding = storage.binding();
            let operations = atomics.get(&Some(binding));
            emit_storage_buffer(&mut result, storage, operations.is_some());
            if let Some(operations) = operations {
                atomic::emit(
                    &mut result,
                    &binding.to_string(),
                    &format!("cs_buffer{binding}"),
                    operations,
                );
            }
        }
    }
    if program
        .counters
        .iter()
        .any(|counter| counter.increment.is_some())
    {
        writeln!(result, "@group(0) @binding({STORAGE_COUNTERS_BINDING}) var<storage, read_write> cs_counters: array<atomic<u32>, 8>;").unwrap();
        result.push_str(
            "fn cs_increment(slot: u32) -> u32 {
    if cs_bounds[128u + slot].y == 0u { return 0u; }
    return atomicAdd(&cs_counters[slot], 1u);
}
fn cs_decrement(slot: u32) -> u32 {
    if cs_bounds[128u + slot].y == 0u { return 0u; }
    return atomicSub(&cs_counters[slot], 1u) - 1u;
}
",
        );
    }
    if !program.shared_memory.is_empty() {
        let operations = atomics.get(&None);
        let word = if operations.is_some() {
            "atomic<u32>"
        } else {
            "u32"
        };
        writeln!(
            result,
            "var<workgroup> cs_shared: array<{word}, {}>;",
            program.shared_words
        )
        .unwrap();
        for &shared in program.shared_memory.values() {
            let binding = storage_label(Storage::Shared(shared));
            let bounds = format!("vec2<u32>({}u, {}u)", shared.base, shared.words);
            emit_access(
                &mut result,
                &binding,
                "cs_shared",
                &bounds,
                shared.kind,
                true,
                operations.is_some(),
            );
        }
        if let Some(operations) = operations {
            atomic::emit(&mut result, "_shared", "cs_shared", operations);
        }
    }
    emit_numeric_helpers(&mut result, &[shader]);
    let [x, y, z] = program.workgroup_size.unwrap();
    writeln!(
        result,
        "@compute @workgroup_size({x}, {y}, {z})\nfn compute_main("
    )
    .unwrap();
    for builtin in ComputeInput::ALL {
        if program.compute_inputs[builtin as usize] != 0 {
            let (attribute, variable, ty) = input(builtin);
            writeln!(result, "@builtin({attribute}) {variable}: {ty},").unwrap();
        }
    }
    result.push_str(") {\n");
    emit_program(&mut result, shader);
    result.push_str("}\n");
    result
}
