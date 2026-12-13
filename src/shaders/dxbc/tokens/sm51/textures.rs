//! Project large Texture2D ranges onto a 1-based layer map and a
//! Texture2DArray. Zero means null, including reads past the captured map.
use super::*;

#[derive(Clone, Copy)]
pub(super) struct TextureArray {
    pub slot: u32,
    pub count: u32,
}

impl Registers {
    pub(crate) fn texture_array(&self, slot: u32) -> Option<(u32, u32)> {
        self.textures
            .iter()
            .find(|a| slot == a.slot || slot == a.slot + 1)
            .map(|a| (a.slot, a.count))
    }
}

pub(super) fn is_2d(token: u32) -> bool {
    token & 0x00ff_ffff == 0x1858
}

impl TextureArray {
    pub(super) fn declare(self, result: &mut Vec<u32>, layout: u32) {
        result.extend([0x0400_00a2, 0x0010_7000, self.slot, 4]);
        result.extend([0x0400_4058, 0x0010_7000, self.slot + 1, layout]);
    }
}

pub(super) struct Access {
    pub start: usize,
    layer: u32,
    dst: [u32; 2],
    query: Option<(u32, bool)>,
}

impl Access {
    // A null SRV always reads zero, even when a sampler uses border color.
    pub(super) fn finish(self, body: &mut Vec<u32>) {
        if let Some((swizzle, reciprocal)) = self.query {
            // The backing D2Array reports its physical layer count in z.
            // A D2 query always returns zero there, before the user swizzle.
            // Match dx_dimensions_bits for a null reciprocal query.
            let value = self.layer + 2;
            let zero = if reciprocal {
                f32::INFINITY.to_bits()
            } else {
                0
            };
            body.extend([
                0x0500_0036,
                0x0010_0042,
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
                zero,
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
    if !(query || opcode == 45 || samplers::supports(opcode))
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
            2 if (*ext & 0x7fff_ffff) >> 6 == 3 => *ext = (*ext & 0x8000_0000) | (8 << 6) | 2,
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
            query: Some((swizzle, opcode >> 11 == 1)),
        });
    }
    // Load uses an integer slice and a mip in w. Sample uses a float
    // slice and only xy contributes to its spatial gradients.
    let lanes = if opcode == 45 { 0xb0 } else { 0x30 };
    op(54, &[&[0x0010_0002 | lanes, coord], &prefix[d..coord_end]]);
    op(
        30,
        &[&[0x0010_0042, coord, 0x0010_000a, layer, 0x4001, u32::MAX]],
    );
    if opcode != 45 {
        // Null descriptors sample a safe slice before masking their result.
        op(
            55,
            &[&[
                0x0010_0042,
                coord,
                0x0010_000a,
                layer,
                0x0010_002a,
                coord,
                0x4001,
                0,
            ]],
        );
        op(86, &[&[0x0010_0042, coord, 0x0010_002a, coord]]);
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
