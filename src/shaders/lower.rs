use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

use super::decode::{
    Declaration, Destination, File, Instruction, Register, Source, matrix_dimensions, op,
};
use super::{
    Semantic, SemanticUsage, Shader, ShaderError, Stage, TextureDimension, VertexDeclaration,
    VertexElement, VertexFormat,
};

const POSITION: Semantic = Semantic::new(SemanticUsage::Position, 0);
const POSITION_T: Semantic = Semantic::new(SemanticUsage::PositionT, 0);
const DIFFUSE: Semantic = Semantic::new(SemanticUsage::Color, 0);
use super::CombinerStage;
pub const OCCLUSION_TARGET: usize = 4;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Attribute {
    pub location: u32,
    pub stream: u32,
    pub offset: u32,
    pub format: VertexFormat,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Sampler {
    /// The texture is bound here and its sampler is bound at the next binding.
    pub binding: u32,
    pub stage: Stage,
    pub slot: u32,
    pub dimension: TextureDimension,
}

/// An immutable program variant with a validated shader and vertex input pairing.
#[derive(Clone, Debug)]
pub struct LinkedProgram {
    wgsl: String,
    attributes: Vec<Attribute>,
    samplers: Vec<Sampler>,
    color_targets: u32,
    color_mask: u32,
    writes_depth: bool,
    reads_face: bool,
    fixed_transform: bool,
    texture_transforms: bool,
    lighting: bool,
}

impl LinkedProgram {
    pub fn link(
        vertex: &Shader,
        pixel: &Shader,
        declaration: &VertexDeclaration,
    ) -> Result<Self, ShaderError> {
        Self::link_optional(Some(vertex), Some(pixel), declaration)
    }

    pub fn link_optional(
        vertex: Option<&Shader>,
        pixel: Option<&Shader>,
        declaration: &VertexDeclaration,
    ) -> Result<Self, ShaderError> {
        Self::link_with_stages(
            vertex,
            pixel,
            declaration,
            &std::array::from_fn(|slot| CombinerStage {
                coord: slot as u8,
                ..Default::default()
            }),
            None,
            false,
        )
    }

    pub(crate) fn link_with_stages(
        vertex: Option<&Shader>,
        pixel: Option<&Shader>,
        declaration: &VertexDeclaration,
        stages: &[CombinerStage; 8],
        points: Option<bool>,
        clip: bool,
    ) -> Result<Self, ShaderError> {
        if vertex.is_some_and(|shader| shader.stage() != Stage::Vertex)
            || pixel.is_some_and(|shader| shader.stage() != Stage::Pixel)
        {
            return Err(ShaderError::link(
                "a shader was supplied for the wrong stage",
            ));
        }
        if stages[0].color_op > 1 && pixel.is_some() {
            return Err(ShaderError::link(
                "fixed stage zero requires fixed pixel processing",
            ));
        }

        let vertex_registers = vertex.map(registers).unwrap_or_default();
        let pixel_registers = pixel.map(registers).unwrap_or_default();
        let mut interface = Interface::new(
            vertex,
            pixel,
            declaration,
            &vertex_registers,
            &pixel_registers,
            stages,
            points,
        )?;

        interface.clip = clip && !interface.position_transformed;
        let mut samplers = Vec::new();
        for shader in [vertex, pixel].into_iter().flatten() {
            for &slot in &shader.used_samplers {
                samplers.push(Sampler {
                    binding: 2 + 2 * samplers.len() as u32,
                    stage: shader.stage(),
                    slot,
                    dimension: shader.samplers[&slot],
                });
            }
        }
        for (slot, stage) in stages
            .iter()
            .enumerate()
            .take_while(|(_, s)| s.color_op > 1)
        {
            if let Some(dimension) = stage.texture {
                samplers.push(Sampler {
                    binding: 2 + 2 * samplers.len() as u32,
                    stage: Stage::Pixel,
                    slot: slot as u32,
                    dimension,
                });
            }
        }
        let outputs = Outputs::new(pixel)?;
        let fixed_transform = vertex.is_none() && !interface.position_transformed;
        let mut wgsl = String::with_capacity(4096);
        wgsl.push_str(
            "struct D3dConstants { f: array<vec4f, 256>, i: array<vec4i, 16>, b: array<vec4u, 16>, bump: array<array<vec4f, 2>, 8>, }\n\
             @group(0) @binding(0) var<uniform> vertex_constants: D3dConstants;\n\
             @group(0) @binding(1) var<uniform> pixel_constants: D3dConstants;\n\
             struct DrawParameters { viewport: vec4f, alpha: vec4u, fog_modes: vec4u, fog_params: vec4f, world_view: mat4x4f, point_size:vec4f, point_scale:vec4f, clip_planes:array<vec4f,6>, }\n\
             override alpha_comparison: u32 = 8u;\n\
             @group(0) @binding(64) var<uniform> draw_parameters: DrawParameters;\n",
        );
        wgsl.push_str(include_str!("mono.wgsl"));
        if !samplers.is_empty() {
            wgsl.push_str(
                "fn sampled_color(value: vec4f, opaque_format: bool) -> vec4f {\n    return vec4f(value.rgb, select(value.a, 1.0, opaque_format));\n}\n",
            );
        }
        for stage in [Stage::Vertex, Stage::Pixel] {
            if samplers.iter().any(|sampler| sampler.stage == stage) {
                writeln!(wgsl, "override {}: u32 = 0u;", stage.opaque_mask_override()).unwrap();
            }
        }
        if fixed_transform {
            wgsl.push_str("@group(0) @binding(65) var<uniform> fixed_transform: mat4x4f;\n");
        }
        for sampler in &samplers {
            let prefix = stage_prefix(sampler.stage);
            let dimension = match sampler.dimension {
                TextureDimension::D2 => "2d",
                TextureDimension::Cube => "cube",
                TextureDimension::D3 => "3d",
            };
            writeln!(
                wgsl,
                "@group(0) @binding({}) var {prefix}_texture{}: texture_{dimension}<f32>;",
                sampler.binding, sampler.slot
            )
            .unwrap();
            writeln!(
                wgsl,
                "@group(0) @binding({}) var {prefix}_sampler{}: sampler;",
                sampler.binding + 1,
                sampler.slot
            )
            .unwrap();
        }
        let lighting = interface.normal.is_some()
            || interface.coords.iter().flatten().any(|s| s.generation != 0);
        if lighting {
            wgsl.push_str(include_str!("lighting.wgsl"));
        }
        wgsl.push_str("override add_specular: bool = false;\n");
        wgsl.push_str(include_str!("fog.wgsl"));
        if stages[0].color_op > 1 {
            wgsl.push_str(include_str!("../webgpu/combine.wgsl"));
        }
        interface.emit_declarations(&mut wgsl);
        outputs.emit_declaration(&mut wgsl);
        interface.emit_vertex(&mut wgsl, vertex, &vertex_registers);
        let reads_face = interface
            .pixel_inputs
            .values()
            .any(|input| matches!(input, Input::Face));
        interface.emit_pixel(
            &mut wgsl,
            pixel,
            &pixel_registers,
            &outputs,
            reads_face,
            stages,
        );
        if outputs.depth {
            emit_without_depth(&mut wgsl, &outputs, false, reads_face);
        }
        Ok(Self {
            wgsl,
            attributes: interface.attributes,
            samplers,
            color_targets: outputs.colors,
            color_mask: outputs.color_mask,
            writes_depth: outputs.depth,
            reads_face,
            fixed_transform,
            texture_transforms: interface.coords.iter().flatten().any(|c| c.count != 0),
            lighting,
        })
    }

    pub fn wgsl(&self) -> &str {
        &self.wgsl
    }

    pub fn wgsl_counted(&self) -> String {
        let mut wgsl = self.wgsl.clone();
        let outputs = Outputs {
            colors: self.color_targets,
            color_mask: self.color_mask,
            depth: self.writes_depth,
        };
        wgsl.push_str("struct D3dCountedOutput {\n");
        outputs.emit_fields(&mut wgsl);
        writeln!(wgsl, "    @location({OCCLUSION_TARGET}) count: f32,\n}}").unwrap();
        let (face, argument) = fragment_face(self.reads_face);
        writeln!(wgsl,
            "@fragment fn translated_ps_counted(input: D3dVaryings{face}) -> D3dCountedOutput {{\n    let result = d3d_pixel(input{argument});"
        ).unwrap();
        wgsl.push_str("    return D3dCountedOutput(");
        for index in 0..self.color_targets {
            write!(wgsl, "result.color{index}, ").unwrap();
        }
        if self.writes_depth {
            wgsl.push_str("result.depth, ");
        }
        wgsl.push_str("1.0);\n}\n");
        if outputs.depth {
            emit_without_depth(&mut wgsl, &outputs, true, self.reads_face);
        }
        wgsl
    }

    pub fn attributes(&self) -> &[Attribute] {
        &self.attributes
    }

    pub fn samplers(&self) -> &[Sampler] {
        &self.samplers
    }

    pub fn writes_color(&self, slot: u32) -> bool {
        self.color_mask
            .checked_shr(slot)
            .is_some_and(|mask| mask & 1 != 0)
    }

    pub fn color_targets(&self) -> u32 {
        self.color_targets
    }

    pub fn writes_depth(&self) -> bool {
        self.writes_depth
    }

    pub fn uses_lighting(&self) -> bool {
        self.lighting
    }

    pub(crate) fn uses_texture_transforms(&self) -> bool {
        self.texture_transforms
    }

    pub fn uses_fixed_transform(&self) -> bool {
        self.fixed_transform
    }
}

#[derive(Clone, Copy)]
enum Input {
    Attribute(u32),
    Varying(u32),
    Position,
    Face,
}

#[derive(Clone, Copy, PartialEq)]
enum VaryingValue {
    Register(Register),
    Attribute(u32),
    White,
    LitDiffuse,
    LitSpecular,
    PointUv,
    FixedTexcoord(u8),
    Default,
}

#[derive(Clone, Copy)]
struct FixedTexcoord {
    source: VaryingValue,
    components: u8,
    generation: u8,
    count: u8,
}

struct Varying {
    value: [VaryingValue; 4],
    centroid: bool,
}

struct Interface {
    clip: bool,
    attributes: Vec<Attribute>,
    vertex_inputs: BTreeMap<Register, Input>,
    pixel_inputs: BTreeMap<Register, Input>,
    varyings: Vec<Varying>,
    position: VaryingValue,
    position_transformed: bool,
    points: Option<bool>,
    point_size: Option<VaryingValue>,
    normal: Option<u32>,
    colors: [Option<u32>; 2],
    fixed_specular: Option<usize>,
    stage_rules: [CombinerStage; 8],
    coords: [Option<FixedTexcoord>; 8],
    uvs: [Option<usize>; 8],
    supports_fog: bool,
    fog_source: Option<String>,
}

impl Interface {
    fn new(
        vertex: Option<&Shader>,
        pixel: Option<&Shader>,
        declaration: &VertexDeclaration,
        vertex_registers: &BTreeSet<Register>,
        pixel_registers: &BTreeSet<Register>,
        stages: &[CombinerStage; 8],
        points: Option<bool>,
    ) -> Result<Self, ShaderError> {
        let mut interface = Self {
            clip: false,
            attributes: Vec::new(),
            vertex_inputs: BTreeMap::new(),
            pixel_inputs: BTreeMap::new(),
            varyings: Vec::new(),
            position: VaryingValue::Default,
            position_transformed: false,
            points,
            point_size: None,
            normal: None,
            colors: [None; 2],
            fixed_specular: None,
            stage_rules: *stages,
            coords: [None; 8],
            uvs: [None; 8],
            fog_source: None,
            supports_fog: pixel.is_none_or(|s| s.major() < 3),
        };
        let mut vertex_outputs = BTreeMap::new();
        if let Some(shader) = vertex {
            for &register in vertex_registers {
                if register.file == File::Input {
                    if let Some(element) = vertex_element(shader, declaration, register) {
                        let attribute = interface.attribute(element);
                        interface
                            .vertex_inputs
                            .insert(register, Input::Attribute(attribute));
                    } else if shader.major() < 2 {
                        return Err(ShaderError::link(
                            "vertex input is absent from the declaration",
                        ));
                    }
                } else if shader.major() >= 3 && register.file == File::Varying {
                    for decl in shader.declarations(register) {
                        vertex_outputs.insert(decl.semantic, (register, decl.mask));
                    }
                } else if let Some(semantic) = vertex_output_semantic(register) {
                    vertex_outputs.insert(semantic, (register, 15));
                }
            }
            let (position, _) = vertex_outputs
                .get(&POSITION)
                .copied()
                .ok_or_else(|| ShaderError::link("vertex shader must write a position"))?;
            interface.position = VaryingValue::Register(position);
        } else {
            let (element, transformed) =
                if let Some(element) = find_element(declaration, POSITION_T) {
                    (element, true)
                } else {
                    (
                        find_element(declaration, POSITION).ok_or_else(|| {
                            ShaderError::link("fixed vertex input needs POSITION or POSITIONT")
                        })?,
                        false,
                    )
                };
            if transformed && element.format != VertexFormat::Float4 {
                return Err(ShaderError::link(
                    "positiont requires four float components",
                ));
            }
            interface.position = VaryingValue::Attribute(interface.attribute(element));
            interface.position_transformed = transformed;
            if !transformed
                && let Some(normal) =
                    find_element(declaration, Semantic::new(SemanticUsage::Normal, 0))
            {
                interface.normal = Some(interface.attribute(normal));
                for index in 0..2 {
                    interface.colors[index] = find_element(
                        declaration,
                        Semantic::new(SemanticUsage::Color, index as u8),
                    )
                    .map(|e| interface.attribute(e));
                }
            }
        }

        if points.is_some() {
            let size = Semantic::new(SemanticUsage::PointSize, 0);
            if let Some(&(register, _)) = vertex_outputs.get(&size) {
                interface.point_size = Some(VaryingValue::Register(register));
            } else if vertex.is_none()
                && let Some(element) = find_element(declaration, size)
            {
                interface.point_size = Some(VaryingValue::Attribute(interface.attribute(element)));
            }
        }
        if let Some(shader) = pixel {
            for &register in pixel_registers {
                if register.file == File::Misc {
                    let input = if register.index == 0 {
                        Input::Position
                    } else {
                        Input::Face
                    };
                    interface.pixel_inputs.insert(register, input);
                    continue;
                }
                let fallback;
                let bindings = shader.declarations(register);
                let bindings = if bindings.is_empty() {
                    let Some(semantic) = legacy_pixel_input_semantic(register) else {
                        continue;
                    };
                    fallback = [Declaration {
                        semantic,
                        mask: 15,
                        centroid: false,
                    }];
                    &fallback
                } else {
                    bindings
                };
                let centroid = bindings[0].centroid;
                let mut value = [VaryingValue::Default; 4];
                let mut source_register = None;
                for binding in bindings {
                    if binding.centroid != centroid {
                        return Err(ShaderError::unsupported(
                            0,
                            "mixed interpolation in a packed pixel register",
                        ));
                    }
                    if let Some(&(source, mask)) = vertex_outputs.get(&binding.semantic) {
                        if binding.mask & !mask != 0 {
                            return Err(ShaderError::link(
                                "pixel declaration mask exceeds the vertex output mask",
                            ));
                        }
                        if source_register
                            .replace(source)
                            .is_some_and(|previous| source != previous)
                        {
                            return Err(ShaderError::link(
                                "pixel and vertex registers have incompatible semantic packing",
                            ));
                        }
                    }
                    let item = interface.varying_source(
                        binding.semantic,
                        vertex,
                        declaration,
                        &vertex_outputs,
                    )?;
                    for (lane, output) in value.iter_mut().enumerate() {
                        if binding.mask & (1 << lane) != 0 {
                            *output = item;
                        }
                    }
                }
                let location = interface.varyings.len() as u32;
                interface.varyings.push(Varying { value, centroid });
                interface
                    .pixel_inputs
                    .insert(register, Input::Varying(location));
            }
        } else {
            let value = interface.varying_source(DIFFUSE, vertex, declaration, &vertex_outputs)?;
            interface.varyings.push(Varying {
                value: [value; 4],
                centroid: false,
            });
            for (slot, stage) in stages
                .iter()
                .enumerate()
                .take_while(|(_, s)| s.color_op > 1)
            {
                if stage.texture.is_none() {
                    continue;
                }
                let semantic = Semantic::new(
                    SemanticUsage::TexCoord,
                    if vertex.is_some() {
                        stage.coord
                    } else {
                        slot as u8
                    },
                );
                let uv = if points == Some(true) {
                    VaryingValue::PointUv
                } else if vertex.is_some() && !vertex_outputs.contains_key(&semantic) {
                    VaryingValue::Default
                } else {
                    interface.varying_source(semantic, vertex, declaration, &vertex_outputs)?
                };
                interface.uvs[slot] = Some(interface.varyings.len());
                interface.varyings.push(Varying {
                    value: [uv; 4],
                    centroid: false,
                });
            }
        }
        if pixel.is_none() {
            let semantic = Semantic::new(SemanticUsage::Color, 1);
            if interface.normal.is_some()
                || vertex_outputs.contains_key(&semantic)
                || vertex.is_none() && find_element(declaration, semantic).is_some()
            {
                let value =
                    interface.varying_source(semantic, vertex, declaration, &vertex_outputs)?;
                interface.fixed_specular = Some(interface.varyings.len());
                interface.varyings.push(Varying {
                    value: [value; 4],
                    centroid: false,
                });
            }
        }
        if vertex.is_some() {
            let fog = Semantic::new(SemanticUsage::Fog, 0);
            if let Some((register, mask)) = vertex_outputs.get(&fog) {
                let component = ["x", "y", "z", "w"][mask.trailing_zeros() as usize];
                interface.fog_source = Some(format!("{}.{}", name(*register), component));
            }
        } else if interface.position_transformed {
            let specular = Semantic::new(SemanticUsage::Color, 1);
            if let Some(element) = find_element(declaration, specular) {
                let location = interface.attribute(element);
                interface.fog_source = Some(format!("attribute{location}.w"));
            }
        }
        Ok(interface)
    }

    fn attribute(&mut self, element: &VertexElement) -> u32 {
        if let Some(attribute) = self.attributes.iter().find(|attribute| {
            attribute.stream == element.stream
                && attribute.offset == element.offset
                && attribute.format == element.format
        }) {
            return attribute.location;
        }
        let location = self.attributes.len() as u32;
        self.attributes.push(Attribute {
            location,
            stream: element.stream,
            offset: element.offset,
            format: element.format,
        });
        location
    }

    fn varying_source(
        &mut self,
        semantic: Semantic,
        vertex: Option<&Shader>,
        declaration: &VertexDeclaration,
        outputs: &BTreeMap<Semantic, (Register, u8)>,
    ) -> Result<VaryingValue, ShaderError> {
        if self.points == Some(true) && semantic.usage == SemanticUsage::TexCoord {
            return Ok(VaryingValue::PointUv);
        }
        if vertex.is_some() {
            return outputs
                .get(&semantic)
                .copied()
                .map(|(register, _)| VaryingValue::Register(register))
                .or_else(|| (semantic == DIFFUSE).then_some(VaryingValue::White))
                .ok_or_else(|| {
                    ShaderError::link("pixel input has no matching vertex output semantic")
                });
        }
        if semantic.usage == SemanticUsage::TexCoord && semantic.index < 8 {
            let slot = semantic.index as usize;
            let rule = self.stage_rules[slot];
            let source = Semantic::new(SemanticUsage::TexCoord, rule.coord);
            let elem = find_element(declaration, source);
            let attribute = elem.map_or(VaryingValue::Default, |e| {
                VaryingValue::Attribute(self.attribute(e))
            });
            if self.position_transformed {
                return Ok(attribute);
            }
            let components = elem.map_or(0, |e| e.format.components());
            self.coords[slot] = Some(FixedTexcoord {
                source: attribute,
                components,
                generation: rule.generation,
                count: (rule.transform & 7) as u8,
            });
            return Ok(VaryingValue::FixedTexcoord(semantic.index));
        }
        if self.normal.is_some() {
            if semantic == DIFFUSE {
                return Ok(VaryingValue::LitDiffuse);
            }
            if semantic == Semantic::new(SemanticUsage::Color, 1) {
                return Ok(VaryingValue::LitSpecular);
            }
        }
        if let Some(element) = find_element(declaration, semantic) {
            return Ok(VaryingValue::Attribute(self.attribute(element)));
        }
        Ok(if semantic == DIFFUSE {
            VaryingValue::White
        } else {
            VaryingValue::Default
        })
    }

    fn emit_declarations(&self, wgsl: &mut String) {
        if !self.attributes.is_empty() {
            wgsl.push_str("struct D3dVertexInput {\n");
            for attr in &self.attributes {
                writeln!(
                    wgsl,
                    "    @location({}) a{}: {},",
                    attr.location,
                    attr.location,
                    attribute_type(attr.format)
                )
                .unwrap();
            }
            wgsl.push_str("}\n");
        }
        wgsl.push_str("struct D3dVaryings {\n    @builtin(position) position: vec4f,\n");
        if self.clip {
            writeln!(
                wgsl,
                "    @location({}) @interpolate(perspective, sample) clip_vertex: vec4f,",
                self.varyings.len() + usize::from(self.supports_fog)
            )
            .unwrap();
        }
        if self.supports_fog {
            writeln!(
                wgsl,
                "    @location({}) @interpolate(linear) fog: f32,",
                self.varyings.len()
            )
            .unwrap();
        }
        for (index, varying) in self.varyings.iter().enumerate() {
            let interpolation = if varying.centroid {
                " @interpolate(perspective, centroid)"
            } else {
                ""
            };
            writeln!(
                wgsl,
                "    @location({index}){interpolation} varying{index}: vec4f,"
            )
            .unwrap();
        }
        wgsl.push_str("}\n");
    }

    fn emit_texture_coordinates(&self, wgsl: &mut String) {
        if self.coords.iter().flatten().any(|s| s.generation != 0) {
            wgsl.push_str(
                "    let camera_position = lighting.view * lighting.world * native_position;\n",
            );
        }
        if self
            .coords
            .iter()
            .flatten()
            .any(|s| matches!(s.generation, 1 | 3 | 4))
        {
            let normal = self
                .normal
                .map_or_else(|| "vec3f(0)".into(), |n| format!("attribute{n}.xyz"));
            writeln!(wgsl,"    let normal_eye=lighting.normal_view * lighting.normal_world * {normal};\n    let camera_normal=select(normal_eye,unit(normal_eye),lighting.flags.w!=0u);").unwrap();
        }
        if self
            .coords
            .iter()
            .flatten()
            .any(|s| matches!(s.generation, 3 | 4))
        {
            wgsl.push_str("    let eye_direction=select(vec3f(0,0,-1),unit(camera_position.xyz),lighting.flags.z!=0u);\n    let reflection=reflect(eye_direction,camera_normal);\n");
        }
        for (slot, coord) in self.coords.iter().enumerate() {
            let Some(c) = coord else {
                continue;
            };
            let attribute = varying_value(c.source);
            let raw = match c.generation {
                1 => "vec4f(camera_normal,1)".into(),
                2 => "vec4f(camera_position.xyz,1)".into(),
                3 => "vec4f(reflection,1)".into(),
                4 => "vec4f(reflection.xy / max(2.0*length(reflection + vec3f(0,0,1)),1e-30) + vec2f(0.5),0,1)".into(),
                _ if c.count != 0 => match c.components {
                    0 => "vec4f(0)".into(),
                    1 => format!("vec4f(({attribute}).x,1,0,0)"),
                    2 => format!("vec4f(({attribute}).xy,1,0)"),
                    3 => format!("vec4f(({attribute}).xyz,1)"),
                    _ => attribute,
                },
                _ => attribute,
            };
            let start = 16 + 4 * slot;
            let value = if c.count == 0 {
                raw
            } else {
                format!(
                    "mat4x4f(vertex_constants.f[{start}],vertex_constants.f[{}],vertex_constants.f[{}],vertex_constants.f[{}]) * {raw}",
                    start + 1,
                    start + 2,
                    start + 3
                )
            };
            let padded = match c.count {
                1 => format!("vec4f(({value}).x,0,0,1)"),
                2 => format!("vec4f(({value}).xy,0,1)"),
                3 => format!("vec4f(({value}).xyz,1)"),
                _ => value,
            };
            writeln!(wgsl, "    let texcoord{slot}={padded};").unwrap();
        }
    }

    fn emit_vertex(
        &self,
        wgsl: &mut String,
        shader: Option<&Shader>,
        registers: &BTreeSet<Register>,
    ) {
        if let Some(shader) = shader {
            emit_constants(wgsl, shader);
        }
        let input = if self.attributes.is_empty() {
            ""
        } else {
            "input: D3dVertexInput"
        };
        let vertex_index = match (self.points.is_some(), input.is_empty()) {
            (true, true) => "@builtin(vertex_index) point_vertex: u32",
            (true, false) => ", @builtin(vertex_index) point_vertex: u32",
            _ => "",
        };
        writeln!(
            wgsl,
            "@vertex fn translated_vs({input}{vertex_index}) -> D3dVaryings {{"
        )
        .unwrap();
        for attr in &self.attributes {
            let field = format!("input.a{}", attr.location);
            let expression = attribute_value(attr.format, &field);
            writeln!(wgsl, "    let attribute{} = {expression};", attr.location).unwrap();
        }
        if let Some(shader) = shader {
            emit_registers(wgsl, shader, registers, &self.vertex_inputs);
            emit_body(wgsl, shader);
        }
        wgsl.push_str("    let draw_viewport = draw_parameters.viewport;\n");
        let value = varying_value(self.position);
        writeln!(wgsl, "    let native_position = {value};").unwrap();
        if let Some(normal) = self.normal {
            let [diffuse, specular] = self.colors;
            let mask = u32::from(diffuse.is_some()) | (u32::from(specular.is_some()) << 1);
            let diffuse = diffuse.map_or_else(|| "vec4f(1)".into(), |i| format!("attribute{i}"));
            let specular = specular.map_or_else(|| "vec4f(0)".into(), |i| format!("attribute{i}"));
            writeln!(wgsl,"    let lit = light_vertex(native_position, attribute{normal}.xyz, {diffuse}, {specular}, {mask}u);").unwrap();
        }
        self.emit_texture_coordinates(wgsl);
        if self.position_transformed {
            wgsl.push_str(
                "    let clip_w = 1.0 / native_position.w;\n\
                 \x20   let viewport_xy = (native_position.xy - draw_viewport.zw) / draw_viewport.xy;\n\
                 \x20   let clip_position = vec4f(vec2f(2.0, -2.0) * viewport_xy * clip_w + vec2f(-clip_w, clip_w), native_position.z * clip_w, clip_w);\n",
            );
        } else if shader.is_none() {
            wgsl.push_str("    let clip_position = fixed_transform * native_position;\n");
        } else {
            wgsl.push_str("    let clip_position = native_position;\n");
        }
        if let Some(source) = &self.fog_source {
            writeln!(wgsl, "    let fog_value = clamp({source}, 0.0, 1.0);").unwrap();
        } else if shader.is_none() && !self.position_transformed {
            wgsl.push_str("    var fog_value = 1.0;\n    if (apply_fog && draw_parameters.fog_modes.x == 0u && draw_parameters.fog_modes.y != 0u) {\n        let eye = (draw_parameters.world_view * native_position).xyz;\n        fog_value = fog_factor(draw_parameters.fog_modes.y, select(abs(eye.z), length(eye),draw_parameters.fog_modes.z != 0u));\n    }\n");
        } else {
            wgsl.push_str("    let fog_value = 1.0;\n");
        }
        if self.points.is_some() {
            let size = self.point_size.map_or_else(
                || "draw_parameters.point_size.x".into(),
                |source| format!("({}).x", varying_value(source)),
            );
            writeln!(wgsl, "    var point_extent = {size};").unwrap();
            if !self.position_transformed && shader.is_none() {
                wgsl.push_str("    if (draw_parameters.point_size.w != 0.0) { let distance = length((draw_parameters.world_view * native_position).xyz); point_extent *= draw_viewport.y * inverseSqrt(dot(draw_parameters.point_scale.xyz, vec3f(1.0, distance, distance*distance))); }\n");
            }
            wgsl.push_str("    point_extent = min(max(point_extent, draw_parameters.point_size.y), draw_parameters.point_size.z);\n    let corners = array<vec2f,6>(vec2f(0,0),vec2f(0,1),vec2f(1,0),vec2f(1,0),vec2f(0,1),vec2f(1,1));\n    let point_uv = vec4f(corners[point_vertex],0,1);\n    let point_offset = (point_uv.xy * 2.0 - 1.0) * vec2f(1,-1) * point_extent;\n");
        }
        let offset = if self.points.is_some() {
            "(vec2f(1.0, -1.0) + point_offset)"
        } else {
            "vec2f(1.0, -1.0)"
        };
        write!(wgsl,
            "    let corrected_position = vec4f(clip_position.xy + {offset} * clip_position.w / draw_viewport.xy, clip_position.zw);\n\
             \x20   return D3dVaryings(corrected_position",
        ).unwrap();
        if self.clip {
            wgsl.push_str(", native_position");
        }
        if self.supports_fog {
            wgsl.push_str(", fog_value");
        }
        for varying in &self.varyings {
            if varying.value.iter().all(|&item| item == varying.value[0]) {
                write!(wgsl, ", {}", varying_value(varying.value[0])).unwrap();
            } else {
                let components = varying.value.map(varying_value);
                write!(
                    wgsl,
                    ", vec4f(({}).x, ({}).y, ({}).z, ({}).w)",
                    components[0], components[1], components[2], components[3]
                )
                .unwrap();
            }
        }
        wgsl.push_str(");\n}\n");
    }

    fn emit_pixel(
        &self,
        wgsl: &mut String,
        shader: Option<&Shader>,
        registers: &BTreeSet<Register>,
        outputs: &Outputs,
        reads_face: bool,
        stages: &[CombinerStage; 8],
    ) {
        if let Some(shader) = shader {
            emit_constants(wgsl, shader);
        }
        let face = if reads_face { ", front_face: bool" } else { "" };
        writeln!(
            wgsl,
            "fn d3d_pixel(input: D3dVaryings{face}) -> D3dPixelOutput {{"
        )
        .unwrap();
        if let Some(shader) = shader {
            emit_registers(wgsl, shader, registers, &self.pixel_inputs);
            emit_body(wgsl, shader);
        } else if stages[0].color_op > 1 {
            super::combiner::emit(stages, &self.uvs, self.fixed_specular, wgsl);
        }
        if self.clip {
            wgsl.push_str("    for (var plane = 0u; plane < 6u; plane++) { if (dot(input.clip_vertex, draw_parameters.clip_planes[plane]) < 0.0) { discard; } }\n");
        }
        wgsl.push_str("    var output = D3dPixelOutput(");
        for slot in 0..outputs.colors {
            if slot != 0 {
                wgsl.push_str(", ");
            }
            if outputs.color_mask & (1 << slot) == 0 {
                wgsl.push_str("vec4f()");
            } else if let Some(shader) = shader {
                if shader.major() == 1 {
                    wgsl.push_str("r0");
                } else {
                    write!(wgsl, "color{slot}").unwrap();
                }
            } else if stages[0].color_op > 1 {
                wgsl.push_str("current");
            } else {
                wgsl.push_str("input.varying0");
            }
        }
        if outputs.depth {
            if outputs.colors != 0 {
                wgsl.push_str(", ");
            }
            wgsl.push_str(if shader.is_some_and(|shader| shader.major() == 1) {
                "clamp(legacy_depth, 0.0, 1.0)"
            } else {
                "clamp(depth0.x, 0.0, 1.0)"
            });
        }
        wgsl.push_str(");\n");
        if let Some(location) = self.fixed_specular
            && outputs.color_mask & 1 != 0
        {
            writeln!(wgsl, "    if (add_specular) {{ output.color0 = vec4f(output.color0.rgb + input.varying{location}.rgb, output.color0.a); }}").unwrap();
        }
        if outputs.color_mask & 1 != 0 {
            wgsl.push_str("    if (alpha_comparison != 8u) {\n        let alpha = u32(round(clamp(output.color0.a, 0.0, 1.0) * 255.0));\n        let reference = draw_parameters.alpha.x;\n        let relation = select(select(4u, 1u, alpha < reference), 2u, alpha == reference);\n        if (((alpha_comparison - 1u) & relation) == 0u) { discard; }\n    }\n");
        }
        if outputs.colors != 0 && shader.is_none_or(|s| s.major() < 3) {
            wgsl.push_str("    if (apply_fog) {\n        var factor = input.fog;\n        if (draw_parameters.fog_modes.x != 0u) { factor = fog_factor(draw_parameters.fog_modes.x, select(input.position.z, 1.0/input.position.w, draw_parameters.fog_modes.w != 0u)); }\n        let color = unpack4x8unorm(draw_parameters.alpha.y).bgr;\n        output.color0 = vec4f(mix(color, output.color0.rgb, factor),output.color0.a);\n    }\n");
        }
        wgsl.push_str("    return output;\n}\n");
        let (face, argument) = fragment_face(reads_face);
        writeln!(wgsl,
            "@fragment fn translated_ps(input: D3dVaryings{face}) -> D3dPixelOutput {{\n    return d3d_pixel(input{argument});\n}}"
        ).unwrap();
    }
}

fn emit_without_depth(wgsl: &mut String, outputs: &Outputs, counted: bool, reads_face: bool) {
    let (face, argument) = fragment_face(reads_face);
    let (entry, structure) = if counted {
        ("translated_ps_counted_no_depth", "CountedColorOnly")
    } else {
        ("translated_ps_no_depth", "ColorOnly")
    };
    if outputs.colors == 0 && !counted {
        writeln!(
            wgsl,
            "@fragment fn {entry}(input: D3dVaryings{face}) {{ _ = d3d_pixel(input{argument}); }}"
        )
        .unwrap();
        return;
    }
    writeln!(wgsl, "struct {structure} {{").unwrap();
    for i in 0..outputs.colors {
        writeln!(wgsl, "    @location({i}) color{i}: vec4f,").unwrap();
    }
    if counted {
        writeln!(wgsl, "    @location({OCCLUSION_TARGET}) count: f32,").unwrap();
    }
    writeln!(wgsl,"}}\n@fragment fn {entry}(input: D3dVaryings{face}) -> {structure} {{\n    let pixel = d3d_pixel(input{argument});").unwrap();
    let mut fields = (0..outputs.colors)
        .map(|i| format!("pixel.color{i}"))
        .collect::<Vec<_>>();
    if counted {
        fields.push("1.0".into());
    }
    writeln!(wgsl, "    return {structure}({});\n}}", fields.join(", ")).unwrap();
}

fn fragment_face(reads_face: bool) -> (&'static str, &'static str) {
    if reads_face {
        (", @builtin(front_facing) front_face: bool", ", front_face")
    } else {
        ("", "")
    }
}

struct Outputs {
    colors: u32,
    color_mask: u32,
    depth: bool,
}

impl Outputs {
    fn new(pixel: Option<&Shader>) -> Result<Self, ShaderError> {
        let Some(pixel) = pixel else {
            return Ok(Self {
                colors: 1,
                color_mask: 1,
                depth: false,
            });
        };
        let mut color_mask = if pixel.major() == 1 { 1u32 } else { 0 };
        let mut depth = false;
        for instruction in &pixel.instructions {
            if matches!(instruction.opcode, op::TEXDEPTH | op::TEXM3X2DEPTH) {
                depth = true;
            }
            if let Some(dest) = instruction.destination {
                match dest.register.file {
                    File::Color => color_mask |= 1u32 << dest.register.index,
                    File::Depth => depth = true,
                    _ => {}
                }
            }
        }
        let colors = u32::BITS - color_mask.leading_zeros();
        if pixel.major() == 2 && color_mask != (1 << colors) - 1 {
            return Err(ShaderError::link("sparse render target writes"));
        }
        Ok(Self {
            colors,
            color_mask,
            depth,
        })
    }

    fn emit_declaration(&self, wgsl: &mut String) {
        wgsl.push_str("struct D3dPixelOutput {\n");
        self.emit_fields(wgsl);
        wgsl.push_str("}\n");
    }

    fn emit_fields(&self, wgsl: &mut String) {
        for index in 0..self.colors {
            writeln!(wgsl, "    @location({index}) color{index}: vec4f,").unwrap();
        }
        if self.depth {
            wgsl.push_str("    @builtin(frag_depth) depth: f32,\n");
        }
    }
}

fn find_element(declaration: &VertexDeclaration, semantic: Semantic) -> Option<&VertexElement> {
    declaration
        .elements()
        .iter()
        .find(|element| element.semantic == semantic)
}

impl Shader {
    pub(crate) fn vertex_input<'a>(
        &self,
        layout: &'a VertexDeclaration,
        index: u32,
    ) -> Option<&'a VertexElement> {
        vertex_element(self, layout, Register::new(File::Input, index))
    }
}

