use super::{Shader, Stage, storage_label};
use crate::shaders::dxbc::{
    StorageKind,
    tokens::{Atomic, AtomicOp, Step, Storage},
    wgsl::source_bits,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
};

pub(super) fn uses(shader: &Shader) -> BTreeMap<Option<u32>, BTreeSet<AtomicOp>> {
    let mut uses = BTreeMap::<_, BTreeSet<_>>::new();
    for step in &shader.program.instructions {
        if let Step::Atomic(inst) = step {
            let binding = match inst.storage {
                Storage::External(storage) => Some(storage.binding()),
                Storage::Shared(_) => None,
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
) -> String {
    let operation = name(inst.operation);
    let binding = storage_label(inst.storage);
    let target = match inst.storage {
        Storage::External(_) => &binding,
        Storage::Shared(_) => "_shared",
    };
    let address = source_bits(inst.address, Stage::Compute);
    writeln!(result, "let atomic_address{i} = {address};").unwrap();
    let offset = if matches!(inst.storage.kind(), StorageKind::Raw) {
        "0u".into()
    } else {
        format!("atomic_address{i}.y")
    };
    let value = source_bits(inst.value, Stage::Compute);
    let compare = inst.compare.map_or_else(
        || "0u".into(),
        |compare| format!("{}.x", source_bits(compare, Stage::Compute)),
    );
    format!(
        "cs_atomic_{operation}{target}(cs_range{binding}(atomic_address{i}.x, {offset}), {value}.x, {compare})"
    )
}

pub(super) fn emit(
    result: &mut String,
    target: &str,
    buffer: &str,
    operations: &BTreeSet<AtomicOp>,
) {
    for &operation in operations {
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
