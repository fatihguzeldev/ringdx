//! Project non-array views onto the matching array dimension. A 1-based
//! selector map leaves zero for nulls and reads past the captured map.
use super::*;

#[derive(Clone, Copy)]
pub(super) struct TextureArray {
    pub slot: u32,
    pub count: u32,
    pub shape: Shape,
}

impl Registers {
    pub(crate) fn texture_array(&self, slot: u32) -> Option<(u32, u32)> {
        self.textures
            .iter()
            .find(|a| slot == a.slot || slot == a.slot + 1)
            .map(|a| (a.slot, a.count))
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Shape {
    D1 = 2,
    D2 = 3,
    D2Ms = 4,
    Cube = 6,
}

pub(super) fn shape(token: u32) -> Option<Shape> {
    match token & 0x00ff_ffff {
        0x1058 => Some(Shape::D1),
        0x1858 => Some(Shape::D2),
        0x3058 => Some(Shape::Cube),
        control if control & 0x0080_ffff == 0x2058 => Some(Shape::D2Ms),
        _ => None,
    }
}

impl Shape {
    fn array(self) -> u32 {
        match self {
            Self::D1 => 7,
            Self::D2 => 8,
            Self::D2Ms => 9,
            Self::Cube => 10,
        }
    }

    fn axis(self) -> u32 {
        match self {
            Self::D1 => 1,
            Self::D2 | Self::D2Ms => 2,
            Self::Cube => 3,
        }
    }
}

impl TextureArray {
    pub(super) fn declare(self, result: &mut Vec<u32>, declaration: &[u32]) {
        let samples = declaration[0] & 0x007f_0000;
        let token = 0x0400_0058 | self.shape.array() << 11 | samples;
        result.extend([0x0400_00a2, 0x0010_7000, self.slot, 4]);
        result.extend([token, 0x0010_7000, self.slot + 1, declaration[5]]);
    }
}

struct Query {
    shape: Shape,
    swizzle: u32,
    reciprocal: bool,
}

pub(super) struct Access {
    pub start: usize,
    layer: u32,
    dst: [u32; 2],
    query: Option<Query>,
}

impl Access {
    // A null SRV always reads zero, even when a sampler uses border color.
    pub(super) fn finish(self, body: &mut Vec<u32>) {
        if let Some(Query {
            shape,
            swizzle,
            reciprocal,
        }) = self.query
        {
            // Hide the backing layer count before the original swizzle.
            // Match dx_dimensions_bits for a null reciprocal query.
            let value = self.layer + 2;
            let zero = if reciprocal {
                f32::INFINITY.to_bits()
            } else {
                0
            };
            body.extend([
                0x0500_0036,
                if shape == Shape::D1 {
                    0x0010_0022
                } else {
                    0x0010_0042
                },
                value,
                0x4001,
                0,
                0x0c00_0037,
                0x0010_00f2,
                value,
                0x0010_000a,
                self.layer,
                0x0010_0e46,
                value,
                0x4002,
                zero,
                if shape == Shape::D1 { 0 } else { zero },
                0,
                0,
                0x0500_0036,
                self.dst[0],
                self.dst[1],
                0x0010_0000 | swizzle,
                value,
            ]);
            return;
        }
        body.extend([
            0x0900_0037,
            self.dst[0],
            self.dst[1],
            0x0010_000a,
            self.layer,
            0x0010_0e46,
            self.layer + 2,
            0x4001,
            0,
        ]);
    }
}

/// Rewrite up to and including the resource operand. Samplers, LOD and
/// gradients still go through the ordinary register linker afterwards.
pub(super) fn prepare(
    body: &mut Vec<u32>,
    start: usize,
    selector: arrays::Selector<'_>,
    shape: Shape,
) -> Result<Access, ShaderError> {
    let invalid = || ShaderError::invalid(selector.at, "invalid SM5.1 texture array load");
    let prefix = body.split_off(start);
    let header = extended_end(&prefix, 0).ok_or_else(invalid)?;
    let d = operand_end(&prefix, header).ok_or_else(invalid)?;
    let opcode = prefix[0] & 0x00ff_ffff;
    let coord_end = operand_end(&prefix, d).ok_or_else(invalid)?;
    let end = if matches!(opcode, 127 | 128) {
        operand_end(&prefix, coord_end).ok_or_else(invalid)?
    } else {
        coord_end
    };
    if end != prefix.len() {
        return Err(invalid());
    }
    let dst = &prefix[header..d];
    let mask = dst[0] & 0xf0;
    let query = opcode & 2047 == 61;
    if !(query || matches!(opcode, 45 | 46) || samplers::supports(opcode))
        || mask == 0
        || dst.len() != 2
        || !matches!(dst[0] & !0xf0, 0x0010_0002 | 0x0010_2002)
    {
        return Err(ShaderError::unsupported(
            selector.at,
            "SM5.1 texture array operation",
        ));
    }
    let mut extensions = prefix[1..header].to_vec();
    for ext in &mut extensions {
        match *ext & 63 {
            1 if *ext & (15 << 17) == 0 => {}
            2 if (*ext & 0x7fff_ffff) >> 6 == shape as u32 => {
                *ext = (*ext & 0x8000_0000) | (shape.array() << 6) | 2
            }
            3 => {}
            _ => {
                return Err(ShaderError::unsupported(
                    selector.at,
                    "SM5.1 texture array controls",
                ));
            }
        }
    }
    let mut op = |code: u32, operands: &[&[u32]]| {
        let begin = body.len();
        body.push(code);
        for words in operands {
            body.extend_from_slice(words);
        }
        body[begin] |= ((body.len() - begin) as u32) << 24;
    };
    selector.fetch(&mut op, 0x10, query)?;
    let layer = selector.temps;
    let coord = layer + 1;
    let value = layer + 2;
    let swizzle = selector.operand[0] & 0xfff;
    if query {
        let start = body.len();
        body.push(prefix[0] & 0x80ff_ffff);
        body.extend(extensions);
        body.extend([0x0010_00f2, value]);
        body.extend_from_slice(&prefix[d..]);
        body.extend([0x0010_7e46, selector.slot + 1]);
        return Ok(Access {
            start,
            layer,
            dst: [dst[0], dst[1]],
            query: Some(Query {
                shape,
                swizzle,
                reciprocal: opcode >> 11 == 1,
            }),
        });
    }
    // Append the layer after the spatial coordinates. Ordinary loads use
    // a mip in w, while multisample loads keep a separate sample operand.
    let axis = shape.axis();
    let write_layer = 0x0010_0002 | (0x10 << axis);
    let read_layer = 0x0010_000a | (axis << 4);
    let spatial = (0x10 << axis) - 0x10;
    let lanes = if opcode == 45 {
        spatial | 0x80
    } else {
        spatial
    };
    op(54, &[&[0x0010_0002 | lanes, coord], &prefix[d..coord_end]]);
    op(
        30,
        &[&[write_layer, coord, 0x0010_000a, layer, 0x4001, u32::MAX]],
    );
    if !matches!(opcode, 45 | 46) {
        // Null descriptors sample a safe slice before masking their result.
        op(
            55,
            &[&[
                write_layer,
                coord,
                0x0010_000a,
                layer,
                read_layer,
                coord,
                0x4001,
                0,
            ]],
        );
        op(86, &[&[write_layer, coord, read_layer, coord]]);
    }
    let start = body.len();
    body.push(prefix[0] & 0x80ff_ffff);
    body.extend(extensions);
    body.extend([0x0010_0002 | mask, value, 0x0010_0e46, coord]);
    // Gather's programmable offset follows the coordinate unmodified.
    body.extend_from_slice(&prefix[coord_end..]);
    body.extend([0x0010_7000 | swizzle, selector.slot + 1]);
    Ok(Access {
        start,
        layer,
        dst: [dst[0], dst[1]],
        query: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shaders::dxbc::{ComputeShader, TextureDimension};

    #[test]
    fn indexed_gathers_and_lod_validate_with_independent_sampler_rows() {
        use crate::shaders::{
            ShaderStage,
            dxbc::{Pipeline, Shader, enable_extended_sampler_source},
        };
        let vertex =
            Shader::parse(&crate::test_dxbc::vertex_shader(), ShaderStage::Vertex).unwrap();
        for (comparison, offset) in [(false, false), (false, true), (true, false), (true, true)] {
            let pixel = crate::test_dxbc::indexed_gather_pixel_shader(comparison, offset);
            let (tokens, slots) = RegisterLink::layered()
                .shader(&pixel, &|_, _, _| BindingRange::Root {
                    visibility: 0,
                    table_end: Some(u32::MAX),
                })
                .unwrap();
            let pixel =
                Shader::parse_with_bindings(&tokens, ShaderStage::Pixel, slots.binding_model())
                    .unwrap();
            let pipeline = Pipeline::link(&vertex, &pixel).unwrap();
            assert_eq!(pipeline.textures().len(), 1);
            assert!(pipeline.samplers()[0].indexed);
            assert!(pipeline.sample_pairs()[0].gather);
            let source = enable_extended_sampler_source(Cow::Borrowed(pipeline.source()));
            assert!(source.contains("clamp(state_color"));
            if !comparison {
                assert!(source.contains("+ state_bias;"));
            }
            let module = naga::front::wgsl::parse_str(&source)
                .unwrap_or_else(|e| panic!("{}", e.emit_to_string(&source)));
            naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::all(),
            )
            .validate(&module)
            .unwrap();
        }
    }

    #[test]
    fn layered_samples_keep_the_sampler_selector_independent() {
        let (tokens, slots) = RegisterLink::default()
            .shader(
                include_bytes!("../../../../../tests/support/dxil/sampled_textures.cs.dxil"),
                &|file, _, first| BindingRange::Root {
                    visibility: 0,
                    table_end: Some(first + if file == File::Srv { 999_999 } else { 15 }),
                },
            )
            .unwrap();
        let shader = ComputeShader::parse_linked(&tokens).unwrap();
        assert_eq!(shader.textures().len(), 1);
        assert_eq!(shader.textures()[0].dimension, TextureDimension::D2Array);
        assert_eq!(slots.texture_array(1), Some((0, 1_000_000)));
        assert_eq!(shader.samplers().len(), 16);
        assert_eq!(slots.location(File::Sampler, 15), (18, 6));
        let module = naga::front::wgsl::parse_str(shader.source()).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap();
    }
}