fn vertex_element<'a>(
    shader: &Shader,
    declaration: &'a VertexDeclaration,
    register: Register,
) -> Option<&'a VertexElement> {
    if let Some(binding) = shader.declarations(register).first() {
        return find_element(declaration, binding.semantic);
    }
    if declaration
        .elements()
        .iter()
        .any(|element| element.register.is_some())
    {
        return declaration
            .elements()
            .iter()
            .find(|element| element.register == Some(register.index));
    }
    declaration.elements().get(register.index as usize)
}

fn vertex_output_semantic(register: Register) -> Option<Semantic> {
    use SemanticUsage::*;
    let index = register.index as u8;
    match register.file {
        File::Raster if index == 0 => Some(POSITION),
        File::Raster if index == 1 => Some(Semantic::new(Fog, 0)),
        File::Raster if index == 2 => Some(Semantic::new(PointSize, 0)),
        File::Attr => Some(Semantic::new(Color, index)),
        File::Varying => Some(Semantic::new(TexCoord, index)),
        _ => None,
    }
}

fn legacy_pixel_input_semantic(register: Register) -> Option<Semantic> {
    use SemanticUsage::*;
    let index = register.index as u8;
    match register.file {
        File::Input => Some(Semantic::new(Color, index)),
        File::Texture => Some(Semantic::new(TexCoord, index)),
        _ => None,
    }
}

