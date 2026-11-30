use super::TextureDimension;
use std::fmt::Write;

/// Structural texture-stage state. Colors, texture matrices and bump parameters are uniforms.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct CombinerStage {
    pub color_op: u8,
    pub alpha_op: u8,
    pub color_args: [u8; 3],
    pub alpha_args: [u8; 3],
    pub temp: bool,
    pub coord: u8,
    pub transform: u16,
    pub texture: Option<TextureDimension>,
}

impl CombinerStage {
    pub fn native(slot: usize) -> Self {
        Self {
            color_op: if slot == 0 { 4 } else { 1 },
            alpha_op: if slot == 0 { 2 } else { 1 },
            color_args: [1, 2, 1],
            alpha_args: [1, 2, 1],
            coord: slot as u8,
            ..Self::default()
        }
    }
}

pub(super) fn emit(
    stages: &[CombinerStage; 8],
    uvs: &[Option<usize>; 8],
    specular: Option<usize>,
    wgsl: &mut String,
) {
    let specular = specular.map_or_else(|| "vec4f(0)".into(), |n| format!("input.varying{n}"));
    wgsl.push_str("    var current = input.varying0;\n    var temporary = vec4f(0);\n    var bump_offset = vec2f(0);\n    var luminance = 1.0;\n");
    for (slot, stage) in stages
        .iter()
        .enumerate()
        .take_while(|(_, s)| s.color_op > 1)
    {
        wgsl.push_str("    {\n");
        if let Some(dimension) = stage.texture {
            let uv = uvs[slot].expect("fixed sampler has a coordinate");
            writeln!(wgsl, "        var coords = input.varying{uv};").unwrap();
            if stage.transform != 0 {
                let start = 16 + 4 * slot;
                writeln!(wgsl,"        coords = mat4x4f(pixel_constants.f[{start}],pixel_constants.f[{}],pixel_constants.f[{}],pixel_constants.f[{}]) * coords;",start+1,start+2,start+3).unwrap();
                if stage.transform & 256 != 0 {
                    let q = ["x", "y", "z", "w"][usize::from(stage.transform & 7) - 1];
                    writeln!(wgsl, "        coords = coords / coords.{q};").unwrap();
                }
            }
            let sample = match dimension {
                TextureDimension::D2 => format!(
                    "sample_mono(ps_texture{slot}, coords.xy + bump_offset, textureSample(ps_texture{slot}, ps_sampler{slot}, coords.xy + bump_offset), {slot}u)"
                ),
                _ => format!(
                    "textureSample(ps_texture{slot}, ps_sampler{slot}, coords.xyz + vec3f(bump_offset,0))"
                ),
            };
            writeln!(
                wgsl,
                "        let texel = sampled_color({sample}, (ps_opaque_samplers & {}u) != 0u);",
                1u32 << slot
            )
            .unwrap();
        } else {
            wgsl.push_str("        let texel = vec4f(1);\n");
        }
        wgsl.push_str("        let sampled = vec4f(texel.rgb*luminance,texel.a);\n        bump_offset = vec2f(0);\n        luminance = 1.0;\n");
        if matches!(stage.color_op, 22 | 23) {
            writeln!(wgsl,"        let bump = pixel_constants.bump[{slot}];\n        let delta = sampled.rg*2.0-1.0;\n        bump_offset = vec2f(dot(delta,bump[0].xy),dot(delta,bump[0].zw));").unwrap();
            if stage.color_op == 23 {
                wgsl.push_str(
                    "        luminance = clamp(sampled.b*bump[1].x + bump[1].y,0.0,1.0);\n",
                );
            }
        } else {
            let current = if slot > 0 && stages[slot - 1].color_op == 17 {
                "current * sampled"
            } else {
                "current"
            };
            writeln!(wgsl,"        let inputs=CombinerInputs(input.varying0,{current},sampled,{specular},temporary,pixel_constants.f[{}],pixel_constants.f[0]);",1+slot).unwrap();
            let args = |a: [u8; 3]| format!("vec3u({},{},{})", a[0], a[1], a[2]);
            writeln!(wgsl,"        let rgb=combine({}u,{},inputs).rgb;\n        let alpha=combine({}u,{},inputs).a;\n        {}=clamp(vec4f(rgb,alpha),vec4f(0),vec4f(1));",stage.color_op,args(stage.color_args),stage.alpha_op,args(stage.alpha_args),if stage.temp {"temporary"}else{"current"}).unwrap();
        }
        wgsl.push_str("    }\n");
    }
}
