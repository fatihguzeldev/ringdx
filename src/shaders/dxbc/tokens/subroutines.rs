use super::{Cursor, MAX_SIGNATURE_REGISTERS, Register, ShaderError, Step, instruction_length};
use std::collections::BTreeMap;

pub(super) struct Call {
    pub caller: Option<u32>,
    pub label: u32,
    pub at: usize,
}

pub(super) fn present(words: &[u32]) -> bool {
    let mut position = 0;
    while let Some(&token) = words.get(position) {
        if matches!(token & 2047, 4 | 5 | 44) {
            return true;
        }
        let Some(length) = instruction_length(words, position) else {
            break;
        };
        position += length;
    }
    false
}

pub(super) fn label(operands: &mut Cursor<'_>, at: usize) -> Result<u32, ShaderError> {
    if operands.take()? != 0x0010_a000 {
        return Err(ShaderError::invalid(
            at,
            "invalid DXBC subroutine label operand",
        ));
    }
    operands.take()
}

pub(super) fn validate(labels: &BTreeMap<u32, usize>, calls: &[Call]) -> Result<(), ShaderError> {
    let indices: BTreeMap<_, _> = labels
        .keys()
        .enumerate()
        .map(|(i, &label)| (label, i))
        .collect();
    let mut incoming = vec![0; labels.len()];
    let mut targets = vec![Vec::new(); labels.len()];
    for call in calls {
        let Some(&target) = indices.get(&call.label) else {
            return Err(ShaderError::invalid(
                call.at,
                "unknown DXBC subroutine label",
            ));
        };
        if let Some(caller) = call.caller {
            targets[indices[&caller]].push(target);
            incoming[target] += 1;
        }
    }
    let mut ready: Vec<_> = incoming
        .iter()
        .enumerate()
        .filter_map(|(index, &count)| (count == 0).then_some(index))
        .collect();
    let mut visited = 0;
    while let Some(caller) = ready.pop() {
        visited += 1;
        for &target in &targets[caller] {
            incoming[target] -= 1;
            if incoming[target] == 0 {
                ready.push(target);
            }
        }
    }
    if visited != labels.len() {
        let offset = calls
            .iter()
            .find(|call| call.caller.is_some_and(|id| incoming[indices[&id]] != 0))
            .unwrap()
            .at;
        return Err(ShaderError::invalid(offset, "recursive DXBC subroutine"));
    }
    Ok(())
}

pub(super) fn output_writes(steps: &[Step]) -> [u8; MAX_SIGNATURE_REGISTERS] {
    let mut outputs = [0; MAX_SIGNATURE_REGISTERS];
    let mut write = |destination| {
        if let Some((Register::Output(slot), mask)) = destination {
            outputs[slot as usize] |= mask;
        }
    };
    for step in steps {
        match step {
            Step::Write(inst) => write(Some((inst.destination, inst.mask))),
            Step::SinCos { sine, cosine, .. } => {
                write(*sine);
                write(*cosine);
            }
            Step::IntegerPair { destinations, .. } => {
                destinations.iter().copied().for_each(&mut write)
            }
            Step::Atomic(inst) => write(inst.destination),
            Step::Counter { destination, .. } => write(*destination),
            _ => {}
        }
    }
    outputs
}