fn attribute_type(format: VertexFormat) -> &'static str {
    use VertexFormat::*;
    match format {
        Float1 => "f32",
        Float2 | Short2N | UShort2N | Float16x2 => "vec2f",
        Float3 => "vec3f",
        UByte4 => "vec4u",
        Short2 => "vec2i",
        Short4 => "vec4i",
        UDec3 | Dec3N => "u32",
        _ => "vec4f",
    }
}

fn attribute_value(format: VertexFormat, source: &str) -> String {
    use VertexFormat::*;
    match format {
        Float1 => format!("vec4f({source}, 0.0, 0.0, 1.0)"),
        Float2 | Short2N | UShort2N | Float16x2 => format!("vec4f({source}, 0.0, 1.0)"),
        Float3 => format!("vec4f({source}, 1.0)"),
        Color => format!("{source}.zyxw"),
        UByte4 | Short4 => format!("vec4f({source})"),
        Short2 => format!("vec4f(vec2f({source}), 0.0, 1.0)"),
        UDec3 => format!(
            "vec4f(f32({source} & 1023u), f32(({source} >> 10u) & 1023u), f32(({source} >> 20u) & 1023u), 1.0)"
        ),
        Dec3N => {
            let lanes = [22, 12, 2]
                .map(|left| {
                    format!("max(-1.0, f32(bitcast<i32>({source} << {left}u) >> 22u) / 511.0)")
                })
                .join(", ");
            format!("vec4f({lanes}, 1.0)")
        }
        _ => source.to_string(),
    }
}

