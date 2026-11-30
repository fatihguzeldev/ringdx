// ProcessVertices executes the same validated and subroutine-expanded shader as the GPU.
use super::decode::{Destination, File, Register, Relative, Source, matrix_dimensions, op::*};
use super::{Semantic, SemanticUsage, Shader, ShaderError};
use crate::graphics::ConstantBank;

type Vector = [f32; 4];
#[derive(Default)]
pub(crate) struct VertexResult {
    pub declared: Vec<(Semantic, Vector, u8)>,
    pub position: Vector,
    pub colors: [Vector; 2],
    pub textures: [Vector; 8],
    pub color_masks: [u8; 2],
    pub texture_masks: [u8; 8],
    pub fog: Option<f32>,
    pub point_size: Option<f32>,
}

struct Registers<'a> {
    shader: &'a Shader,
    inputs: &'a [Vector; 16],
    constants: &'a ConstantBank,
    temps: [Vector; 32],
    outputs: [Vector; 12],
    masks: [u8; 12],
    predicate: Vector,
    address: [i32; 4],
    loop_address: i32,
    result: VertexResult,
}

impl Registers<'_> {
    fn offset(&self, relative: Option<Relative>) -> i32 {
        relative
            .map_or(0, |r| match r.register.file {
                File::Loop => self.loop_address,
                _ => self.address[r.lane as usize],
            })
            .clamp(-1048576, 1048576)
    }
    fn read(&self, src: &Source) -> Vector {
        let index = (src.register.index as i32 + self.offset(src.relative)) as usize;
        let value = match src.register.file {
            File::Float if index < self.shader.profile.float_limit() => self
                .shader
                .definitions
                .get(&Register::new(File::Float, index as u32))
                .map_or(self.constants.floats[index], |bits| {
                    bits.map(f32::from_bits)
                }),
            File::Float => [0.; 4],
            File::Input => self.inputs.get(index).copied().unwrap_or([0.; 4]),
            File::Temp => self.temps[index],
            File::Address => self.address.map(|i| i as f32),
            File::Loop => [self.loop_address as f32; 4],
            File::Predicate => self.predicate,
            File::Integer => self
                .shader
                .definitions
                .get(&src.register)
                .map_or(self.constants.integers[index], |b| b.map(|i| i as i32))
                .map(|i| i as f32),
            File::Bool => {
                [f32::from(
                    self.shader
                        .definitions
                        .get(&src.register)
                        .map_or(self.constants.booleans[index][0], |b| b[0])
                        != 0,
                ); 4]
            }
            File::Varying => self.outputs.get(index).copied().unwrap_or_default(),
            _ => [0.; 4],
        };
        let v = src.swizzle.map(|lane| value[lane as usize]);
        match src.modifier {
            0 => v,
            1 => v.map(|x| -x),
            11 => v.map(f32::abs),
            12 => v.map(|x| -x.abs()),
            13 => v.map(|x| f32::from(x == 0.)),
            _ => unreachable!("validated vertex source modifier"),
        }
    }

    fn write(&mut self, dst: Destination, value: Vector) {
        let index = (dst.register.index as i32 + self.offset(dst.relative)) as usize;
        let result = &mut self.result;
        let output = match dst.register.file {
            File::Raster => match index {
                0 => &mut result.position,
                1 => {
                    result.fog = Some(value[0]);
                    return;
                }
                _ => {
                    result.point_size = Some(value[0]);
                    return;
                }
            },
            File::Attr => {
                result.color_masks[index] |= dst.mask;
                &mut result.colors[index]
            }
            File::Varying if self.shader.major() >= 3 => {
                if index >= self.outputs.len() {
                    return;
                }
                self.masks[index] |= dst.mask;
                &mut self.outputs[index]
            }
            File::Varying => {
                result.texture_masks[index] |= dst.mask;
                &mut result.textures[index]
            }
            File::Temp => &mut self.temps[index],
            File::Predicate => &mut self.predicate,
            File::Address => {
                for (i, address) in self.address.iter_mut().enumerate() {
                    if dst.mask & (1 << i) != 0 {
                        *address = if self.shader.major() == 1 {
                            value[i].floor()
                        } else {
                            value[i].round_ties_even()
                        } as i32;
                    }
                }
                return;
            }
            _ => unreachable!("validated vertex shader 1.1 destination"),
        };
        for (lane, component) in output.iter_mut().enumerate() {
            if dst.mask & (1 << lane) != 0 {
                *component = if dst.saturate {
                    value[lane].clamp(0., 1.)
                } else {
                    value[lane]
                };
            }
        }
    }
}

