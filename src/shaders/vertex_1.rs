// Software vertex processing for Direct3D 8 ProcessVertices uses the same decoded
// shader, declarations, swizzles and constant definitions as the GPU path.
use super::decode::{Destination, File, Register, Source, matrix_dimensions, op::*};
use super::{FLOAT_CONSTANTS, Shader, ShaderError, Stage};

type Vector = [f32; 4];
#[derive(Default)]
pub(crate) struct VertexResult {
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
    constants: &'a [Vector; FLOAT_CONSTANTS],
    temps: [Vector; 12],
    address: i32,
    result: VertexResult,
}

impl Registers<'_> {
    fn read(&self, src: &Source) -> Vector {
        let index = src.register.index as usize;
        let value = match src.register.file {
            File::Float => {
                let i = (index as i64)
                    + if src.relative.is_some() {
                        i64::from(self.address)
                    } else {
                        0
                    };
                usize::try_from(i)
                    .ok()
                    .filter(|n| *n < self.shader.profile.float_limit())
                    .and_then(|n| self.constants.get(n).map(|value| (n, value)))
                    .map_or([0.; 4], |(n, value)| {
                        self.shader
                            .definitions
                            .get(&Register::new(File::Float, n as u32))
                            .map_or(*value, |bits| bits.map(f32::from_bits))
                    })
            }
            File::Input => self.inputs[index],
            File::Temp => self.temps[index],
            File::Address => [self.address as f32; 4],
            _ => unreachable!("validated vertex shader 1.1 source"),
        };
        let value = src.swizzle.map(|lane| value[lane as usize]);
        if src.modifier == 1 {
            value.map(|v| -v)
        } else {
            value
        }
    }

    fn write(&mut self, dst: Destination, value: Vector) {
        let index = dst.register.index as usize;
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
            File::Varying => {
                result.texture_masks[index] |= dst.mask;
                &mut result.textures[index]
            }
            File::Temp => &mut self.temps[index],
            File::Address => {
                self.address = value[0].floor() as i32;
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

impl Shader {
    pub(crate) fn process_vertex_1(
        &self,
        inputs: &[Vector; 16],
        constants: &[Vector; FLOAT_CONSTANTS],
    ) -> Result<VertexResult, ShaderError> {
        if self.stage() != Stage::Vertex || self.major() != 1 {
            return Err(ShaderError::link(
                "software vertex processing requires vs_1_1",
            ));
        }
        let mut regs = Registers {
            shader: self,
            inputs,
            constants,
            temps: [[0.; 4]; 12],
            address: 0,
            result: VertexResult::default(),
        };
        for ins in &self.instructions {
            if ins.opcode == NOP {
                continue;
            }
            let src = |i| regs.read(&ins.sources[i]);
            let a = src(0);
            let binary = |f: fn(f32, f32) -> f32| {
                let b = src(1);
                std::array::from_fn(|lane| f(a[lane], b[lane]))
            };
            let value = match ins.opcode {
                MOV => a,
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
                EXPP => [a[0].floor().exp2(), a[0] - a[0].floor(), a[0].exp2(), 1.],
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
            regs.write(ins.destination.unwrap(), value);
        }
        Ok(regs.result)
    }
}