fn varying_value(value: VaryingValue) -> String {
    match value {
        VaryingValue::Register(register) if register.file == File::Attr => {
            format!("clamp({}, vec4f(0.0), vec4f(1.0))", name(register))
        }
        VaryingValue::Register(register) => name(register),
        VaryingValue::Attribute(location) => format!("attribute{location}"),
        VaryingValue::LitDiffuse => "lit.diffuse".into(),
        VaryingValue::LitSpecular => "lit.specular".into(),
        VaryingValue::White => "vec4f(1.0)".into(),
        VaryingValue::FixedTexcoord(slot) => format!("texcoord{slot}"),
        VaryingValue::PointUv => "point_uv".into(),
        VaryingValue::Default => "vec4f(0.0, 0.0, 0.0, 1.0)".into(),
    }
}

fn registers(shader: &Shader) -> BTreeSet<Register> {
    use op::*;
    let mut used = BTreeSet::new();
    for instruction in &shader.instructions {
        if let Some(dest) = instruction.destination {
            used.insert(dest.register);
            if let Some(address) = dest.relative {
                used.insert(address.register);
                used.extend(
                    shader
                        .declarations
                        .keys()
                        .filter(|r| r.file == File::Varying)
                        .copied(),
                );
            }
        }
        for source in instruction
            .sources
            .iter()
            .chain(instruction.predicate.iter())
        {
            used.insert(source.register);
            if let Some(relative) = source.relative {
                used.insert(relative.register);
                if source.register.file == File::Input {
                    used.extend(
                        shader
                            .declarations
                            .keys()
                            .filter(|r| r.file == File::Input)
                            .copied(),
                    );
                }
            }
        }
        if matches!(instruction.opcode, M4X4..=M3X2) {
            let start = instruction.sources[1].register;
            let rows = matrix_dimensions(instruction.opcode).1;
            for row in 1..u32::from(rows) {
                used.insert(Register::new(start.file, start.index + row));
            }
        }
    }
    if shader.major() == 1 && shader.stage() == Stage::Pixel {
        used.insert(Register::new(File::Temp, 0));
    }
    used
}

