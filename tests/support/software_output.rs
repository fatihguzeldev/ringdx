use ringdx::graphics::{Compare, StencilOp, StencilState};

#[derive(Clone, Copy)]
pub struct Operation {
    pub depth: f32,
    pub mask: u32,
    pub comparison: Compare,
    pub write: bool,
    pub stencil: Option<(StencilState, u8)>,
}

#[derive(Clone, Copy)]
pub struct Case {
    pub format: u32,
    pub depth: f32,
    pub stencil: u8,
    pub count: u32,
    pub operations: [Operation; 2],
}

impl Case {
    pub fn overlapping() -> Self {
        let stencil = StencilState {
            test: Compare::Always,
            fail: StencilOp::Zero,
            depth_fail: StencilOp::IncrementClamp,
            pass: StencilOp::Replace,
            read_mask: 255,
            write_mask: 255,
        };
        let first = Operation {
            depth: 0.25,
            mask: 0x0f,
            comparison: Compare::Less,
            write: true,
            stencil: Some((stencil, 4)),
        };
        Self {
            format: 2,
            depth: 0.75,
            stencil: 0,
            count: u32::MAX - 3,
            operations: [
                first,
                Operation {
                    depth: 0.5,
                    mask: 0x33,
                    stencil: Some((stencil, 9)),
                    ..first
                },
            ],
        }
    }
}

fn compare<T: PartialOrd>(comparison: Compare, input: T, stored: T) -> bool {
    match comparison {
        Compare::Never => false,
        Compare::Less => input < stored,
        Compare::Equal => input == stored,
        Compare::LessEqual => input <= stored,
        Compare::Greater => input > stored,
        Compare::NotEqual => input != stored,
        Compare::GreaterEqual => input >= stored,
        Compare::Always => true,
    }
}

fn depth_bits(depth: f32, format: u32) -> u32 {
    let depth = depth.clamp(0., 1.);
    match format {
        0 => 0,
        1 => (f64::from(depth) * 65535.).round_ties_even() as u32,
        2 => (f64::from(depth) * 16777215.).round_ties_even() as u32,
        3 => depth.to_bits(),
        _ => unreachable!(),
    }
}

fn modify(value: u8, reference: u8, mask: u8, operation: StencilOp) -> u8 {
    let result = match operation {
        StencilOp::Keep => value,
        StencilOp::Zero => 0,
        StencilOp::Replace => reference,
        StencilOp::IncrementClamp => value.saturating_add(1),
        StencilOp::DecrementClamp => value.saturating_sub(1),
        StencilOp::Invert => !value,
        StencilOp::IncrementWrap => value.wrapping_add(1),
        StencilOp::DecrementWrap => value.wrapping_sub(1),
    };
    (result & mask) | (value & !mask)
}

pub fn merge(case: Case) -> [u32; 20] {
    let mut depths = [depth_bits(case.depth, case.format); 8];
    let mut stencil = [case.stencil; 8];
    let mut count = u64::from(case.count);
    for operation in case.operations {
        let mask = if operation.depth == -1. {
            operation.mask & 0x29
        } else {
            operation.mask
        };
        for index in 0..8 {
            if mask & (1 << index) == 0 {
                continue;
            }
            let value = if operation.depth == -1. {
                // Evaluation plane z = x/4 + y/8 within the first pixel.
                let x = [9, 7, 13, 5, 3, 1, 11, 15][index];
                let y = [5, 11, 9, 3, 13, 7, 15, 1][index];
                (2 * x + y) as f32 / 128.
            } else {
                operation.depth
            };
            let incoming = depth_bits(value, case.format);
            let depth_passed = match case.format {
                0 => true,
                3 => compare(
                    operation.comparison,
                    f32::from_bits(incoming),
                    f32::from_bits(depths[index]),
                ),
                _ => compare(operation.comparison, incoming, depths[index]),
            };
            if let Some((state, reference)) = operation.stencil {
                let old = stencil[index];
                let passed = compare(
                    state.test,
                    reference & state.read_mask,
                    old & state.read_mask,
                );
                let op = if !passed {
                    state.fail
                } else if !depth_passed {
                    state.depth_fail
                } else {
                    state.pass
                };
                stencil[index] = modify(old, reference, state.write_mask, op);
                if !passed {
                    continue;
                }
            }
            if depth_passed {
                count += 1;
                if operation.write {
                    depths[index] = incoming;
                }
            }
        }
    }
    let mut output = [0; 20];
    output[0] = count as u32;
    output[1] = (count >> 32) as u32;
    output[4..12].copy_from_slice(&depths);
    output[12..20].copy_from_slice(&stencil.map(u32::from));
    output
}