fn dot(a: Vector, b: Vector, count: usize) -> f32 {
    a[..count].iter().zip(b).map(|(a, b)| a * b).sum()
}

pub(crate) struct VertexProgram<'a> {
    shader: &'a Shader,
    jumps: Vec<usize>,
}

impl Shader {
    pub(crate) fn vertex_sample_dimension(&self, slot: u32) -> Option<super::TextureDimension> {
        self.used_samplers
            .contains(&slot)
            .then(|| self.samplers[&slot])
    }

    pub(crate) fn software_vertices(&self) -> VertexProgram<'_> {
        // Pair each branch and loop once per ProcessVertices call.
        let mut jumps = vec![0; self.instructions.len()];
        let mut stack = Vec::new();
        for (pc, ins) in self.instructions.iter().enumerate() {
            match ins.opcode {
                IF | IFC | REP | LOOP => stack.push(pc),
                ELSE => {
                    jumps[stack.pop().unwrap()] = pc + 1;
                    stack.push(pc);
                }
                ENDIF | ENDREP | ENDLOOP => jumps[stack.pop().unwrap()] = pc + 1,
                _ => {}
            }
        }
        VertexProgram {
            shader: self,
            jumps,
        }
    }
}

struct Repetition {
    body: usize,
    end: usize,
    remaining: i32,
    previous: i32,
    step: i32,
}
impl VertexProgram<'_> {
    pub(crate) fn run(
        &self,
        inputs: &[Vector; 16],
        constants: &ConstantBank,
        mut sample: impl FnMut(u32, Vector) -> Vector,
    ) -> Result<VertexResult, ShaderError> {
        let shader = self.shader;
        let mut regs = Registers {
            shader,
            inputs,
            constants,
            temps: [[0.; 4]; 32],
            outputs: [[0.; 4]; 12],
            masks: [0; 12],
            predicate: [0.; 4],
            address: [0; 4],
            loop_address: 0,
            result: Default::default(),
        };
        let mut loops: Vec<Repetition> = Vec::new();
        let mut pc = 0;
        while let Some(ins) = shader.instructions.get(pc) {
            let current = pc;
            pc += 1;
            let src = |i| regs.read(&ins.sources[i]);
            match ins.opcode {
                NOP | ENDIF => continue,
                IF | IFC => {
                    let pass = if ins.opcode == IF {
                        src(0)[0] != 0.
                    } else {
                        compare(ins.flags, src(0)[0], src(1)[0])
                    };
                    if !pass {
                        pc = self.jumps[current];
                    }
                    continue;
                }
                ELSE => {
                    pc = self.jumps[current];
                    continue;
                }
                REP | LOOP => {
                    let args = regs.read(ins.sources.last().unwrap());
                    let remaining = (args[0] as i32).clamp(0, 255);
                    let end = self.jumps[current];
                    if remaining == 0 {
                        pc = end;
                        continue;
                    }
                    let previous = regs.loop_address;
                    let step = if ins.opcode == LOOP {
                        regs.loop_address = (args[1] as i32).clamp(-16384, 16384);
                        (args[2] as i32).clamp(-16384, 16384)
                    } else {
                        0
                    };
                    loops.push(Repetition {
                        body: pc,
                        end,
                        remaining,
                        previous,
                        step,
                    });
                    continue;
                }
                ENDREP | ENDLOOP => {
                    let frame = loops.last_mut().unwrap();
                    frame.remaining -= 1;
                    if frame.remaining > 0 {
                        regs.loop_address += frame.step;
                        pc = frame.body;
                    } else {
                        regs.loop_address = loops.pop().unwrap().previous;
                    }
                    continue;
                }
                BREAK | BREAKC | BREAKP => {
                    let stop = match ins.opcode {
                        BREAK => true,
                        BREAKP => src(0)[0] != 0.,
                        _ => compare(ins.flags, src(0)[0], src(1)[0]),
                    };
                    if stop {
                        let frame = loops.pop().unwrap();
                        regs.loop_address = frame.previous;
                        pc = frame.end;
                    }
                    continue;
                }
                _ => {}
            }
            let a = src(0);
            let binary = |f: fn(f32, f32) -> f32| {
                let b = src(1);
                std::array::from_fn(|lane| f(a[lane], b[lane]))
            };
            let value = match ins.opcode {
                MOV | MOVA => a,
                SETP => {
                    let b = src(1);
                    std::array::from_fn(|i| f32::from(compare(ins.flags, a[i], b[i])))
                }
                ABS => a.map(f32::abs),
                SGN => a.map(|x| f32::from(x > 0.) - f32::from(x < 0.)),
                POW => [a[0].abs().powf(src(1)[0]); 4],
                CRS => {
                    let b = src(1);
                    [
                        a[1] * b[2] - a[2] * b[1],
                        a[2] * b[0] - a[0] * b[2],
                        a[0] * b[1] - a[1] * b[0],
                        1.,
                    ]
                }
                NRM => {
                    let l = dot(a, a, 3).sqrt();
                    [a[0] / l, a[1] / l, a[2] / l, 0.]
                }
                LRP => {
                    let b = src(1);
                    let c = src(2);
                    std::array::from_fn(|i| a[i] * b[i] + (1. - a[i]) * c[i])
                }
                SINCOS => [a[0].cos(), a[0].sin(), 0., 0.],
                TEXLDL => {
                    let sampler = &ins.sources[1];
                    let v = sample(sampler.register.index, a);
                    sampler.swizzle.map(|lane| v[lane as usize])
                }
                ADD => binary(|a, b| a + b),
                SUB => binary(|a, b| a - b),
                MUL => binary(|a, b| a * b),
                MIN => binary(f32::min),
                MAX => binary(f32::max),
                SLT => binary(|a, b| f32::from(a < b)),
                SGE => binary(|a, b| f32::from(a >= b)),
                MAD => {
                    let b = src(1);
                    let c = src(2);
                    std::array::from_fn(|i| a[i] * b[i] + c[i])
                }
                RCP => [a[0].recip(); 4],
                RSQ => [a[0].abs().sqrt().recip(); 4],
                DP3 | DP4 => [dot(a, src(1), if ins.opcode == DP3 { 3 } else { 4 }); 4],
                EXP => [a[0].exp2(); 4],
                LOG => [a[0].abs().log2(); 4],
                EXPP if shader.major() > 1 => [a[0].exp2(); 4],
                EXPP => [a[0].floor().exp2(), a[0] - a[0].floor(), a[0].exp2(), 1.],
                LOGP if shader.major() > 1 => [a[0].abs().log2(); 4],
                LOGP => {
                    let x = a[0].abs();
                    let power = x.log2().floor();
                    [power, x / power.exp2(), x.log2(), 1.]
                }
                LIT => [
                    1.,
                    a[0].max(0.),
                    if a[0] > 0. {
                        a[1].max(0.).powf(a[3].clamp(-127.9961, 127.9961))
                    } else {
                        0.
                    },
                    1.,
                ],
                DST => {
                    let b = src(1);
                    [1., a[1] * b[1], a[2], b[3]]
                }
                FRC => a.map(|v| v - v.floor()),
                M4X4..=M3X2 => {
                    let (columns, rows) = matrix_dimensions(ins.opcode);
                    let mut output = [0.; 4];
                    for (i, v) in output[..rows as usize].iter_mut().enumerate() {
                        let mut source = ins.sources[1];
                        source.register.index += i as u32;
                        *v = dot(a, regs.read(&source), columns as usize);
                    }
                    output
                }
                _ => {
                    return Err(ShaderError::unsupported(
                        ins.offset,
                        "software vertex instruction",
                    ));
                }
            };
            let mut dst = ins.destination.unwrap();
            if let Some(pred) = ins.predicate {
                for (i, v) in regs.read(&pred).iter().enumerate() {
                    if *v == 0. {
                        dst.mask &= !(1 << i);
                    }
                }
            }
            if dst.mask != 0 {
                regs.write(dst, value);
            }
        }
        if shader.major() >= 3 {
            for (slot, value) in regs.outputs.into_iter().enumerate() {
                for decl in shader.declarations(Register::new(File::Varying, slot as u32)) {
                    let mask = decl.mask & regs.masks[slot];
                    if decl.semantic.usage == SemanticUsage::Position && decl.semantic.index == 0 {
                        regs.result.position = value;
                    } else {
                        regs.result.declared.push((decl.semantic, value, mask));
                    }
                }
            }
        }
        Ok(regs.result)
    }
}