impl Shader {
    pub(crate) fn validate_d3d8_inputs(
        &self,
        declaration: &VertexDeclaration,
    ) -> Result<(), ShaderError> {
        if registers(self).iter().any(|&register| {
            register.file == File::Input && vertex_element(self, declaration, register).is_none()
        }) {
            return Err(ShaderError::link(
                "vertex input is absent from the declaration",
            ));
        }
        Ok(())
    }
}

fn name(register: Register) -> String {
    let prefix = match register.file {
        File::Temp => "r",
        File::Input => "v",
        File::Address => "a",
        File::Texture => "t",
        File::Raster => "raster",
        File::Attr => "color_varying",
        File::Varying => "vary",
        File::Color => "color",
        File::Depth => "depth",
        File::Loop => "loop_address",
        File::HalfTemp => "half_r",
        File::Misc => "misc",
        File::Predicate => "p",
        File::Float | File::Integer | File::Sampler | File::Bool | File::Label => unreachable!(),
    };
    format!("{prefix}{}", register.index)
}

fn stage_prefix(stage: Stage) -> &'static str {
    match stage {
        Stage::Vertex => "vs",
        Stage::Pixel => "ps",
    }
}

fn constants_name(stage: Stage) -> &'static str {
    match stage {
        Stage::Vertex => "vertex_constants",
        Stage::Pixel => "pixel_constants",
    }
}

