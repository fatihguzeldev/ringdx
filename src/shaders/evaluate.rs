use super::tokens::{Op, Read, Reg};
use super::{ShaderError, ShaderModule, ShaderStage, ShaderUniforms, VertexField, VertexLayout};
use std::collections::BTreeMap;

pub type ShaderVector = [f32; 4];

#[derive(Debug, Clone, Copy)]
pub struct VertexValue {
    pub usage: u8,
    pub usage_index: u8,
    pub lanes: u8,
    pub value: ShaderVector,
}
struct Invocation<'a> {
    shader: &'a ShaderModule,
    uniforms: &'a ShaderUniforms,
    inputs: &'a [ShaderVector; 16],
    scratch: BTreeMap<Reg, (u8, ShaderVector)>,
}
impl Invocation<'_> {
    fn load(&self, operand: Read) -> ShaderVector {
        let extra = operand
            .relative
            .and_then(|(address, lane)| {
                self.scratch
                    .get(&address)
                    .map(|v| v.1[lane as usize] as i32)
            })
            .unwrap_or(0);
        let ix = i32::from(operand.reg.1).saturating_add(extra);
        let mut value = [0.; 4];
        if ix >= 0 && ix < i32::from(self.shader.profile.limit(operand.reg.0)) {
            let idx = ix as usize;
            let r = Reg(operand.reg.0, idx as u16);
            let literal = self.shader.literals.get(&r);
            value = match r.0 {
                1 => self.inputs[idx],
                2 => literal.map_or(self.uniforms.float[idx], |v| v.map(f32::from_bits)),
                7 => literal
                    .map_or(self.uniforms.int[idx], |v| v.map(|x| x as i32))
                    .map(|v| v as f32),
                14 => [f32::from(literal.map_or(self.uniforms.bool_[idx][0], |v| v[0]) != 0); 4],
                _ => self.scratch.get(&r).map_or([0.; 4], |v| v.1),
            }
        }
        operand.lanes.map(|ch| {
            let n = value[ch as usize];
            match operand.modifier {
                1 => -n,
                11 => n.abs(),
                12 => -n.abs(),
                13 => f32::from(n == 0.),
                _ => n,
            }
        })
    }
}
#[derive(Clone, Copy)]
struct Iteration {
    first: usize,
    after: usize,
    remaining: u8,
    iteration: u8,
    first_address: f32,
    step: f32,
    prior: ShaderVector,
    is_loop: bool,
}
fn is_true(control: u8, a: f32, b: f32) -> bool {
    match control {
        1 => a > b,
        2 => a == b,
        3 => a >= b,
        4 => a < b,
        5 => a != b,
        6 => a <= b,
        _ => false,
    }
}
fn dot(a: ShaderVector, b: ShaderVector, components: usize) -> f32 {
    a.iter().zip(b).take(components).map(|(x, y)| x * y).sum()
}
impl ShaderModule {
    /// Resolve the same register mapping used by draw linkage, once per source layout.
    pub fn vertex_input_fields(
        &self,
        layout: &VertexLayout,
    ) -> Result<[Option<VertexField>; 16], ShaderError> {
        if self.stage() != ShaderStage::Vertex {
            return Err(ShaderError::invalid(
                0,
                "pixel shader cannot process vertices",
            ));
        }
        let mut fields = [None; 16];
        for (idx, dst) in fields.iter_mut().enumerate() {
            let reg = Reg(1, idx as u16);
            let found = if let Some(decls) = self.semantics.get(&reg) {
                if decls.len() != 1 {
                    return Err(ShaderError::unsupported(
                        0,
                        "packed vertex input declarations",
                    ));
                }
                layout
                    .attributes()
                    .iter()
                    .find(|a| (a.usage, a.usage_index) == (decls[0].usage, decls[0].index))
            } else {
                layout
                    .attributes()
                    .iter()
                    .enumerate()
                    .find(|(n, a)| a.register.map_or(*n == idx, |r| usize::from(r) == idx))
                    .map(|(_, a)| a)
            };
            if found.is_none()
                && self.profile.major == 1
                && self
                    .code
                    .iter()
                    .any(|i| i.inputs.iter().any(|s| s.reg == reg))
            {
                return Err(ShaderError::invalid(0, "missing vertex input field"));
            }
            *dst = found.copied();
        }
        Ok(fields)
    }
    pub fn execute_vertex(
        &self,
        inputs: &[ShaderVector; 16],
        uniforms: &ShaderUniforms,
        mut sample: impl FnMut(u8, ShaderVector) -> ShaderVector,
    ) -> Result<Vec<VertexValue>, ShaderError> {
        if self.stage() != ShaderStage::Vertex {
            return Err(ShaderError::invalid(0, "a vertex shader is required"));
        }
        let mut vm = Invocation {
            shader: self,
            uniforms,
            inputs,
            scratch: BTreeMap::new(),
        };
        let mut stack: Vec<Iteration> = vec![];
        let mut code = self.code.as_slice();
        let mut callers = Vec::new();
        let mut pc = 0;
        let mut nesting_budget = super::MAX_EXECUTED_INSTRUCTIONS;
        use Op::*;
        loop {
            let Some(i) = code.get(pc) else {
                let Some((caller, next)) = callers.pop() else {
                    break;
                };
                code = caller;
                pc = next;
                continue;
            };
            if (self.meter_entry || !stack.is_empty()) && callers.is_empty() {
                let cost = self.block_costs[pc];
                if cost > nesting_budget {
                    nesting_budget = 0;
                    let Some(frame) = stack.pop() else {
                        break;
                    };
                    if frame.is_loop {
                        vm.scratch.insert(Reg(15, 0), (15, frame.prior));
                    }
                    pc = frame.after;
                    continue;
                }
                nesting_budget -= cost;
            }
            pc += 1;
            let a = || vm.load(i.inputs[0]);
            let b = || vm.load(i.inputs[1]);
            let c = || vm.load(i.inputs[2]);
            match i.op {
                Nop | EndIf => continue,
                Call => {
                    callers.push((code, pc));
                    code = &self.subroutines[&i.inputs[0].reg.1].code;
                    pc = 0;
                    continue;
                }
                If | IfC => {
                    if !(if i.op == If {
                        a()[0] != 0.
                    } else {
                        is_true(i.control, a()[0], b()[0])
                    }) {
                        pc = i.jump
                    }
                    continue;
                }
                Else => {
                    pc = i.jump;
                    continue;
                }
                Loop | Rep => {
                    let vals = vm.load(*i.inputs.last().unwrap());
                    let count = (vals[0] as i32).clamp(0, 255) as u8;
                    if count == 0 || (!stack.is_empty() && nesting_budget == 0) {
                        pc = i.jump;
                        continue;
                    }
                    let prior = vm.scratch.get(&Reg(15, 0)).map_or([0.; 4], |v| v.1);
                    if i.op == Loop {
                        vm.scratch.insert(Reg(15, 0), (15, [vals[1]; 4]));
                    }
                    if !stack.is_empty() {
                        nesting_budget -= 1
                    }
                    stack.push(Iteration {
                        first: pc,
                        after: i.jump,
                        remaining: count,
                        iteration: 0,
                        first_address: vals[1],
                        step: vals[2],
                        prior,
                        is_loop: i.op == Loop,
                    });
                    continue;
                }
                EndLoop | EndRep => {
                    let nested = stack.len() > 1;
                    let frame = stack.last_mut().unwrap();
                    if frame.remaining > 1 && (!nested || nesting_budget > 0) {
                        frame.remaining -= 1;
                        frame.iteration += 1;
                        if nested {
                            nesting_budget -= 1
                        }
                        if frame.is_loop {
                            vm.scratch.insert(
                                Reg(15, 0),
                                (
                                    15,
                                    [frame.first_address + f32::from(frame.iteration) * frame.step;
                                        4],
                                ),
                            );
                        }
                        pc = frame.first;
                    } else {
                        let done = stack.pop().unwrap();
                        if done.is_loop {
                            vm.scratch.insert(Reg(15, 0), (15, done.prior));
                        }
                    }
                    continue;
                }
                Break | BreakP | BreakC => {
                    if i.op == Break
                        || i.op == BreakP && a()[0] != 0.
                        || i.op == BreakC && is_true(i.control, a()[0], b()[0])
                    {
                        let f = stack.pop().unwrap();
                        if f.is_loop {
                            vm.scratch.insert(Reg(15, 0), (15, f.prior));
                        }
                        pc = f.after;
                    }
                    continue;
                }
                _ => (),
            }
            let x = a();
            let y = i.inputs.get(1).map(|r| vm.load(*r)).unwrap_or_default();
            let mut value = match i.op {
                TexLod => {
                    let r = i.inputs[1];
                    let sample = sample(r.reg.1 as u8, x);
                    r.lanes.map(|l| sample[l as usize])
                }
                M44 | M43 | M34 | M33 | M32 => {
                    let (cols, rows) = i.op.matrix().unwrap();
                    std::array::from_fn(|r| {
                        if r >= rows {
                            0.
                        } else {
                            let mut src = i.inputs[1];
                            src.reg.1 += r as u16;
                            dot(x, vm.load(src), cols)
                        }
                    })
                }
                Lit => [
                    1.,
                    x[0].max(0.),
                    if x[0] > 0. {
                        x[1].max(0.).powf(x[3].clamp(-127.996, 127.996))
                    } else {
                        0.
                    },
                    1.,
                ],
                Dst => [1., x[1] * y[1], x[2], y[3]],
                Crs => [
                    x[1] * y[2] - x[2] * y[1],
                    x[2] * y[0] - x[0] * y[2],
                    x[0] * y[1] - x[1] * y[0],
                    0.,
                ],
                Nrm => {
                    let d = dot(x, x, 3);
                    let scale = if d == 0. { f32::MAX } else { d.sqrt().recip() };
                    x.map(|v| v * scale)
                }
                Dp3 | Dp4 => [dot(x, y, if i.op == Dp3 { 3 } else { 4 }); 4],
                Rcp => [x[0].recip(); 4],
                Rsq => [x[0].abs().sqrt().recip(); 4],
                Pow => [x[0].abs().powf(y[0]); 4],
                ExpP if self.profile.major == 1 => {
                    [x[0].floor().exp2(), x[0] - x[0].floor(), x[0].exp2(), 1.]
                }
                LogP if self.profile.major == 1 => {
                    let v = x[0].abs();
                    let log = v.log2();
                    [log.floor(), v / log.floor().exp2(), log, 1.]
                }
                Exp | ExpP => [x[0].exp2(); 4],
                Log | LogP => [x[0].abs().log2(); 4],
                SinCos => [x[0].cos(), x[0].sin(), 0., 0.],
                Mov | Mova | Add | Sub | Mul | Mad | Min | Max | Slt | Sge | Frc | Abs | Sgn
                | Lrp | SetP => {
                    let z = if matches!(i.op, Mad | Lrp) {
                        c()
                    } else {
                        [0.; 4]
                    };
                    std::array::from_fn(|k| {
                        let (a, b, c) = (x[k], y[k], z[k]);
                        match i.op {
                            Mov | Mova => a,
                            Add => a + b,
                            Sub => a - b,
                            Mul => a * b,
                            Mad => a * b + c,
                            Min => a.min(b),
                            Max => a.max(b),
                            Slt => f32::from(a < b),
                            Sge => f32::from(a >= b),
                            Frc => a - a.floor(),
                            Abs => a.abs(),
                            Sgn => f32::from(a > 0.) - f32::from(a < 0.),
                            Lrp => c + (b - c) * a,
                            SetP => f32::from(is_true(i.control, a, b)),
                            _ => unreachable!(),
                        }
                    })
                }
                _ => {
                    return Err(ShaderError::unsupported(
                        0,
                        "instruction unavailable for vertex processing",
                    ));
                }
            };
            let dst = i.output.unwrap();
            if dst.reg == Reg(3, 0) {
                value = value.map(if self.profile.major == 1 {
                    f32::floor
                } else {
                    f32::round_ties_even
                })
            }
            let enabled = i.condition.map(|r| vm.load(r)).unwrap_or([1.; 4]);
            let reg = if dst.indexed {
                let offset = vm.scratch.get(&Reg(15, 0)).map_or(0, |r| r.1[0] as i32);
                let n = i32::from(dst.reg.1).saturating_add(offset);
                if !(0..12).contains(&n) {
                    continue;
                }
                Reg(6, n as u16)
            } else {
                dst.reg
            };
            let (mask, current) = vm.scratch.entry(reg).or_default();
            for k in 0..4 {
                if dst.mask & (1 << k) != 0 && enabled[k] != 0. {
                    current[k] = if dst.saturate {
                        value[k].clamp(0., 1.)
                    } else {
                        value[k]
                    };
                    *mask |= 1 << k;
                }
            }
        }
        let mut output = Vec::new();
        for (reg, (mask, value)) in vm.scratch {
            if self.profile.major == 3 && reg.0 == 6 {
                for d in self.semantics.get(&reg).into_iter().flatten() {
                    output.push(VertexValue {
                        usage: d.usage,
                        usage_index: d.index,
                        value,
                        lanes: mask & d.mask,
                    })
                }
            } else if self.profile.major != 3 {
                let key = match reg {
                    Reg(4, 0) => (0, 0),
                    Reg(4, 1) => (11, 0),
                    Reg(4, 2) => (4, 0),
                    Reg(5, n) => (10, n as u8),
                    Reg(6, n) => (5, n as u8),
                    _ => continue,
                };
                output.push(VertexValue {
                    usage: key.0,
                    usage_index: key.1,
                    value,
                    lanes: mask,
                });
            }
        }
        Ok(output)
    }
}
