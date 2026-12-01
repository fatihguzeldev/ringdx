use super::tokens::{Op, Read, Reg, SemanticBinding};
use super::{
    AttributeFormat as F, FixedStage, SamplerDimension, ShaderError, ShaderModule, ShaderStage,
    VertexField, VertexLayout,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InputSlot {
    pub location: u32,
    pub field: VertexField,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TextureSlot {
    pub stage: ShaderStage,
    pub register: u8,
    pub binding: u32,
    pub dimension: SamplerDimension,
}
#[derive(Clone, Debug)]
pub struct PipelineShader {
    source: String,
    inputs: Vec<InputSlot>,
    textures: Vec<TextureSlot>,
    color_mask: u8,
    depth: bool,
    points: bool,
    fragment_fields: usize,
    fragment_return: usize,
}
type Semantic = (u8, u8);
#[derive(Clone, Copy)]
struct Varying {
    reg: Reg,
    binding: SemanticBinding,
}
fn stage_id(stage: ShaderStage) -> &'static str {
    match stage {
        ShaderStage::Pixel => "ps",
        ShaderStage::Vertex => "vs",
    }
}
fn unpack(field: VertexField, name: &str) -> (String, String) {
    let f = field.format;
    let scalar = match f {
        F::Ubyte4 | F::Udec3 | F::Dec3N => "u",
        F::Short2 | F::Short4 => "i",
        _ => "f",
    };
    if matches!(f, F::Udec3 | F::Dec3N) {
        let parts = (0..3)
            .map(|i| {
                if f == F::Udec3 {
                    format!("f32(({name} >> {}u)&1023u)", i * 10)
                } else {
                    format!(
                        "max(-1.,f32(bitcast<i32>({name} << {}u) >> 22u)/511.)",
                        22 - 10 * i
                    )
                }
            })
            .collect::<Vec<_>>()
            .join(",");
        return ("u32".into(), format!("vec4f({parts},1.)"));
    }
    let n = f.components();
    let ty = if n == 1 {
        "f32".into()
    } else {
        format!("vec{n}{scalar}")
    };
    let expr = match n {
        1 => format!("vec4f({name},0.,0.,1.)"),
        2 => format!("vec4f(vec2f({name}),0.,1.)"),
        3 => format!("vec4f(vec3f({name}),1.)"),
        _ if f == F::D3dColor => format!("{name}.bgra"),
        _ => format!("vec4f({name})"),
    };
    (ty, expr)
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Rasterization {
    pub points: Option<bool>,
    pub flat_colors: bool,
    pub depth_bias: bool,
}

impl From<Option<bool>> for Rasterization {
    fn from(points: Option<bool>) -> Self {
        Self {
            points,
            ..Self::default()
        }
    }
}

impl PipelineShader {
    pub fn source(&self) -> &str {
        &self.source
    }
    /// Add an additive query target to the fragment outputs of this exact program variant.
    pub fn coverage_source(&self, location: u32) -> Result<String, ShaderError> {
        if location >= 8 || self.color_mask & (1 << location) != 0 {
            return Err(ShaderError::invalid(
                0,
                "query attachment location is unavailable",
            ));
        }
        let mut text = String::with_capacity(self.source.len() + 64);
        text.push_str(&self.source[..self.fragment_fields]);
        writeln!(text, "@location({location}) coverage:f32,").unwrap();
        text.push_str(&self.source[self.fragment_fields..self.fragment_return]);
        text.push_str("out.coverage=1.;\n");
        text.push_str(&self.source[self.fragment_return..]);
        Ok(text)
    }
    pub fn inputs(&self) -> &[InputSlot] {
        &self.inputs
    }
    pub fn textures(&self) -> &[TextureSlot] {
        &self.textures
    }
    pub fn color_output_mask(&self) -> u8 {
        self.color_mask
    }
    pub fn depth_output(&self) -> bool {
        self.depth
    }
    pub fn assemble(
        vs: Option<&ShaderModule>,
        ps: Option<&ShaderModule>,
        layout: &VertexLayout,
    ) -> Result<Self, ShaderError> {
        Self::assemble_with_state(vs, ps, layout, None, &[FixedStage::default(); 8])
    }
    pub fn assemble_with_points(
        vs: Option<&ShaderModule>,
        ps: Option<&ShaderModule>,
        layout: &VertexLayout,
        sprite: bool,
    ) -> Result<Self, ShaderError> {
        Self::assemble_with_state(vs, ps, layout, Some(sprite), &[FixedStage::default(); 8])
    }
    pub fn point_expansion(&self) -> bool {
        self.points
    }
    pub fn assemble_with_state(
        vs: Option<&ShaderModule>,
        ps: Option<&ShaderModule>,
        layout: &VertexLayout,
        raster: impl Into<Rasterization>,
        stages: &[FixedStage; 8],
    ) -> Result<Self, ShaderError> {
        let Rasterization {
            points,
            flat_colors,
            depth_bias,
        } = raster.into();
        let invalid = |msg| ShaderError::invalid(0, msg);
        if vs.is_some_and(|s| s.stage() != ShaderStage::Vertex)
            || ps.is_some_and(|s| s.stage() != ShaderStage::Pixel)
        {
            return Err(invalid("stage mismatch during linkage"));
        }
        // POSITIONT bypasses the vertex processor, including the bound shader.
        let vs = vs.filter(|_| {
            !layout
                .attributes()
                .iter()
                .any(|f| (f.usage, f.usage_index) == (9, 0))
        });
        if layout.attributes().iter().any(|f| f.method != 0) {
            return Err(ShaderError::unsupported(
                0,
                "patch data must be tessellated before shader assembly",
            ));
        }
        if stages.iter().any(|s| {
            s.coordinates & 0xffff > 7
                || s.coordinates >> 16 > 4
                || s.transform & !0x107 != 0
                || (s.transform & 7) > 4
                || s.transform & 256 != 0 && s.transform & 7 < 2
                || s.rgb & 255 > 26
                || s.alpha & 255 > 26
        }) {
            return Err(invalid("invalid fixed texture stage"));
        }
        let mut inputs = Vec::new();
        let mut textures = vec![];
        let mut source = String::from(
            "
struct Registers { f:array<vec4f,256>, i:array<vec4i,16>, b:array<vec4u,16> };
struct RasterViewport { rect:vec4f, depth:vec4f };
@group(0) @binding(0) var<uniform> vs:Registers;
@group(0) @binding(1) var<uniform> ps:Registers;
@group(0) @binding(2) var<uniform> vp:RasterViewport;
",
        );
        source.push_str(include_str!("fixed.wgsl"));
        if points.is_some() {
            source.push_str("@group(0) @binding(3) var<uniform> point_raster:vec4f;\n");
        }
        for module in [vs, ps].into_iter().flatten() {
            let mut used = BTreeMap::new();
            for i in &module.code {
                if i.op.samples() {
                    let (slot, dim) = if module.profile.major == 1 {
                        {
                            let slot = i.output.unwrap().reg.1 as u8;
                            (
                                slot,
                                stages[slot as usize]
                                    .texture
                                    .unwrap_or(SamplerDimension::D2),
                            )
                        }
                    } else {
                        let slot = i.inputs[1].reg.1 as u8;
                        (slot, module.dimensions[&slot])
                    };
                    used.insert(slot, dim);
                }
            }
            for (slot, dim) in used {
                texture_binding(&mut source, &mut textures, module.stage(), slot, dim);
            }
            emit_float_reader(&mut source, module);
        }
        if ps.is_none() {
            for (slot, s) in stages.iter().take_while(|s| s.rgb & 255 > 1).enumerate() {
                if let Some(dim) = s.texture {
                    texture_binding(
                        &mut source,
                        &mut textures,
                        ShaderStage::Pixel,
                        slot as u8,
                        dim,
                    )
                }
            }
        }
        let mut vary = Vec::new();
        let mut fixed_uvs = [None; 8];
        if let Some(ps) = ps {
            for r in accessed(ps) {
                if !(r.0 == 1 || r.0 == 3 && ps.profile.major < 3) {
                    continue;
                }
                if let Some(bindings) = ps.semantics.get(&r) {
                    vary.extend(bindings.iter().map(|&binding| Varying { reg: r, binding }));
                } else if ps.profile.major < 3 {
                    vary.push(Varying {
                        reg: r,
                        binding: SemanticBinding {
                            usage: if r.0 == 3 { 5 } else { 10 },
                            index: r.1 as u8,
                            mask: 15,
                            centroid: false,
                        },
                    })
                } else {
                    return Err(invalid("missing pixel input declaration"));
                }
            }
        } else {
            let mut add = |usage, index| {
                let location = vary.len();
                vary.push(Varying {
                    reg: Reg(0, 0),
                    binding: SemanticBinding {
                        usage,
                        index,
                        mask: 15,
                        centroid: false,
                    },
                });
                location
            };
            add(10, 0);
            add(10, 1);
            for (slot, s) in stages.iter().take_while(|s| s.rgb & 255 > 1).enumerate() {
                if s.texture.is_some() {
                    fixed_uvs[slot] = Some(add(5, slot as u8))
                }
            }
        }
        let locations = interpolators(&mut source, &vary, vs, ps, flat_colors)?;
        let mut attr_by_semantic = BTreeMap::new();
        let mut stage_inputs =
            points.map_or_else(String::new, |_| "@builtin(vertex_index) corner:u32".into());
        let active = vs.map(accessed).unwrap_or_default();
        let mut vertex_regs = String::new();
        let mut bound_regs = BTreeSet::new();
        for (order, &field) in layout.attributes().iter().enumerate() {
            let usage = (field.usage, field.usage_index);
            let regs: Vec<_> = if let Some(vs) = vs {
                active
                    .iter()
                    .filter(|reg| {
                        reg.0 == 1
                            && vs.semantics.get(reg).map_or_else(
                                || {
                                    field.register.map_or(reg.1 == order as u16, |bound| {
                                        u16::from(bound) == reg.1
                                    })
                                },
                                |d| d.iter().any(|d| (d.usage, d.index) == usage),
                            )
                    })
                    .copied()
                    .collect()
            } else {
                vec![]
            };
            if vs.is_some() && regs.is_empty() {
                continue;
            }
            let j = inputs.len();
            let name = format!("a{j}");
            let (ty, value) = unpack(field, &name);
            if !stage_inputs.is_empty() {
                stage_inputs.push(',')
            }
            write!(stage_inputs, "@location({j}) {name}:{ty}").unwrap();
            attr_by_semantic.insert(usage, value.clone());
            for r in regs {
                bound_regs.insert(r);
                writeln!(vertex_regs, "b1[{}]={value};", r.1).unwrap();
            }
            inputs.push(InputSlot {
                location: j as u32,
                field,
            });
        }
        if vs.is_some_and(|m| m.profile.major == 1) {
            for &r in active.iter().filter(|r| r.0 == 1) {
                if !bound_regs.contains(&r) {
                    return Err(invalid("vertex input unavailable in declaration"));
                }
            }
        }
        writeln!(
            source,
            "@vertex fn vertex_main({stage_inputs})->Interpolants {{\nvar out:Interpolants;"
        )
        .unwrap();
        if let Some(vs) = vs {
            declare_locals(&mut source, vs);
            source.push_str(&vertex_regs);
            emit_code(&mut source, vs, &textures)?;
        }
        let get_vertex = |usage: Semantic| -> Option<String> {
            if let Some(vs) = vs {
                let reg = if vs.profile.major == 3 {
                    vs.semantics
                        .iter()
                        .find(|(r, b)| r.0 == 6 && b.iter().any(|d| (d.usage, d.index) == usage))
                        .map(|(r, _)| *r)
                } else {
                    match usage {
                        (0, 0) => Some(Reg(4, 0)),
                        (10, n) => Some(Reg(5, n.into())),
                        (5, n) => Some(Reg(6, n.into())),
                        (11, 0) => Some(Reg(4, 1)),
                        (4, 0) => Some(Reg(4, 2)),
                        _ => None,
                    }
                }?;
                active
                    .contains(&reg)
                    .then(|| format!("b{}[{}]", reg.0, reg.1))
            } else {
                attr_by_semantic.get(&usage).cloned()
            }
        };
        let pos = if vs.is_none()
            && let Some(rhw) = get_vertex((9, 0))
        {
            writeln!(source,"let p={rhw}; let w=1./p.w; let xy=(p.xy-vp.rect.xy)/vp.rect.zw; let depth=(p.z-vp.depth.x)/max(vp.depth.y-vp.depth.x,1e-30);").unwrap();
            "vec4f(2.*xy.x-1.,1.-2.*xy.y,depth,1.)*w".to_string()
        } else {
            let p = get_vertex((0, 0)).ok_or_else(|| invalid("vertex stage lacks a position"))?;
            if vs.is_none() {
                format!("ff.wvp*{p}")
            } else {
                p
            }
        };
        let fixed_space = vs.is_none() && !attr_by_semantic.contains_key(&(9, 0));
        if fixed_space {
            let pos = &attr_by_semantic[&(0, 0)];
            let normal = get_vertex((3, 0)).unwrap_or_else(|| "vec4f(0)".into());
            let diffuse = get_vertex((10, 0)).unwrap_or_else(|| "vec4f(1)".into());
            let spec = get_vertex((10, 1)).unwrap_or_else(|| "vec4f(0)".into());
            writeln!(source,"let eye=(ff.world_view*{pos}).xyz; let normal=(ff.normal_view*vec4f(({normal}).xyz,0.)).xyz;let lit=light_at(eye,normal,{diffuse},{spec});").unwrap();
        }
        writeln!(
            source,
            "let clip={pos}; out.position=clip+vec4f(clip.w/vp.rect.z,-clip.w/vp.rect.w,0.,0.);"
        )
        .unwrap();
        source.push_str("out.clip=clip;\n");
        if fixed_space {
            source.push_str("out.fog=visibility(ff.modes.z,select(abs(eye.z),length(eye),(ff.modes.y&16u)!=0u));\n");
        } else {
            let fog = get_vertex((11, 0))
                .map(|v| format!("({v}).x"))
                .or_else(|| get_vertex((10, 1)).map(|v| format!("({v}).a")))
                .unwrap_or_else(|| "1.".into());
            writeln!(source, "out.fog={fog};").unwrap();
        }
        if points.is_some() {
            let size = get_vertex((4, 0))
                .map_or_else(|| "point_raster.x".to_string(), |s| format!("({s}).x"));
            writeln!(
                source,
                "let extent=clamp({size},point_raster.y,point_raster.z);"
            )
            .unwrap();
            source.push_str("let uv=array<vec2f,6>(vec2f(0,0),vec2f(1,0),vec2f(0,1),vec2f(0,1),vec2f(1,0),vec2f(1,1))[corner%6u];\nlet delta=(uv*2.-1.)*vec2f(1,-1)*extent*clip.w/vp.rect.zw; out.position+=vec4f(delta,0,0);\n");
        }
        for (&j, v) in locations.iter().zip(&vary) {
            let id = (v.binding.usage, v.binding.index);
            if points == Some(true) && id == (5, 0) {
                write_varying(&mut source, j, v.binding.mask, "vec4f(uv,0,1)");
                continue;
            }
            let mut attr = id;
            let tex = if vs.is_none() && id.0 == 5 && id.1 < 8 {
                Some(&stages[usize::from(id.1)])
            } else {
                None
            };
            if let Some(stage) =
                tex.filter(|s| s.rgb != 0 || s.transform != 0 || s.coordinates != 0)
            {
                attr.1 = stage.coordinates as u8;
            }
            let mut value = match (fixed_space, id) {
                (true, (10, 0)) => "lit.diff".into(),
                (true, (10, 1)) => "lit.spec".into(),
                _ => match get_vertex(attr) {
                    Some(v) => v,
                    None if vs.is_none() && attr == (10, 0) => "vec4f(1)".into(),
                    None if attr == (10, 1) => "vec4f(0)".into(),
                    None if tex.is_some_and(|s| s.coordinates >> 16 != 0) || ps.is_none() => {
                        "vec4f(0,0,0,1)".into()
                    }
                    _ => return Err(invalid("unmatched stage input semantic")),
                },
            };
            if let Some(stage) = tex {
                if fixed_space {
                    value=match stage.coordinates>>16{
                    1=>"vec4f(normalize(normal),1)".into(),2=>"vec4f(eye,1)".into(),3=>"vec4f(reflect(normalize(eye),normalize(normal)),1)".into(),
                    4=>"vec4f(vec2f(.5)+reflect(normalize(eye),normalize(normal)).xy/(2.*max(length(reflect(normalize(eye),normalize(normal))+vec3f(0,0,1)),1e-20)),0,1)".into(),
                    _=>value,
                };
                }
                if stage.transform & 7 != 0 {
                    if stage.coordinates >> 16 == 0
                        && let Some(field) = layout
                            .attributes()
                            .iter()
                            .find(|f| (f.usage, f.usage_index) == attr)
                    {
                        value = match field.format.components() {
                            1 => format!("vec4f(({value}).x,1,0,0)"),
                            2 => format!("vec4f(({value}).xy,1,0)"),
                            3 => format!("vec4f(({value}).xyz,1)"),
                            _ => value,
                        };
                    }
                    value = format!("ff.texture_matrices[{}]*({value})", id.1);
                }
            }
            if ps.is_some_and(|s| s.profile.major < 3) && id.0 == 10 {
                value = format!("clamp({value},vec4f(0),vec4f(1))");
            }
            write_varying(&mut source, j, v.binding.mask, &value);
        }
        source.push_str("return out;\n}\n");
        let mut color_mask = 0;
        let mut depth = false;
        if let Some(ps) = ps {
            for w in ps.code.iter().filter_map(|i| i.output) {
                match w.reg {
                    Reg(8, n) => color_mask |= 1 << n,
                    Reg(9, _) => depth = true,
                    _ => (),
                }
            }
            if ps.profile.major == 1 {
                depth = ps
                    .code
                    .iter()
                    .any(|i| matches!(i.op, Op::TexDepth | Op::Depth32));
                color_mask = 1
            }
        } else {
            color_mask = 1;
        }
        let raster_depth = depth_bias && !depth;
        source.push_str("struct Fragment {\n");
        let fragment_fields = source.len();
        for slot in 0..4 {
            if color_mask & (1 << slot) != 0 {
                writeln!(source, "@location({slot}) c{slot}:vec4f,").unwrap()
            }
        }
        if depth || raster_depth {
            source.push_str("@builtin(frag_depth) depth:f32,\n")
        }
        source.push_str("}\n@fragment fn pixel_main(input:Interpolants,@builtin(front_facing) face:bool)->Fragment {\nvar out:Fragment;\n");
        if raster_depth {
            source.push_str("let z=input.position.z;let slope=max(abs(dpdx(z)),abs(dpdy(z)));out.depth=clamp(z+ff.depth_bias.x+slope*ff.depth_bias.y,0.,1.);\n");
        }
        if let Some(ps) = ps {
            declare_locals(&mut source, ps);
            for (&j, v) in locations.iter().zip(&vary) {
                for (lane, ch) in LANES.iter().enumerate() {
                    if v.binding.mask & (1 << lane) != 0 {
                        writeln!(source, "b{}[{}].{ch}=input.v{j}.{ch};", v.reg.0, v.reg.1).unwrap()
                    }
                }
            }
            if accessed(ps).iter().any(|r| r.0 == 17) {
                source.push_str("b17[0]=vec4f(input.position.xy-vec2f(0.5),input.position.zw); b17[1]=vec4f(select(-1.,1.,face));\n")
            }
            if ps.profile.major == 1 && accessed(ps).iter().any(|reg| reg.0 == 3) {
                source.push_str("let iterator=b3;\n");
            }
            emit_code(&mut source, ps, &textures)?;
            if depth && ps.profile.major >= 2 {
                source.push_str("out.depth=clamp(b9[0].x,0.,1.);\n")
            }
            for slot in 0..4 {
                if color_mask & (1 << slot) != 0 {
                    writeln!(
                        source,
                        "out.c{slot}=b{}[{slot}];",
                        if ps.profile.major == 1 { 0 } else { 8 }
                    )
                    .unwrap()
                }
            }
        } else {
            super::fixed::shade(&mut source, stages, fixed_uvs)
        }
        source.push_str("for(var p=0u;p<6u;p++){if ((ff.raster.x>>p)&1u)!=0u && dot(ff.clip_planes[p],input.clip)<0. {discard;}}\n");
        if color_mask & 1 != 0 {
            source.push_str("if fails_alpha(out.c0.a){discard;}\n");
            if ps.is_none_or(|m| m.profile.major < 3) {
                source.push_str("if ff.modes.w!=0u || ff.modes.z!=0u || ff.raster.w!=0u {var f=input.fog;if ff.modes.w!=0u{f=visibility(ff.modes.w,input.position.z);}out.c0=vec4f(mix(ff.fog_color.rgb,out.c0.rgb,clamp(f,0.,1.)),out.c0.a); }\n");
            }
        }
        let fragment_return = source.len();
        source.push_str("return out;\n}\n");
        Ok(Self {
            source,
            inputs,
            textures,
            color_mask,
            depth: depth || raster_depth,
            points: points.is_some(),
            fragment_fields,
            fragment_return,
        })
    }
}

fn texture_binding(
    source: &mut String,
    textures: &mut Vec<TextureSlot>,
    stage: ShaderStage,
    slot: u8,
    dim: SamplerDimension,
) {
    let group_binding = 2 * textures.len() as u32;
    let suffix = match dim {
        SamplerDimension::D2 => "2d",
        SamplerDimension::Cube => "cube",
        SamplerDimension::Volume => "3d",
    };
    let prefix = stage_id(stage);
    writeln!(source,"@group(1) @binding({group_binding}) var {prefix}t{slot}: texture_{suffix}<f32>;\n@group(1) @binding({}) var {prefix}s{slot}:sampler;",group_binding+1).unwrap();
    textures.push(TextureSlot {
        stage,
        register: slot,
        binding: group_binding,
        dimension: dim,
    });
}

fn interpolators(
    source: &mut String,
    vary: &[Varying],
    vs: Option<&ShaderModule>,
    ps: Option<&ShaderModule>,
    flat_colors: bool,
) -> Result<Vec<usize>, ShaderError> {
    // A ps_3_0 input register is one interpolator. Packed semantics retain the
    // producer's lane positions and register grouping, even when its number changes.
    let mut locations = Vec::with_capacity(vary.len());
    let packed = ps.is_some_and(|p| p.profile.major == 3);
    let mut groups: Vec<(Reg, bool, bool)> = Vec::new();
    let mut registers = BTreeMap::new();
    let mut vertex_outputs = BTreeMap::new();
    for v in vary {
        let b = v.binding;
        let flat = flat_colors && b.usage == 10;
        if packed && let Some(vertex) = vs.filter(|m| m.profile.major == 3) {
            let (reg, lanes) = vertex
                .semantics
                .iter()
                .filter(|(r, _)| r.0 == 6)
                .find_map(|(r, bindings)| {
                    bindings
                        .iter()
                        .find(|s| (s.usage, s.index) == (b.usage, b.index))
                        .map(|s| (*r, s.mask))
                })
                .ok_or_else(|| ShaderError::invalid(0, "missing vertex output semantic"))?;
            if b.mask & !lanes != 0
                || registers.insert(v.reg, reg).is_some_and(|old| old != reg)
                || vertex_outputs
                    .insert(reg, v.reg)
                    .is_some_and(|old| old != v.reg)
            {
                return Err(ShaderError::invalid(
                    0,
                    "incompatible packed shader registers",
                ));
            }
        }
        let shared = packed
            .then(|| groups.iter().position(|g| g.0 == v.reg))
            .flatten();
        let location = if let Some(j) = shared {
            groups[j].1 |= flat;
            groups[j].2 |= b.centroid;
            j
        } else {
            groups.push((v.reg, flat, b.centroid));
            groups.len() - 1
        };
        locations.push(location);
    }
    source.push_str("struct Interpolants { @builtin(position) position:vec4f,\n");
    for (j, &(_, flat, centroid)) in groups.iter().enumerate() {
        let qualifier = if flat {
            "@interpolate(flat,first)"
        } else if centroid {
            "@interpolate(perspective,centroid)"
        } else {
            ""
        };
        writeln!(source, "@location({j}) {qualifier} v{j}:vec4f,").unwrap();
    }
    writeln!(
        source,
        "@location({}) clip:vec4f, @location({}) fog:f32, }}",
        groups.len(),
        groups.len() + 1
    )
    .unwrap();
    Ok(locations)
}

fn write_varying(out: &mut String, location: usize, mask: u8, value: &str) {
    if mask == 15 {
        writeln!(out, "out.v{location}={value};").unwrap();
        return;
    }
    for (i, c) in LANES.iter().enumerate() {
        if mask & (1 << i) != 0 {
            writeln!(out, "out.v{location}.{c}=({value}).{c};").unwrap();
        }
    }
}

const LANES: [char; 4] = ['x', 'y', 'z', 'w'];
fn accessed(m: &ShaderModule) -> BTreeSet<Reg> {
    let mut regs = BTreeSet::new();
    for i in &m.code {
        if let Some(w) = i.output {
            regs.insert(w.reg);
            if w.indexed {
                regs.insert(Reg(15, 0));
                regs.extend(m.semantics.keys().filter(|r| r.0 == 6).copied());
            }
        }
        for s in i.inputs.iter().chain(i.condition.iter()) {
            regs.insert(s.reg);
            if let Some((addr, _)) = s.relative {
                if s.reg.0 == 1 {
                    regs.extend(m.semantics.keys().filter(|r| r.0 == 1).copied());
                }
                regs.insert(addr);
            }
        }
    }
    regs
}
fn emit_float_reader(out: &mut String, m: &ShaderModule) {
    let st = stage_id(m.stage());
    let lim = m.profile.limit(2);
    writeln!(
        out,
        "fn {st}_f(n:i32)->vec4f {{ if n<0 || n>={lim} {{return vec4f(0);}}"
    )
    .unwrap();
    for (r, bits) in &m.literals {
        if r.0 == 2 {
            writeln!(
                out,
                "if n=={} {{return bitcast<vec4f>(vec4u({}u,{}u,{}u,{}u));}}",
                r.1, bits[0], bits[1], bits[2], bits[3]
            )
            .unwrap()
        }
    }
    writeln!(out, "return {st}.f[n];}}").unwrap();
}
fn declare_locals(out: &mut String, m: &ShaderModule) {
    let mut banks = BTreeSet::new();
    for r in accessed(m) {
        if !matches!(r.0, 2 | 7 | 10 | 14) && banks.insert(r.0) {
            writeln!(out, "var b{}:array<vec4f,{}>;", r.0, m.profile.limit(r.0)).unwrap()
        }
    }
}
fn source_expr(m: &ShaderModule, s: Read) -> String {
    let Reg(b, n) = s.reg;
    let st = stage_id(m.stage());
    let index = if let Some((addr, lane)) = s.relative {
        format!(
            "{n}+i32(clamp(b{}[{}].{},-1048576.,1048576.))",
            addr.0, addr.1, LANES[lane as usize]
        )
    } else {
        n.to_string()
    };
    let expr = match b {
        2 if m.stage() == ShaderStage::Pixel && m.profile.major == 1 => {
            format!("clamp({st}_f({index}),vec4f(-1),vec4f(1))")
        }
        2 => format!("{st}_f({index})"),
        7 | 14 => {
            if let Some(bits) = m.literals.get(&s.reg) {
                if b == 14 {
                    format!("vec4f({}.)", u32::from(bits[0] != 0))
                } else {
                    format!(
                        "vec4f(bitcast<vec4i>(vec4u({}u,{}u,{}u,{}u)))",
                        bits[0], bits[1], bits[2], bits[3]
                    )
                }
            } else if b == 14 {
                format!("vec4f(f32({st}.b[{n}].x!=0u))")
            } else {
                format!("vec4f({st}.i[{n}])")
            }
        }
        10 => "vec4f(0)".into(),
        _ if s.relative.is_some() => format!(
            "select(vec4f(0),b{b}[clamp({index},0,{})],{index}>=0 && {index}<{})",
            m.profile.limit(b) - 1,
            m.profile.limit(b)
        ),
        _ => format!("b{b}[{index}]"),
    };
    let lanes: String = s.lanes.map(|v| LANES[v as usize]).into_iter().collect();
    let v = format!("({expr}).{lanes}");
    match s.modifier {
        1 => format!("(-{v})"),
        2 => format!("({v}-.5)"),
        3 => format!("(.5-{v})"),
        4 => format!("({v}*2.-1.)"),
        5 => format!("(1.-{v}*2.)"),
        6 => format!("(1.-{v})"),
        7 => format!("(2.*{v})"),
        8 => format!("(-2.*{v})"),
        9 => format!("({v}/{v}.z)"),
        10 => format!("({v}/{v}.w)"),
        11 => format!("abs({v})"),
        12 => format!("(-abs({v}))"),
        13 => format!("vec4f({v}==vec4f(0))"),
        _ => v,
    }
}
fn compare(ctrl: u8) -> &'static str {
    match ctrl {
        1 => ">",
        2 => "==",
        3 => ">=",
        4 => "<",
        5 => "!=",
        6 => "<=",
        _ => unreachable!(),
    }
}
fn emit_code(
    out: &mut String,
    m: &ShaderModule,
    textures: &[TextureSlot],
) -> Result<(), ShaderError> {
    use Op::*;
    out.push_str("var remaining=65536u;\n");
    let mut nesting = 0;
    let mut deferred_writes = String::new();
    for (pc, i) in m.code.iter().enumerate() {
        let args = i
            .inputs
            .iter()
            .map(|s| source_expr(m, *s))
            .collect::<Vec<_>>();
        let a = || &args[0];
        let b = || &args[1];
        let c = || &args[2];
        match i.op {
            Nop | Phase => continue,
            If | IfC => {
                let test = if i.op == If {
                    format!("{}.x!=0.", a())
                } else {
                    format!("{}.x {} {}.x", a(), compare(i.control), b())
                };
                writeln!(out, "if ({test}) {{").unwrap();
                continue;
            }
            Else => {
                out.push_str("} else {\n");
                continue;
            }
            EndIf => {
                out.push_str("}\n");
                continue;
            }
            Rep | Loop => {
                let counts = args.last().unwrap();
                writeln!(out, "let count{pc}=vec4i({counts});").unwrap();
                if i.op == Loop {
                    writeln!(out, "let prior{pc}=b15[0];").unwrap()
                }
                writeln!(
                    out,
                    "for(var it{pc}=0;it{pc}<clamp(count{pc}.x,0,255);it{pc}++){{"
                )
                .unwrap();
                if nesting != 0 {
                    out.push_str("if (remaining==0u) {break;}\nremaining--;\n");
                }
                if i.op == Loop {
                    writeln!(
                        out,
                        "b15[0]=vec4f(f32(count{pc}.y)+f32(it{pc})*f32(count{pc}.z));"
                    )
                    .unwrap()
                }
                nesting += 1;
                continue;
            }
            EndRep | EndLoop => {
                nesting -= 1;
                out.push_str("}\n");
                if i.op == EndLoop {
                    writeln!(out, "b15[0]=prior{};", i.jump).unwrap()
                }
                continue;
            }
            Break => {
                out.push_str("break;\n");
                continue;
            }
            BreakP | BreakC => {
                let test = if i.op == BreakP {
                    format!("{}.x!=0.", a())
                } else {
                    format!("{}.x {} {}.x", a(), compare(i.control), b())
                };
                writeln!(out, "if ({test}) {{break;}}").unwrap();
                continue;
            }
            TexDepth => {
                out.push_str("out.depth=clamp(select(b0[5].x/b0[5].y,1.,b0[5].y==0.),0.,1.);\n");
                continue;
            }
            Depth32 => {
                let slot = i.output.unwrap().reg.1;
                writeln!(out,"let divider{pc}=dot(iterator[{slot}].xyz,{}.xyz);out.depth=clamp(select(b3[{}].x/divider{pc},1.,divider{pc}==0.),0.,1.);",a(),slot-1).unwrap();
                continue;
            }
            Kill => {
                let w = i.output.unwrap().reg;
                let old_iter = m.profile.major == 1 && m.profile.minor < 4;
                let operand = if old_iter {
                    format!("iterator[{}]", w.1)
                } else {
                    format!("b{}[{}]", w.0, w.1)
                };
                let width = if m.profile.major == 1 { "xyz" } else { "xyzw" };
                writeln!(
                    out,
                    "if any({operand}.{width}<vec{}f(0)) {{discard;}}",
                    width.len()
                )
                .unwrap();
                continue;
            }
            _ => (),
        }
        let w = i.output.unwrap();
        let dest = if w.indexed {
            writeln!(
                out,
                "let dst{pc}={}+i32(clamp(b15[0].x,-1048576.,1048576.));",
                w.reg.1
            )
            .unwrap();
            format!("b6[dst{pc}]")
        } else {
            format!("b{}[{}]", w.reg.0, w.reg.1)
        };
        let value = match i.op {
            Mov | Mova => a().clone(),
            Add => format!("{}+{}", a(), b()),
            Sub => format!("{}-{}", a(), b()),
            Mul => format!("{}*{}", a(), b()),
            Mad => format!("{}*{}+{}", a(), b(), c()),
            Rcp => format!("vec4f(1./{}.x)", a()),
            Rsq => format!("vec4f(inverseSqrt(abs({}.x)))", a()),
            Dp3 => format!("vec4f(dot({}.xyz,{}.xyz))", a(), b()),
            Dp4 => format!("vec4f(dot({},{}))", a(), b()),
            Min => format!("min({},{})", a(), b()),
            Max => format!("max({},{})", a(), b()),
            Slt => format!("vec4f({}<{})", a(), b()),
            Sge => format!("vec4f({}>={})", a(), b()),
            Exp | ExpP if i.op == Exp || m.profile.major >= 2 => format!("vec4f(exp2({}.x))", a()),
            Log | LogP if i.op == Log || m.profile.major >= 2 => {
                format!("vec4f(log2(abs({}.x)))", a())
            }
            ExpP => format!("vec4f(exp2(floor({0}.x)),fract({0}.x),exp2({0}.x),1.)", a()),
            LogP => format!(
                "vec4f(floor(log2(abs({0}.x))),abs({0}.x)/exp2(floor(log2(abs({0}.x)))),log2(abs({0}.x)),1.)",
                a()
            ),
            Lit => format!(
                "vec4f(1.,max(0.,{0}.x),select(0.,pow(max(0.,{0}.y),clamp({0}.w,-127.996,127.996)),{0}.x>0.),1.)",
                a()
            ),
            Dst => format!("vec4f(1.,{}.y*{}.y,{}.z,{}.w)", a(), b(), a(), b()),
            Lrp => format!("mix({},{},{})", c(), b(), a()),
            Frc => format!("fract({})", a()),
            Pow => format!("vec4f(pow(abs({}.x),{}.x))", a(), b()),
            Crs => format!("vec4f(cross({}.xyz,{}.xyz),1.)", a(), b()),
            Sgn => format!("sign({})", a()),
            Abs => format!("abs({})", a()),
            Nrm => format!(
                "({0}*select(inverseSqrt(dot({0}.xyz,{0}.xyz)),3.4028234e38,dot({0}.xyz,{0}.xyz)==0.))",
                a()
            ),
            SinCos => format!("vec4f(cos({0}.x),sin({0}.x),0.,0.)", a()),
            Cmp => format!("select({},{},{}>=vec4f(0))", c(), b(), a()),
            Cnd => format!(
                "select({},{},{}>vec4f(.5))",
                c(),
                b(),
                if m.profile.minor < 4 {
                    format!("{}.wwww", a())
                } else {
                    a().clone()
                }
            ),
            Dp2Add => format!("vec4f(dot({}.xy,{}.xy)+{}.x)", a(), b(), c()),
            Ddx => format!("dpdx({})", a()),
            Ddy => format!("dpdy({})", a()),
            SetP => format!("vec4f({}{}{})", a(), compare(i.control), b()),
            TexCoord if args.is_empty() => {
                format!("clamp(iterator[{}],vec4f(0),vec4f(1))", w.reg.1)
            }
            TexCoord => a().clone(),
            Bem => format!(
                "vec4f({0}.xy+vec2f(dot(ff.bump_matrix[{2}].xz,{1}.xy),dot(ff.bump_matrix[{2}].yw,{1}.xy)),0,0)",
                a(),
                b(),
                w.reg.1
            ),
            Bump | BumpL | Pad32 | Sample32 | Pad33 | Sample33 | Spec33 | VSpec33 | DotSample
            | TexDot | Tex33 => super::model_one::texture_value(i.op, w.reg.1, &args, textures),
            Tex | TexLod | TexGrad | TexRegAr | TexRegGb | TexRegRgb => {
                let slot = if m.profile.major == 1 {
                    w.reg.1
                } else {
                    i.inputs[1].reg.1
                } as u8;
                let dim = textures
                    .iter()
                    .find(|t| t.stage == m.stage() && t.register == slot)
                    .unwrap()
                    .dimension;
                let st = stage_id(m.stage());
                let tex = format!("{st}t{slot},{st}s{slot}");
                let coords = if args.is_empty() {
                    format!("iterator[{}]", w.reg.1)
                } else {
                    a().clone()
                };
                let uv = match i.op {
                    TexRegAr | TexRegGb => {
                        let axes = if i.op == TexRegAr { "wx" } else { "yz" };
                        if dim == SamplerDimension::D2 {
                            format!("{coords}.{axes}")
                        } else {
                            format!("vec3f({coords}.{axes},0.)")
                        }
                    }
                    _ => format!(
                        "{coords}.{}",
                        if dim == SamplerDimension::D2 {
                            "xy"
                        } else {
                            "xyz"
                        }
                    ),
                };
                let uv = if i.control == 1 {
                    format!("({uv}/{coords}.w)")
                } else {
                    uv
                };
                let expr = match i.op {
                    TexLod => format!("textureSampleLevel({tex},{uv},{coords}.w)"),
                    TexGrad => {
                        let axes = if dim == SamplerDimension::D2 {
                            "xy"
                        } else {
                            "xyz"
                        };
                        format!(
                            "textureSampleGrad({tex},{uv},{}.{axes},{}.{axes})",
                            c(),
                            args[3]
                        )
                    }
                    _ if i.control == 2 => format!("textureSampleBias({tex},{uv},{coords}.w)"),
                    _ => format!("textureSample({tex},{uv})"),
                };
                let expr = if dim == SamplerDimension::D2 && m.stage() == ShaderStage::Pixel {
                    format!("filter_mono({expr},{st}t{slot},{uv},{slot}u)")
                } else {
                    expr
                };
                if m.profile.major >= 3 {
                    let sw: String = i.inputs[1]
                        .lanes
                        .map(|v| LANES[v as usize])
                        .into_iter()
                        .collect();
                    format!("({expr}).{sw}")
                } else {
                    expr
                }
            }
            M44 | M43 | M34 | M33 | M32 => {
                let (cols, rows) = i.op.matrix().unwrap();
                let axes = &"xyzw"[..cols];
                let mut result = Vec::new();
                for j in 0..4 {
                    if j < rows {
                        let mut base = i.inputs[1];
                        base.reg.1 += j as u16;
                        result.push(format!(
                            "dot({}.{axes},{}.{axes})",
                            a(),
                            source_expr(m, base)
                        ))
                    } else {
                        result.push("0.".into())
                    }
                }
                format!("vec4f({})", result.join(","))
            }
            _ => {
                return Err(ShaderError::unsupported(
                    0,
                    "shader operation has no lowering",
                ));
            }
        };
        let mut value = if w.scale != 0 {
            format!("({value})*{:e}", 2f32.powi(i32::from(w.scale)))
        } else {
            value
        };
        if w.reg == Reg(3, 0) && m.stage() == ShaderStage::Vertex {
            value = format!(
                "{}({value})",
                if m.profile.major == 1 {
                    "floor"
                } else {
                    "round"
                }
            )
        }
        if m.stage() == ShaderStage::Pixel && m.profile.major == 1 && w.reg.0 == 0 && !w.saturate {
            value = format!("clamp({value},vec4f(-8.),vec4f(8.))");
        }
        if w.saturate {
            value = format!("clamp({value},vec4f(0),vec4f(1))")
        }
        writeln!(out, "let val{pc}={value};").unwrap();
        if let Some(test) = i.condition {
            writeln!(out, "let guard{pc}={}!=vec4f(0);", source_expr(m, test)).unwrap()
        }
        if i.coissue {
            out.push_str(&deferred_writes);
            deferred_writes.clear();
        }
        let writes = if m.code.get(pc + 1).is_some_and(|next| next.coissue) {
            &mut deferred_writes
        } else {
            &mut *out
        };
        if w.indexed {
            writeln!(writes, "if dst{pc}>=0 && dst{pc}<12 {{").unwrap();
        }
        for (lane, ch) in LANES.iter().enumerate() {
            if w.mask & (1 << lane) != 0 {
                if i.condition.is_some() {
                    writeln!(writes, "if guard{pc}.{ch} {{ {dest}.{ch}=val{pc}.{ch}; }}").unwrap()
                } else {
                    writeln!(writes, "{dest}.{ch}=val{pc}.{ch};").unwrap()
                }
            }
        }
        if w.indexed {
            writes.push_str("}\n");
        }
    }
    Ok(())
}