fn emit_constants(wgsl: &mut String, shader: &Shader) {
    let prefix = stage_prefix(shader.stage());
    let constants = constants_name(shader.stage());
    let registers = registers(shader);
    for (file, letter, ty, limit) in [
        (File::Float, "f", "vec4f", shader.profile.float_limit()),
        (File::Integer, "i", "vec4i", 16),
        (File::Bool, "b", "vec4u", 16),
    ] {
        if !registers.iter().any(|register| register.file == file) {
            continue;
        }
        writeln!(wgsl, "fn {prefix}_const_{letter}(index: i32) -> {ty} {{").unwrap();
        if shader
            .definitions
            .keys()
            .any(|register| register.file == file)
        {
            wgsl.push_str("    switch index {\n");
            for (register, bits) in shader
                .definitions
                .iter()
                .filter(|(reg, _)| reg.file == file)
            {
                let raw = bits.map(|channel| format!("{channel:#010x}u")).join(", ");
                let value = if file == File::Bool {
                    format!("vec4u({raw})")
                } else {
                    format!("bitcast<{ty}>(vec4u({raw}))")
                };
                writeln!(
                    wgsl,
                    "        case {}: {{ return {value}; }}",
                    register.index
                )
                .unwrap();
            }
            wgsl.push_str("        default: {}\n    }\n");
        }
        writeln!(wgsl,
            "    if (index < 0 || index >= {limit}) {{ return {ty}(); }}\n    return {constants}.{letter}[u32(index)];\n}}"
        ).unwrap();
    }
}

fn emit_registers(
    wgsl: &mut String,
    shader: &Shader,
    registers: &BTreeSet<Register>,
    inputs: &BTreeMap<Register, Input>,
) {
    for &register in registers {
        if matches!(
            register.file,
            File::Float | File::Integer | File::Bool | File::Sampler
        ) {
            continue;
        }
        let input = inputs.get(&register);
        let value = match input {
            Some(Input::Attribute(location)) => format!("attribute{location}"),
            Some(Input::Varying(location)) => format!("input.varying{location}"),
            Some(Input::Position) => {
                "vec4f(input.position.xy - vec2f(0.5), input.position.zw)".into()
            }
            Some(Input::Face) => "vec4f(select(-1.0, 1.0, front_face))".into(),
            None => match register.file {
                File::Address | File::Loop => "vec4i()".into(),
                File::Predicate => "vec4<bool>()".into(),
                _ => "vec4f()".into(),
            },
        };
        let mask = shader.declaration_mask(register);
        let value = if input.is_some() && mask != 0 && mask != 15 {
            let enabled = [1, 2, 4, 8].map(|lane| (mask & lane != 0).to_string());
            format!(
                "select(vec4f(0.0), {value}, vec4<bool>({}))",
                enabled.join(", ")
            )
        } else {
            value
        };
        let register_name = name(register);
        writeln!(wgsl, "    var {register_name} = {value};").unwrap();
        if shader.major() == 1 && register.file == File::Texture {
            writeln!(wgsl, "    let original_{register_name} = {register_name};").unwrap();
        }
    }
    if shader
        .instructions
        .iter()
        .flat_map(|ins| &ins.sources)
        .any(|s| s.relative.is_some() && s.register.file == File::Input)
    {
        // The extra zero-initialized entry handles out-of-range signed indices.
        wgsl.push_str("    var relative_inputs: array<vec4f, 17>;\n");
        for register in registers.iter().filter(|r| r.file == File::Input) {
            writeln!(
                wgsl,
                "    relative_inputs[{}] = {};",
                register.index,
                name(*register)
            )
            .unwrap();
        }
    }
    if shader
        .instructions
        .iter()
        .any(|instruction| matches!(instruction.opcode, op::TEXDEPTH | op::TEXM3X2DEPTH))
    {
        wgsl.push_str("    var legacy_depth = 1.0;\n");
    }
}

fn emit_body(wgsl: &mut String, shader: &Shader) {
    if !shader.loop_costs.is_empty() {
        writeln!(
            wgsl,
            "    var loop_budget = {};",
            super::decode::MAX_EXECUTION_COST
        )
        .unwrap();
    }
    let mut index = 0;
    let mut loops = Vec::new();
    while let Some(instruction) = shader.instructions.get(index) {
        if let Some(next) = shader.instructions.get(index + 1).filter(|ins| ins.coissue) {
            emit_calculation(wgsl, shader, instruction, index);
            emit_calculation(wgsl, shader, next, index + 1);
            emit_write(wgsl, shader, instruction, index);
            emit_write(wgsl, shader, next, index + 1);
            index += 2;
        } else {
            let profile = shader.profile;
            if !emit_control(wgsl, shader, instruction, index, &mut loops)
                && instruction.destination.is_some()
            {
                emit_calculation(wgsl, shader, instruction, index);
                emit_write(wgsl, shader, instruction, index);
            } else if instruction.opcode == op::PHASE && profile.major == 1 {
                for register in registers(shader)
                    .into_iter()
                    .filter(|register| register.file == File::Temp)
                {
                    writeln!(wgsl, "    {}.w = 0.0;", name(register)).unwrap();
                }
            }
            index += 1;
        }
    }
}

fn emit_control(
    wgsl: &mut String,
    shader: &Shader,
    instruction: &Instruction,
    index: usize,
    loops: &mut Vec<usize>,
) -> bool {
    use op::*;
    let stage = shader.stage();
    let source = |index| source_expr(stage, &instruction.sources[index]);
    let condition = || {
        format!(
            "({}).x {} ({}).x",
            source(0),
            compare(instruction.flags),
            source(1)
        )
    };
    match instruction.opcode {
        NOP | PHASE => {}
        IF => writeln!(wgsl, "    if (({}).x != 0.0) {{", source(0)).unwrap(),
        IFC => writeln!(wgsl, "    if ({}) {{", condition()).unwrap(),
        ELSE => wgsl.push_str("    } else {\n"),
        ENDIF | ENDREP => wgsl.push_str("    }\n"),
        BREAK => wgsl.push_str("    break;\n"),
        BREAKC => writeln!(wgsl, "    if ({}) {{ break; }}", condition()).unwrap(),
        BREAKP => writeln!(wgsl, "    if (({}).x != 0.0) {{ break; }}", source(0)).unwrap(),
        REP | LOOP => {
            let source = instruction.sources.last().unwrap();
            let integers = integer_source(stage, source);
            writeln!(wgsl, "    let loop_args{index} = {integers};").unwrap();
            if instruction.opcode == LOOP {
                loops.push(index);
                writeln!(wgsl, "    let old_loop_address{index} = loop_address0;").unwrap();
            }
            writeln!(wgsl, "    for (var iter{index} = 0; iter{index} < clamp(loop_args{index}.x, 0, 255); iter{index} += 1) {{").unwrap();
            if let Some(cost) = shader.loop_costs.get(&index) {
                writeln!(
                    wgsl,
                    "        if (loop_budget < {cost}) {{ break; }}
        loop_budget -= {cost};"
                )
                .unwrap();
            }
            if instruction.opcode == LOOP {
                writeln!(wgsl,
                    "        loop_address0 = vec4i(clamp(loop_args{index}.y, -16384, 16384) + iter{index} * clamp(loop_args{index}.z, -16384, 16384));"
                ).unwrap();
            }
        }
        ENDLOOP => {
            let start = loops.pop().unwrap();
            writeln!(wgsl, "    }}\n    loop_address0 = old_loop_address{start};").unwrap();
        }
        TEXKILL => {
            let register = name(instruction.destination.unwrap().register);
            if shader.major() == 1 {
                let coordinates = if shader.minor() < 4 {
                    format!("original_{register}")
                } else {
                    register
                };
                writeln!(
                    wgsl,
                    "    if (any({coordinates}.xyz < vec3f(0.0))) {{ discard; }}"
                )
                .unwrap();
            } else {
                writeln!(wgsl, "    if (any({register} < vec4f(0.0))) {{ discard; }}").unwrap();
            }
        }
        TEXM3X2DEPTH => {
            let stage = instruction.destination.unwrap().register.index;
            let denominator = texture_dot(shader, instruction);
            writeln!(wgsl, "    let denominator{index} = {denominator};").unwrap();
            writeln!(wgsl, "    legacy_depth = select(1.0, t{}.x / denominator{index}, denominator{index} != 0.0);", stage - 1).unwrap();
        }
        TEXDEPTH => wgsl.push_str("    legacy_depth = select(1.0, r5.x / r5.y, r5.y != 0.0);\n"),
        _ => return false,
    }
    true
}

