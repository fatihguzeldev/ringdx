use super::instructions::{LANES, accessed, declare_locals, emit_code, emit_float_reader};
use super::tokens::{Reg, SemanticBinding};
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
    writes: super::pixel_flow::ColorWrites,
    depth: bool,
    points: bool,
    vertex_inputs: std::ops::Range<usize>,
    flat_varyings: u16,
    varying_count: usize,
    fragment_fields: usize,
    fragment_return: usize,
}
type Semantic = (u8, u8);
#[derive(Clone, Copy)]
struct Varying {
    reg: Reg,
    binding: SemanticBinding,
}
pub(super) fn stage_id(stage: ShaderStage) -> &'static str {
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
    pub ignore_shader_depth: bool,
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
    /// Static branches and loop counts may leave individual render targets untouched.
    pub fn active_color_outputs(&self, bank: &super::ShaderUniforms) -> u8 {
        self.writes.active(self.color_mask, bank)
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
            ignore_shader_depth,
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
        let can_blend = vs.is_none()
            && layout
                .attributes()
                .iter()
                .any(|f| matches!((f.usage, f.usage_index), (1, 0) | (2, 0) | (0, 1)))
            && !layout
                .attributes()
                .iter()
                .any(|f| (f.usage, f.usage_index) == (9, 0));
        if can_blend {
            source.push_str(include_str!("blend.wgsl"));
        }

        if points.is_some() {
            source.push_str("@group(0) @binding(3) var<uniform> point_raster:vec4f;\n");
        }
        for module in [vs, ps].into_iter().flatten() {
            let mut used = BTreeMap::new();
            for (slot, declared) in module.sampled_registers() {
                let dim = declared.unwrap_or_else(|| {
                    stages[slot as usize]
                        .texture
                        .unwrap_or(SamplerDimension::D2)
                });
                used.insert(slot, dim);
            }
            for (slot, dim) in used {
                texture_binding(&mut source, &mut textures, module.stage(), slot, dim);
            }
            emit_float_reader(&mut source, module);
            super::instructions::emit_subroutines(&mut source, module, &textures)?;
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
        super::sampling::declare(&mut source, &textures);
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
        let input_start = source.len();
        writeln!(
            source,
            "@vertex fn vertex_main({stage_inputs})->Interpolants {{"
        )
        .unwrap();
        let vertex_inputs = input_start..source.len();
        source.push_str("var out:Interpolants;\n");
        if let Some(vs) = vs {
            declare_locals(&mut source, vs);
            source.push_str(&vertex_regs);
            emit_code(&mut source, vs, &textures, false)?;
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
            if can_blend {
                "skinned.clip".into()
            } else if vs.is_none() {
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
            if can_blend {
                let next_pos = get_vertex((0, 1)).unwrap_or_else(|| pos.clone());
                let next_norm = get_vertex((3, 1)).unwrap_or_else(|| normal.clone());
                let weights = get_vertex((1, 0)).unwrap_or_else(|| "vec4f(0)".into());
                let index =
                    get_vertex((2, 0)).map_or_else(
                        || "vec4u(0)".into(),
                        |v| {
                            if layout.attributes().iter().any(|f| {
                                f.usage == 2 && f.usage_index == 0 && f.format == F::D3dColor
                            }) {
                                format!("vec4u(round(({v}).bgra*255.))")
                            } else {
                                format!("vec4u({v})")
                            }
                        },
                    );
                writeln!(source,"let skinned=blend_vertex({pos},({normal}).xyz,{next_pos},({next_norm}).xyz,{weights},{index});let eye=skinned.eye.xyz;let normal=skinned.normal;").unwrap();
            } else {
                writeln!(source,"let eye=(ff.world_view*{pos}).xyz; let normal=(ff.normal_view*vec4f(({normal}).xyz,0.)).xyz;").unwrap();
            }
            writeln!(source, "let lit=light_at(eye,normal,{diffuse},{spec});").unwrap();
        }
        writeln!(
            source,
            "let clip={pos}; out.position=clip+vec4f(clip.w/vp.rect.z,-clip.w/vp.rect.w,0.,0.);"
        )
        .unwrap();
        if can_blend {
            source.push_str("out.clip=skinned.world;\n");
        } else if fixed_space {
            writeln!(source, "out.clip=ff.world*{};", attr_by_semantic[&(0, 0)]).unwrap();
        } else {
            source.push_str("out.clip=clip;\n");
        }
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
            writeln!(source, "var screen_size={size};").unwrap();
            if fixed_space {
                source.push_str("if ff.point_scale.x!=0. { let dist=length(eye); let attenuation=dot(ff.point_scale.yzw,vec3f(1.,dist,dist*dist)); screen_size*=vp.rect.w*inverseSqrt(max(attenuation,1e-30)); }\n");
            }
            source.push_str("let extent=clamp(screen_size,point_raster.y,point_raster.z);\nlet uv=array<vec2f,6>(vec2f(0,0),vec2f(1,0),vec2f(0,1),vec2f(0,1),vec2f(1,0),vec2f(1,1))[corner%6u];\nlet delta=(uv*2.-1.)*vec2f(1,-1)*extent*clip.w/vp.rect.zw; out.position+=vec4f(delta,0,0);\n");
            if fixed_space {
                source.push_str("out.clip+=ff.clip_axes[0]*delta.x+ff.clip_axes[1]*delta.y;\n");
            } else {
                source.push_str("out.clip+=vec4f(delta,0,0);\n");
            }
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
        let color_mask = match ps {
            Some(ps) if ps.profile.major >= 2 => ps
                .code
                .iter()
                .filter_map(|i| i.output)
                .filter(|w| w.reg.0 == 8)
                .fold(0, |mask, w| mask | (1 << w.reg.1)),
            _ => 1,
        };
        let depth = !ignore_shader_depth && ps.is_some_and(ShaderModule::writes_depth);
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
        } else if color_mask == 0 {
            // A detached depth-only shader can still discard pixels and participate in queries.
            source.push_str("@builtin(sample_mask) mask:u32,\n")
        }
        source.push_str("}\n@fragment fn pixel_main(input:Interpolants,@builtin(front_facing) face:bool)->Fragment {\nvar out:Fragment;\n");
        if color_mask == 0 && !(depth || raster_depth) {
            source.push_str("out.mask=0xffffffffu;\n");
        }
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
            emit_code(&mut source, ps, &textures, depth)?;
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
            super::fixed::shade(&mut source, stages, fixed_uvs, &textures)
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
            writes: ps.map(|m| m.pixel_flow.colors.clone()).unwrap_or_default(),
            depth: depth || raster_depth,
            points: points.is_some(),
            vertex_inputs,
            varying_count: locations.iter().max().map_or(0, |j| j + 1),
            flat_varyings: vary
                .iter()
                .zip(locations)
                .filter(|(v, _)| flat_colors && v.binding.usage == 10)
                .fold(0, |mask, (_, j)| mask | (1u16 << j)),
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

mod polygon;
