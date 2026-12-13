use super::{BITS, Registers, Shader, TiledBanks};
use crate::shaders::dxbc::{
    StorageKind,
    tokens::{Atomic, AtomicOp, AtomicTarget, Step, Storage},
    wgsl::source_bits,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
};

pub(in crate::shaders::dxbc::wgsl) type Uses = BTreeMap<Option<u32>, BTreeSet<AtomicOp>>;

pub(super) fn uses(shader: &Shader) -> Uses {
    let mut uses = BTreeMap::<_, BTreeSet<_>>::new();
    for step in &shader.program.instructions {
        if let Step::Feedback(write) = step {
            let StorageKind::Feedback { min_mip, .. } = write.storage.kind else {
                unreachable!()
            };
            uses.entry(Some(write.storage.binding()))
                .or_default()
                .insert(if min_mip {
                    AtomicOp::MinUnsigned
                } else {
                    AtomicOp::Or
                });
        }
        if let Step::Atomic(inst) = step {
            let binding = match inst.target {
                AtomicTarget::Buffer(Storage::External(storage)) => Some(storage.binding()),
                AtomicTarget::Buffer(Storage::Shared(_)) => None,
                AtomicTarget::Texture(_) => continue,
            };
            uses.entry(binding).or_default().insert(inst.operation);
        }
    }
    uses
}

fn name(operation: AtomicOp) -> &'static str {
    match operation {
        AtomicOp::Add => "add",
        AtomicOp::And => "and",
        AtomicOp::Or => "or",
        AtomicOp::Xor => "xor",
        AtomicOp::Exchange => "exchange",
        AtomicOp::CompareExchange => "compare_exchange",
        AtomicOp::MinSigned => "min_signed",
        AtomicOp::MaxSigned => "max_signed",
        AtomicOp::MinUnsigned => "min_unsigned",
        AtomicOp::MaxUnsigned => "max_unsigned",
    }
}

pub(in crate::shaders::dxbc::wgsl) fn evaluate(
    result: &mut String,
    inst: &Atomic,
    i: usize,
    registers: Registers,
) -> String {
    let operation = name(inst.operation);
    let address = source_bits(inst.address, registers);
    writeln!(result, "let atomic_address{i} = {address};").unwrap();
    let (target, span) = match inst.target {
        AtomicTarget::Buffer(storage) => {
            let binding = super::shader_storage_label(registers.stage, storage);
            let target = match storage {
                Storage::External(_) => binding.clone(),
                Storage::Shared(_) => "_shared".to_owned(),
            };
            let offset = if matches!(storage.kind(), StorageKind::Raw) {
                "0u".into()
            } else {
                format!("atomic_address{i}.y")
            };
            let span = format!("cs_range{binding}(atomic_address{i}.x, {offset})");
            if matches!(storage.kind(), StorageKind::Typed { .. }) {
                writeln!(result, "let atomic_span{i} = {span};").unwrap();
                (
                    target,
                    format!("vec2u(atomic_span{i}.x >> 2u, atomic_span{i}.y)"),
                )
            } else {
                (target, span)
            }
        }
        AtomicTarget::Texture(slot) => (format!("_image{slot}"), format!("atomic_address{i}")),
    };
    let value = source_bits(inst.value, registers);
    let compare = inst.compare.map_or_else(
        || "0u".into(),
        |compare| format!("{}.x", source_bits(compare, registers)),
    );
    format!("cs_atomic_{operation}{target}({span}, {value}.x, {compare})")
}

pub(super) fn emit(
    result: &mut String,
    target: &str,
    buffer: &str,
    operations: impl IntoIterator<Item = AtomicOp>,
) {
    for operation in operations {
        writeln!(
            result,
            "fn cs_atomic_{}{target}(span: vec2<u32>, value: u32, compare: u32) -> u32 {{
    if span.y == 0u {{ return 0u; }}
    let cell = &{buffer}[span.x];",
            name(operation)
        )
        .unwrap();
        let builtin = match operation {
            AtomicOp::Add => "atomicAdd",
            AtomicOp::And => "atomicAnd",
            AtomicOp::Or => "atomicOr",
            AtomicOp::Xor => "atomicXor",
            AtomicOp::Exchange => "atomicExchange",
            AtomicOp::MinUnsigned => "atomicMin",
            AtomicOp::MaxUnsigned => "atomicMax",
            AtomicOp::CompareExchange => {
                result.push_str(
                    "    var seen: u32;
    loop {
        let previous = atomicCompareExchangeWeak(cell, compare, value);
        seen = previous.old_value;
        if previous.exchanged || seen != compare { break; }
    }
    return seen;\n}\n",
                );
                continue;
            }
            AtomicOp::MinSigned | AtomicOp::MaxSigned => {
                let compare = if operation == AtomicOp::MinSigned {
                    "min"
                } else {
                    "max"
                };
                writeln!(
                    result,
                    "    var previous = atomicLoad(cell);
    loop {{
        let next = bitcast<u32>({compare}(bitcast<i32>(previous), bitcast<i32>(value)));
        if next == previous {{ break; }}
        let attempt = atomicCompareExchangeWeak(cell, previous, next);
        if attempt.exchanged {{ break; }}
        previous = attempt.old_value;
    }}
    return previous;
}}"
                )
                .unwrap();
                continue;
            }
        };
        writeln!(result, "    return {builtin}(cell, value);\n}}").unwrap();
    }
}