fn emit_calculation(wgsl: &mut String, shader: &Shader, instruction: &Instruction, index: usize) {
    let destination = instruction.destination.unwrap();
    if let Some(predicate) = &instruction.predicate {
        let predicate = source_expr(shader.stage(), predicate);
        writeln!(wgsl, "    let predicate{index} = {predicate};").unwrap();
    }
    let expression = calculate(shader, instruction);
    let expression = if destination.shift == 0 {
        expression
    } else {
        let factor = 2f32.powi(i32::from(destination.shift));
        format!("({expression}) * {factor:.3}")
    };
    let expression = if destination.saturate {
        format!("clamp({expression}, vec4f(0.0), vec4f(1.0))")
    } else {
        expression
    };
    writeln!(wgsl, "    let value{index} = {expression};").unwrap();
}

fn emit_write(wgsl: &mut String, shader: &Shader, instruction: &Instruction, index: usize) {
    let destination = instruction.destination.unwrap();
    if let Some(address) = destination.relative {
        writeln!(
            wgsl,
            "    switch ({} + {}.x) {{",
            destination.register.index,
            name(address.register)
        )
        .unwrap();
        for &target in shader
            .declarations
            .keys()
            .filter(|r| r.file == File::Varying)
        {
            writeln!(wgsl, "        case {}: {{", target.index).unwrap();
            emit_write_lanes(wgsl, shader, instruction, index, target);
            wgsl.push_str("        }\n");
        }
        wgsl.push_str("        default: {}\n    }\n");
    } else {
        emit_write_lanes(wgsl, shader, instruction, index, destination.register);
    }
}

fn emit_write_lanes(
    wgsl: &mut String,
    shader: &Shader,
    instruction: &Instruction,
    index: usize,
    target: Register,
) {
    let destination = instruction.destination.unwrap();
    let register = name(target);
    for (lane, swizzle) in ['x', 'y', 'z', 'w'].into_iter().enumerate() {
        if destination.mask & (1 << lane) == 0 {
            continue;
        }
        let mut value = format!("value{index}.{swizzle}");
        match destination.register.file {
            File::Address => {
                let rounding = if shader.major() == 1 {
                    "floor"
                } else {
                    "round"
                };
                value = format!("i32({rounding}({value}))");
            }
            File::Predicate => value = format!("{value} != 0.0"),
            _ => {}
        }
        if instruction.predicate.is_some() {
            value =
                format!("select({register}.{swizzle}, {value}, predicate{index}.{swizzle} != 0.0)");
        }
        writeln!(wgsl, "    {register}.{swizzle} = {value};").unwrap();
    }
}

fn source_expr(stage: Stage, source: &Source) -> String {
    let register = source.register;
    let prefix = stage_prefix(stage);
    let mut value = match register.file {
        File::Float => {
            let index = if let Some(relative) = source.relative {
                let address = name(relative.register);
                let lane = channel(relative.lane);
                format!(
                    "{} + clamp({address}.{lane}, -1048576, 1048576)",
                    register.index
                )
            } else {
                register.index.to_string()
            };
            format!("{prefix}_const_f({index})")
        }
        File::Input if source.relative.is_some() => {
            let address = source.relative.unwrap();
            let index = format!(
                "({} + clamp({}.{}, -1048576, 1048576))",
                register.index,
                name(address.register),
                channel(address.lane)
            );
            format!("relative_inputs[select(16, {index}, {index} >= 0 && {index} < 16)]")
        }
        File::Integer => format!("vec4f({prefix}_const_i({}))", register.index),
        File::Bool => format!(
            "vec4f(select(0.0, 1.0, {prefix}_const_b({}).x != 0u))",
            register.index
        ),
        File::Predicate => format!("select(vec4f(0.0), vec4f(1.0), {})", name(register)),
        File::Address | File::Loop => format!("vec4f({})", name(register)),
        _ => name(register),
    };
    if source.swizzle != [0, 1, 2, 3] {
        let swizzle: String = source.swizzle.map(channel).into_iter().collect();
        value = format!("({value}).{swizzle}");
    }
    match source.modifier {
        0 => value,
        1 => format!("-({value})"),
        2 => format!("({value} - vec4f(0.5))"),
        3 => format!("(vec4f(0.5) - {value})"),
        4 => format!("({value} * 2.0 - vec4f(1.0))"),
        5 => format!("(vec4f(1.0) - {value} * 2.0)"),
        6 => format!("(vec4f(1.0) - {value})"),
        7 => format!("({value} * 2.0)"),
        8 => format!("-({value} * 2.0)"),
        9 => format!("({value} / ({value}).z)"),
        10 => format!("({value} / ({value}).w)"),
        11 => format!("abs({value})"),
        12 => format!("-abs({value})"),
        13 => format!("(vec4f(1.0) - {value})"),
        _ => unreachable!(),
    }
}

fn integer_source(stage: Stage, source: &Source) -> String {
    let prefix = stage_prefix(stage);
    let value = format!("{prefix}_const_i({})", source.register.index);
    let value = if source.swizzle == [0, 1, 2, 3] {
        value
    } else {
        let swizzle: String = source.swizzle.map(channel).into_iter().collect();
        format!("{value}.{swizzle}")
    };
    if source.modifier == 1 {
        format!("-({value})")
    } else {
        value
    }
}

fn channel(lane: u8) -> char {
    ['x', 'y', 'z', 'w'][lane as usize]
}

fn compare(flags: u8) -> &'static str {
    [">", "==", ">=", "<", "!=", "<="][usize::from(flags - 1)]
}

