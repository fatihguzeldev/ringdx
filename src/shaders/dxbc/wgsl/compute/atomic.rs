use super::{Registers, Shader, storage_label};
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
            let binding = storage_label(storage);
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
        AtomicTarget::Texture(slot) => (
            format!("_image{slot}"),
            format!("cs_image_range{slot}(atomic_address{i})"),
        ),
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

pub(super) fn emit_null_image(
    result: &mut String,
    slot: u32,
    operations: impl IntoIterator<Item = AtomicOp>,
) {
    for operation in operations {
        writeln!(result,
            "fn cs_atomic_{}_image{slot}(span: vec2<u32>, value: u32, compare: u32) -> u32 {{ return 0u; }}",
            name(operation),
        ).unwrap();
    }
}

pub(super) fn emit_paged_image(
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
        writeln!(result, "fn cs_atomic_{op}_image{slot}(span: vec2<u32>, value: u32, compare: u32) -> u32 {{\n    switch span.y {{").unwrap();
        for index in 0..buffers.len() {
            writeln!(result, "        case {}u: {{ return cs_atomic_{op}_image{slot}_page{index}(span, value, compare); }}", index + 1).unwrap();
        }
        result.push_str("        default: { return 0u; }\n    }\n}\n");
    }
}