pub(super) fn emit_resolved(
    result: &mut String,
    target: &str,
    buffer: &str,
    resolver: Option<&TiledBanks>,
    operations: impl IntoIterator<Item = AtomicOp>,
) {
    let Some(tiled) = resolver else {
        return emit(result, target, buffer, operations);
    };
    for operation in operations {
        for (bank, name) in tiled.buffers(buffer) {
            emit(result, &format!("{target}_bank{bank}"), &name, [operation]);
        }
        let op = name(operation);
        let run = tiled.dispatch(buffer, |bank, _| {
            format!("return cs_atomic_{op}{target}_bank{bank}(vec2u(physical.y, span.y), value, compare);")
        });
        writeln!(
            result,
            "fn cs_atomic_{op}{target}(span: vec2u, value: u32, compare: u32) -> u32 {{
    if span.y == 0u {{ return 0u; }}
    let physical = {}(span.x);
    {run}
    return 0u;
}}",
            tiled.resolve
        )
        .unwrap();
    }
}

pub(super) fn emit_null_image(
    result: &mut String,
    slot: u32,
    operations: impl IntoIterator<Item = AtomicOp>,
) {
    for operation in operations {
        writeln!(result,
            "fn cs_atomic_{}_image{slot}(address: {BITS}, value: u32, compare: u32) -> u32 {{ return 0u; }}",
            name(operation),
        ).unwrap();
    }
}

pub(super) fn emit_buffer_image(
    result: &mut String,
    slot: u32,
    buffers: &[String],
    operations: impl Iterator<Item = AtomicOp> + Clone,
) {
    for (index, buffer) in buffers.iter().enumerate() {
        emit(
            result,
            &format!("_image{slot}_page{index}"),
            buffer,
            operations.clone(),
        );
    }
    for operation in operations {
        let op = name(operation);
        writeln!(result, "fn cs_atomic_{op}_image{slot}(address: {BITS}, value: u32, compare: u32) -> u32 {{\n    let span = cs_image_range{slot}(address);").unwrap();
        if buffers.len() == 1 {
            writeln!(
                result,
                "    return cs_atomic_{op}_image{slot}_page0(span, value, compare);\n}}"
            )
            .unwrap();
            continue;
        }
        result.push_str("    switch span.y {\n");
        for index in 0..buffers.len() {
            writeln!(result, "        case {}u: {{ return cs_atomic_{op}_image{slot}_page{index}(span, value, compare); }}", index + 1).unwrap();
        }
        result.push_str("        default: { return 0u; }\n    }\n}\n");
    }
}

pub(super) fn emit_ordered_image(
    result: &mut String,
    slot: u32,
    operations: impl IntoIterator<Item = AtomicOp>,
) {
    for operation in operations {
        let op = name(operation);
        let next = match operation {
            AtomicOp::Add => "old + value",
            AtomicOp::And => "old & value",
            AtomicOp::Or => "old | value",
            AtomicOp::Xor => "old ^ value",
            AtomicOp::Exchange | AtomicOp::CompareExchange => "value",
            AtomicOp::MinSigned => "bitcast<u32>(min(bitcast<i32>(old), bitcast<i32>(value)))",
            AtomicOp::MaxSigned => "bitcast<u32>(max(bitcast<i32>(old), bitcast<i32>(value)))",
            AtomicOp::MinUnsigned => "min(old, value)",
            AtomicOp::MaxUnsigned => "max(old, value)",
        };
        let compare = if operation == AtomicOp::CompareExchange {
            "if old != compare { return old; }"
        } else {
            ""
        };
        writeln!(
            result,
            "fn cs_atomic_{op}_image{slot}(address: {BITS}, value: u32, compare: u32) -> u32 {{
    if !cs_image_contains{slot}(address) {{ return 0u; }}
    let old = cs_read_image{slot}(address).x;
    {compare}
    cs_write_image{slot}(address, {BITS}({next}, 0u, 0u, 0u));
    return old;
}}"
        )
        .unwrap();
    }
}
