//! Project texture views onto the matching array dimension. The selector map
//! holds a 1-based offset and, for array views, the local slice count. A zero
//! offset marks nulls and reads past the captured map.
use super::*;
use crate::shaders::dxbc::{TextureDimension, TextureUse};

#[derive(Clone, Copy)]
pub(super) struct TextureArray {
    pub slot: u32,
    pub count: u32,
    pub shape: Shape,
}

impl Registers {
    pub(crate) fn texture_array(&self, slot: u32) -> Option<(u32, u32, TextureDimension)> {
        self.textures
            .iter()
            .find(|a| slot == a.slot || slot == a.slot + 1)
            .map(|a| (a.slot, a.count, a.shape.dimension))
    }
}

#[derive(Clone, Copy)]
pub(super) struct Shape {
    dimension: TextureDimension,
    token: u32,
}

pub(super) fn shape(token: u32) -> Option<Shape> {
    let control = token & 0x00ff_ffff;
    let token = control >> 11 & 31;
    let dimension = super::super::texture_dimension(token, 0).ok()?;
    let allowed = if dimension.is_multisampled() {
        0x007f_0000
    } else {
        0
    };
    if control & !allowed != (88 | token << 11) {
        return None;
    }
    Some(Shape { dimension, token })
}

impl Shape {
    fn array(self) -> u32 {
        use TextureDimension::*;
        match self.dimension {
            D1 => 7,
            D2 => 8,
            D2Ms => 9,
            Cube => 10,
            _ => self.token,
        }
    }

    fn has_slices(self) -> bool {
        self.dimension != TextureDimension::D3 && self.array() == self.token
    }

    fn axis(self) -> u32 {
        match self.array() {
            7 => 1,
            8 | 9 => 2,
            10 => 3,
            _ => unreachable!(),
        }
    }
}

impl TextureArray {
    pub(super) fn declare(self, result: &mut Vec<u32>, declaration: &[u32]) {
        let samples = declaration[0] & 0x007f_0000;
        let token = 0x0400_0058 | self.shape.array() << 11 | samples;
        // Use the same variable-width metadata decoder as buffer arrays.
        result.extend([0x0400_00a2, 0x0010_7000, self.slot, 8]);
        result.extend([token, 0x0010_7000, self.slot + 1, declaration[5]]);
    }
}

// Residency variants retain their opcode and trailing LOD clamp. For
// projection only, they use the base instruction's coordinates and sampler.
pub(super) fn operation(code: u32) -> u32 {
    match super::super::feedback_opcode(code) {
        Some((base, _)) if matches!(base, 45 | 46) || samplers::supports(base) => base,
        _ => code,
    }
}

struct Query {
    shape: Shape,
    swizzle: u32,
    mode: u32,
}

pub(super) struct Access {
    pub start: usize,
    layer: u32,
    dst: Option<[u32; 2]>,
    status: Option<[u32; 2]>,
    query: Option<Query>,
}

