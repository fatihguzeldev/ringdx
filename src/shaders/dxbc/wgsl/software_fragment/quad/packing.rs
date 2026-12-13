//! DXIL gives every SSA result a register. A software quad multiplies that
//! storage by four, exhausting WebKit's 8 KiB function limit even on short
//! wide-integer shaders. Recycle entire registers after their final use.
use crate::shaders::dxbc::tokens::{Program, Register, Step};
use std::{cmp::Reverse, collections::BinaryHeap};

pub(super) fn pack(program: &Program) -> Option<(Vec<Step>, usize)> {
    // Linked texture/sampler selectors use implicit registers at the end
    // of the file. Never rename those as ordinary explicit operands.
    if !program.pixel_waves || program.indexed_textures != 0 || program.indexed_samplers != 0 {
        return None;
    }
    let mut code = program.instructions.clone();
    let mut last = vec![0; program.temporaries];
    let mut end = None;
    let mut depth = 0;
    for (i, step) in code.iter_mut().enumerate().rev() {
        // A later iteration can read a value from anywhere in the loop.
        // Preserve every register touched until the outermost loop exits.
        match step {
            Step::EndLoop => {
                end.get_or_insert(i);
                depth += 1;
            }
            Step::Loop { .. } => {
                depth -= 1;
                if depth == 0 {
                    end = None;
                }
            }
            _ => {}
        }
        visit(step, |id| {
            let slot = &mut last[*id as usize];
            *slot = (*slot).max(end.unwrap_or(i));
        })?;
    }
    let mut slots = vec![None; program.temporaries];
    let mut active = BinaryHeap::new();
    for (i, step) in code.iter_mut().enumerate() {
        visit(step, |id| {
            let logical = *id as usize;
            *id = *slots[logical].get_or_insert_with(|| {
                let physical = if active.peek().is_some_and(|&Reverse((end, _))| end < i) {
                    let Reverse((_, slot)) = active.pop().unwrap();
                    slot
                } else {
                    active.len() as u32
                };
                active.push(Reverse((last[logical], physical)));
                physical
            });
        })?;
    }
    Some((code, active.len()))
}

// Stop at any indirect or implicit access whose lifetime is not explicit.
fn visit(step: &mut Step, mut temp: impl FnMut(&mut u32)) -> Option<()> {
    let mut reg = |r: &mut Register| {
        match r {
            Register::Temp(id) => temp(id),
            Register::Input(_)
            | Register::Output(_)
            | Register::Immediate(_)
            | Register::InputCoverage
            | Register::OutputCoverage
            | Register::OutputDepth(_)
            | Register::OutputStencilRef
            | Register::ConstantBuffer { .. }
            | Register::Resource(_)
            | Register::Sampler(_)
            | Register::Rasterizer
            | Register::Null => {}
            _ => return None,
        }
        Some(())
    };
    match step {
        Step::Write(inst) => {
            reg(&mut inst.destination)?;
            for s in &mut inst.sources[..inst.source_count] {
                reg(&mut s.register)?;
            }
            if let Some(s) = &mut inst.min_lod {
                reg(&mut s.register)?;
            }
            if let Some((r, _)) = &mut inst.feedback {
                reg(r)?;
            }
        }
        Step::IntegerPair {
            destinations,
            sources,
            ..
        } => {
            for (r, _) in destinations.iter_mut().flatten() {
                reg(r)?;
            }
            for s in sources {
                reg(&mut s.register)?;
            }
        }
        Step::If { condition, .. } | Step::Discard { condition, .. } | Step::Switch(condition) => {
            reg(&mut condition.register)?
        }
        Step::Jump { condition, .. } | Step::Return(condition) => {
            if let Some((s, _)) = condition {
                reg(&mut s.register)?;
            }
        }
        Step::Loop { .. }
        | Step::EndLoop
        | Step::Else
        | Step::EndIf
        | Step::SwitchCases(_)
        | Step::EndSwitch => {}
        _ => return None,
    }
    Some(())
}