fn calculate(shader: &Shader, instruction: &Instruction) -> String {
    use op::*;
    let source = |index| source_expr(shader.stage(), &instruction.sources[index]);
    let a = || source(0);
    let b = || source(1);
    let c = || source(2);
    let op2 = |operator: &str| format!("({} {operator} {})", a(), b());
    let fun2 = |function: &str| format!("{function}({}, {})", a(), b());
    let unary = |function: &str| format!("{function}({})", a());
    let scalar = |function: &str| format!("vec4f({function}(({}).x))", a());
    match instruction.opcode {
        MOV | MOVA => a(),
        ADD => op2("+"),
        SUB => op2("-"),
        MUL => op2("*"),
        MAD => format!("({} * {} + {})", a(), b(), c()),
        RCP => format!("vec4f(1.0 / ({}).x)", a()),
        RSQ => format!("vec4f(inverseSqrt(abs(({}).x)))", a()),
        DP3 | DP4 => {
            let swizzle = if instruction.opcode == DP3 {
                "xyz"
            } else {
                "xyzw"
            };
            format!("vec4f(dot(({}).{swizzle}, ({}).{swizzle}))", a(), b())
        }
        MIN => fun2("min"),
        MAX => fun2("max"),
        SLT => format!("select(vec4f(0.0), vec4f(1.0), {})", op2("<")),
        SGE => format!("select(vec4f(0.0), vec4f(1.0), {})", op2(">=")),
        EXP => scalar("exp2"),
        LOG => format!("vec4f(log2(abs(({}).x)))", a()),
        EXPP if shader.stage() == Stage::Vertex && shader.major() == 1 => {
            let value = a();
            format!("vec4f(exp2(floor(({value}).x)), fract(({value}).x), exp2(({value}).x), 1.0)")
        }
        EXPP => scalar("exp2"),
        LOGP if shader.stage() == Stage::Vertex && shader.major() == 1 => {
            let value = format!("abs(({}).x)", a());
            let power = format!("floor(log2({value}))");
            format!("vec4f({power}, {value} / exp2({power}), log2({value}), 1.0)")
        }
        LOGP => format!("vec4f(log2(abs(({}).x)))", a()),
        LIT => {
            let value = a();
            format!(
                "vec4f(1.0, max(({value}).x, 0.0), select(0.0, pow(max(({value}).y, 0.0), clamp(({value}).w, -127.9961, 127.9961)), ({value}).x > 0.0), 1.0)"
            )
        }
        DST => {
            let left = a();
            let right = b();
            format!("vec4f(1.0, ({left}).y * ({right}).y, ({left}).z, ({right}).w)")
        }
        LRP => {
            let weight = a();
            format!("({weight} * {} + (vec4f(1.0) - {weight}) * {})", b(), c())
        }
        FRC => unary("fract"),
        M4X4..=M3X2 => {
            let (columns, rows) = matrix_dimensions(instruction.opcode);
            let swizzle = if columns == 4 { "xyzw" } else { "xyz" };
            let vector = a();
            let mut outputs: [String; 4] = std::array::from_fn(|_| "0.0".into());
            for row in 0..rows {
                let mut source = instruction.sources[1];
                source.register.index += u32::from(row);
                let row_source = source_expr(shader.stage(), &source);
                outputs[row as usize] =
                    format!("dot(({vector}).{swizzle}, ({row_source}).{swizzle})");
            }
            format!("vec4f({})", outputs.join(", "))
        }
        POW => format!("vec4f(pow(abs(({}).x), ({}).x))", a(), b()),
        CRS => format!("vec4f(cross(({}).xyz, ({}).xyz), 1.0)", a(), b()),
        SGN => unary("sign"),
        ABS => unary("abs"),
        NRM => format!("vec4f(normalize(({}).xyz), 0.0)", a()),
        SINCOS => {
            let value = a();
            format!("vec4f(cos(({value}).x), sin(({value}).x), 0.0, 0.0)")
        }
        CND if shader.minor() < 4 => format!("select({}, {}, ({}).w > 0.5)", c(), b(), a()),
        CND => format!("select({}, {}, {} > vec4f(0.5))", c(), b(), a()),
        CMP => format!("select({}, {}, {} >= vec4f(0.0))", c(), b(), a()),
        DP2ADD => format!("vec4f(dot(({}).xy, ({}).xy) + ({}).x)", a(), b(), c()),
        DSX => unary("dpdx"),
        DSY => unary("dpdy"),
        SETP => format!(
            "select(vec4f(0.0), vec4f(1.0), {})",
            op2(compare(instruction.flags))
        ),
        TEXCOORD if shader.minor() == 4 => a(),
        TEXCOORD => {
            let target = destination_texture(instruction.destination.unwrap());
            format!("vec4f(clamp(original_{target}.xyz, vec3f(0.0), vec3f(1.0)), 1.0)")
        }
        BEM => bump_coordinates(instruction.destination.unwrap().register.index, &a(), &b()),
        TEXBEML => {
            let slot = instruction.destination.unwrap().register.index;
            let source = a();
            let sample = sample(shader, instruction);
            format!(
                "({sample} * (({source}).z * pixel_constants.bump[{slot}][1].x + pixel_constants.bump[{slot}][1].y))"
            )
        }
        TEXDP3 | TEXM3X2PAD | TEXM3X3PAD => format!("vec4f({})", texture_dot(shader, instruction)),
        TEXM3X3 => format!("vec4f({}, 1.0)", texture_matrix3(shader, instruction)),
        TEX | TEXLDL | TEXLDD | TEXBEM | TEXREG2AR | TEXREG2GB | TEXREG2RGB | TEXDP3TEX
        | TEXM3X2TEX | TEXM3X3TEX | TEXM3X3SPEC | TEXM3X3VSPEC => sample(shader, instruction),
        _ => unreachable!(),
    }
}

fn destination_texture(destination: Destination) -> String {
    name(destination.register)
}

fn bump_coordinates(stage: u32, base: &str, displacement: &str) -> String {
    let matrix = format!("pixel_constants.bump[{stage}][0]");
    format!(
        "vec4f(({base}).xy + {matrix}.xy * ({displacement}).x + {matrix}.zw * ({displacement}).y, 0.0, 1.0)"
    )
}

fn texture_dot(shader: &Shader, ins: &Instruction) -> String {
    let stage = ins.destination.unwrap().register.index;
    let source = source_expr(shader.stage(), &ins.sources[0]);
    format!("dot(original_t{stage}.xyz, ({source}).xyz)")
}

fn texture_matrix3(shader: &Shader, ins: &Instruction) -> String {
    let stage = ins.destination.unwrap().register.index;
    format!(
        "vec3f(t{}.x, t{}.x, {})",
        stage - 2,
        stage - 1,
        texture_dot(shader, ins)
    )
}

fn sample(shader: &Shader, instruction: &Instruction) -> String {
    use op::*;
    let stage = shader.stage();
    let prefix = stage_prefix(stage);
    let (slot, coord) = if shader.major() == 1 {
        let target = instruction.destination.unwrap().register;
        let coord = match instruction.opcode {
            TEX if shader.minor() < 4 => format!("original_{}", name(target)),
            TEXBEM | TEXBEML => bump_coordinates(
                target.index,
                &format!("original_{}", name(target)),
                &source_expr(stage, &instruction.sources[0]),
            ),
            TEXDP3TEX => format!("vec4f({}, 0.0, 0.0, 1.0)", texture_dot(shader, instruction)),
            TEXM3X2TEX => format!(
                "vec4f(t{}.x, {}, 0.0, 1.0)",
                target.index - 1,
                texture_dot(shader, instruction)
            ),
            TEXM3X3TEX => format!("vec4f({}, 1.0)", texture_matrix3(shader, instruction)),
            TEXM3X3SPEC | TEXM3X3VSPEC => {
                let normal = texture_matrix3(shader, instruction);
                let eye = if instruction.opcode == TEXM3X3SPEC {
                    format!("({}).xyz", source_expr(stage, &instruction.sources[1]))
                } else {
                    format!(
                        "vec3f(original_t{}.w, original_t{}.w, original_t{}.w)",
                        target.index - 2,
                        target.index - 1,
                        target.index
                    )
                };
                format!("vec4f(reflect(-{eye}, normalize({normal})), 1.0)")
            }
            TEXREG2AR => format!("({}).wxyy", source_expr(stage, &instruction.sources[0])),
            TEXREG2GB => format!("({}).yzzw", source_expr(stage, &instruction.sources[0])),
            _ => source_expr(stage, &instruction.sources[0]),
        };
        (target.index, coord)
    } else {
        (
            instruction.sources[1].register.index,
            source_expr(stage, &instruction.sources[0]),
        )
    };
    let sampler = format!("{prefix}_texture{slot}, {prefix}_sampler{slot}");
    let lanes = match shader.samplers[&slot] {
        TextureDimension::D2 => "xy",
        _ => "xyz",
    };
    let sample = match instruction.opcode {
        TEXLDL => format!("textureSampleLevel({sampler}, ({coord}).{lanes}, ({coord}).w)"),
        TEXLDD => {
            let dx = source_expr(stage, &instruction.sources[2]);
            let dy = source_expr(stage, &instruction.sources[3]);
            format!(
                "textureSampleGrad({sampler}, ({coord}).{lanes}, ({dx}).{lanes}, ({dy}).{lanes})"
            )
        }
        _ if instruction.flags == 1 => {
            format!("textureSample({sampler}, ({coord}).{lanes} / ({coord}).w)")
        }
        _ if instruction.flags == 2 => {
            format!("textureSampleBias({sampler}, ({coord}).{lanes}, ({coord}).w)")
        }
        _ => format!("textureSample({sampler}, ({coord}).{lanes})"),
    };
    let sample = if stage == Stage::Pixel && shader.samplers[&slot] == TextureDimension::D2 {
        let projected = if instruction.flags == 1 {
            format!("({coord}).xy / ({coord}).w")
        } else {
            format!("({coord}).xy")
        };
        format!("sample_mono({prefix}_texture{slot}, {projected}, {sample}, {slot}u)")
    } else {
        sample
    };
    let opaque = stage.opaque_mask_override();
    format!(
        "sampled_color({sample}, ({opaque} & {}u) != 0u)",
        1u32 << slot
    )
}