impl Access {
    // A null SRV always reads zero, even when a sampler uses border color.
    pub(super) fn finish(self, body: &mut Vec<u32>) {
        // A null selector may have touched the first safe layer. Suppress
        // that layer's residency result, just as for an unbound SRV.
        if let Some([token, register]) = self.status {
            body.extend([
                0x0900_0037,
                token,
                register,
                0x0010_000a,
                self.layer,
                0x0010_003a,
                self.layer,
                0x4001,
                0,
            ]);
        }
        let Some(dst) = self.dst else { return };
        if let Some(Query {
            shape,
            swizzle,
            mode,
        }) = self.query
        {
            // Hide the backing layer count before the original swizzle.
            // Match dx_dimensions_bits for a null reciprocal query.
            let value = self.layer + 2;
            let zero = if mode == 1 {
                f32::INFINITY.to_bits()
            } else {
                0
            };
            let volume = shape.dimension == TextureDimension::D3;
            let one_dimensional = shape.array() == 7;
            let component = if one_dimensional {
                0x0010_0022
            } else {
                0x0010_0042
            };
            if shape.has_slices() {
                // An invalid mip already returns zero for the array count.
                // RESINFO_RCPFLOAT only reciprocates spatial dimensions.
                let count = self.layer + 1;
                let original = if one_dimensional {
                    0x0010_001a
                } else {
                    0x0010_002a
                };
                let convert = if mode == 2 { 54 } else { 86 };
                body.extend([
                    0x0500_0000 | convert,
                    0x0010_0012,
                    count,
                    0x0010_001a,
                    self.layer,
                    0x0900_0037,
                    component,
                    value,
                    original,
                    value,
                    0x0010_000a,
                    count,
                    0x4001,
                    0,
                ]);
            } else if !volume {
                body.extend([0x0500_0036, component, value, 0x4001, 0]);
            }
            body.extend([
                0x0c00_0037,
                0x0010_00f2,
                value,
                0x0010_000a,
                self.layer,
                0x0010_0e46,
                value,
                0x4002,
                zero,
                if one_dimensional { 0 } else { zero },
                if volume { zero } else { 0 },
                0,
                0x0500_0036,
                dst[0],
                dst[1],
                0x0010_0000 | swizzle,
                value,
            ]);
            return;
        }
        body.extend([
            0x0900_0037,
            dst[0],
            dst[1],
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
    let color_end = operand_end(&prefix, header).ok_or_else(invalid)?;
    let code = prefix[0] & 0x00ff_ffff;
    let opcode = operation(code);
    let feedback = opcode != code;
    let d = if feedback {
        operand_end(&prefix, color_end).ok_or_else(invalid)?
    } else {
        color_end
    };
    let dst = match prefix[header..color_end] {
        [0xd000] if feedback => None,
        [token, register]
            if token & 0xf0 != 0 && matches!(token & !0xf0, 0x0010_0002 | 0x0010_2002) =>
        {
            Some([token, register])
        }
        _ => return Err(invalid()),
    };
    let status = match prefix[color_end..d] {
        [] | [0xd000] => None,
        [token, register] if token & !0xf0 == 0x0010_0002 && (token & 0xf0).count_ones() == 1 => {
            Some([token, register])
        }
        _ => return Err(invalid()),
    };
    let sample_query = matches!(opcode & 2047, 110 | 111);
    let coord_end = if sample_query {
        d // SAMPLE_INFO and SAMPLE_POS take the SRV before any other source.
    } else {
        operand_end(&prefix, d).ok_or_else(invalid)?
    };
    let end = if matches!(opcode, 127 | 128) {
        operand_end(&prefix, coord_end).ok_or_else(invalid)?
    } else {
        coord_end
    };
    if end != prefix.len() {
        return Err(invalid());
    }
    let mask = dst.map_or(0xf0, |target| target[0] & 0xf0);
    let dimensions = opcode & 2047 == 61;
    let query = dimensions || sample_query;
    if !(query || matches!(opcode, 45 | 46) || samplers::supports(opcode)) {
        return Err(ShaderError::unsupported(
            selector.at,
            "SM5.1 texture array operation",
        ));
    }
    let volume = shape.dimension == TextureDimension::D3;
    let mut extensions = prefix[1..header].to_vec();
    for ext in &mut extensions {
        match *ext & 63 {
            1 if volume || *ext & (15 << 17) == 0 => {}
            2 if (*ext & 0x7fff_ffff) >> 6 == shape.token => {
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
    let fields = if !query && !shape.dimension.is_multisampled() {
        0x70 // layer, slice count, view-relative minimum LOD
    } else if shape.has_slices() {
        0x30
    } else {
        0x10
    };
    selector.fetch(&mut op, fields, query)?;
    let layer = selector.temps;
    let coord = layer + 1;
    let value = layer + 2;
    let swizzle = selector.operand[0] & 0xfff;
    // W holds the full one-based layer for both dimensions queries and
    // sampling. X retains the component routes and is zero only for a
    // null selector. Arrays pack the routes with their local slice count
    // in Y, leaving all 32 bits available for the backing layer.
    let packed = [0x0010_000a, layer];
    let base = [0x0010_0082, layer];
    let mask_bits = [0x4001, TextureUse::LAYER_MASK];
    if shape.has_slices() {
        let count = [0x0010_001a, layer];
        op(54, &[&base, &packed]);
        op(54, &[&[0x0010_0012, layer], &count]);
        op(1, &[&[0x0010_0022, layer], &count, &mask_bits]);
    } else {
        op(1, &[&base, &packed, &mask_bits]);
    }
    let destinations = |body: &mut Vec<u32>| {
        let lanes = if query { 0xf0 } else { mask };
        body.extend([0x0010_0002 | lanes, value]);
        if status.is_some() {
            // The residency result replaces the base after sampling.
            body.extend([0x0010_0082, layer]);
        } else if feedback {
            body.push(0xd000);
        }
    };
    // A volume selector picks a complete mip chain in the atlas. Leave
    // all three spatial coordinates and the load's mip untouched.
    if query || volume {
        let start = body.len();
        body.push(prefix[0] & 0x80ff_ffff);
        body.extend(extensions);
        destinations(body);
        body.extend_from_slice(&prefix[d..]);
        // Sample queries already see the original count and sample pattern.
        // Dimensions need the descriptor-local count before swizzling.
        let resource = if dimensions {
            0x0010_7e46
        } else {
            0x0010_7000 | swizzle
        };
        body.extend([resource, selector.slot + 1]);
        return Ok(Access {
            start,
            layer,
            dst,
            status,
            query: dimensions.then_some(Query {
                shape,
                swizzle,
                mode: opcode >> 11,
            }),
        });
    }
    // Append the layer after the spatial coordinates. Ordinary loads use
    // a mip in w, while multisample loads keep a separate sample operand.
    let axis = shape.axis();
    let write_layer = 0x0010_0002 | (0x10 << axis);
    let read_layer = 0x0010_000a | (axis << 4);
    let mut lanes = (0x10 << axis) - 0x10;
    if opcode == 45 {
        lanes |= 0x80;
    }
    if shape.has_slices() {
        lanes |= 0x10 << axis;
    }
    op(54, &[&[0x0010_0002 | lanes, coord], &prefix[d..coord_end]]);
    let base = [0x0010_003a, layer];
    let slice = [read_layer, coord];
    let target = [write_layer, coord];
    let minus_one = [0x4001, u32::MAX];
    if shape.has_slices() {
        let count = [0x0010_001a, layer];
        let scratch = [0x0010_0012, value];
        let limit = [0x0010_000a, value];
        if matches!(opcode, 45 | 46) {
            // Loads outside the selected view must not leak neighboring layers.
            op(79, &[&scratch, &slice, &count]);
            op(1, &[&[0x0010_0012, layer], &packed, &limit]);
        } else {
            // Round and clamp relative to this view before adding its base.
            op(64, &[&target, &slice]);
            op(28, &[&target, &slice]);
            op(30, &[&scratch, &count, &minus_one]);
            op(84, &[&target, &slice, &limit]);
        }
        op(30, &[&target, &slice, &base]);
        op(30, &[&target, &slice, &minus_one]);
    } else {
        op(30, &[&target, &base, &minus_one]);
    }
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
    destinations(body);
    body.extend([0x0010_0e46, coord]);
    // Gather's programmable offset follows the coordinate unmodified.
    body.extend_from_slice(&prefix[coord_end..]);
    body.extend([0x0010_7000 | swizzle, selector.slot + 1]);
    Ok(Access {
        start,
        layer,
        dst,
        status,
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
            assert!(pipeline.textures()[0].indexed);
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
        assert_eq!(
            slots.texture_array(1),
            Some((0, 1_000_000, TextureDimension::D2))
        );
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