fn compare(flags: u8, a: f32, b: f32) -> bool {
    match flags {
        1 => a > b,
        2 => a == b,
        3 => a >= b,
        4 => a < b,
        5 => a != b,
        6 => a <= b,
        _ => unreachable!("validated comparison"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shaders::Api;

    #[test]
    fn software_vs3_resolves_boolean_branches_integer_repeats_and_texture_registers() {
        let tokens: &[u32] = &[
            0xfffe0300, 0x0200001f, 0x80000000, 0x900f0007, // dcl_position v7
            0x0200001f, 0x80000000, 0xe00f0003, // dcl_position o3
            0x0200001f, 0x8000000a, 0xe00f0002, // dcl_color o2
            0x0200001f, 0x90000000, 0xa00f0801, // dcl_2d s1
            0x02000001, 0xe00f0003, 0x90e40007, 0x0300005f, 0x800f0000, 0x90e40007,
            0xa0e40801, // texldl r0,v7,s1
            0x01000026, 0xf0e40000, // rep i0
            0x01000028, 0xe0e40800, // if b0
            0x03000002, 0x800f0000, 0x80e40000, 0xa0e40000, // add r0,r0,c0
            42,         // else
            0x02000001, 0x800f0000, 0xa0e40001, // mov r0,c1
            43, 39, // endif; endrep
            0x02000001, 0xe00f0002, 0x80e40000, 0xffff,
        ];
        let bytes = tokens
            .iter()
            .copied()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>();
        let shader = Shader::decode(Api::D3d9, &bytes).unwrap();
        let code = shader.software_vertices();
        let mut constants = ConstantBank::default();
        constants.floats[0] = [0.1, 0.2, 0.3, 0.4];
        constants.floats[1] = [7.; 4];
        constants.integers[0] = [2, 0, 0, 0];
        let mut inputs = [[0.; 4]; 16];
        inputs[7] = [0.5, -0.25, 0.75, 1.];
        let run = |constants: &ConstantBank| {
            let value = code
                .run(&inputs, constants, |slot, coords| {
                    assert_eq!(slot, 1);
                    assert_eq!(coords, inputs[7]);
                    [0.25; 4]
                })
                .unwrap();
            assert_eq!(value.position, inputs[7]);
            assert_eq!(value.declared[0].2, 15);
            value.declared[0].1
        };
        assert_eq!(run(&constants), [7.; 4]);
        constants.booleans[0][0] = 1;
        for (i, v) in run(&constants).into_iter().enumerate() {
            assert!((v - (0.25 + 2. * constants.floats[0][i])).abs() < 0.00001);
        }
    }
}
