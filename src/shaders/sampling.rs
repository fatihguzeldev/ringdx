use super::{SamplerDimension, ShaderStage, TextureSlot, pipeline::stage_id};
use std::fmt::Write;

pub(super) enum Lod<'a> {
    Implicit,
    Bias(&'a str),
    Level(&'a str),
    Grad(&'a str, &'a str, &'a str),
}

fn dimension(dim: SamplerDimension) -> &'static str {
    match dim {
        SamplerDimension::D2 => "flat",
        SamplerDimension::Volume => "volume",
        SamplerDimension::Cube => "cube",
    }
}

pub(super) fn read(slot: &TextureSlot, uv: &str, lod: Lod<'_>) -> String {
    let prefix = stage_id(slot.stage);
    let index = slot.binding / 2;
    let reg = slot.register;
    let tex = format!("{prefix}t{reg}");
    let smp = format!("{prefix}s{reg}");
    if slot.dimension == SamplerDimension::Cube {
        // Keep implicit cube derivatives native. Some Metal backends lower a
        // cube gradient to gradient2d even in an unused arm of a shared helper.
        let bias = format!("bitcast<f32>(sampling[{index}].args.x)");
        return match lod {
            Lod::Implicit => format!("textureSampleBias({tex},{smp},{uv},{bias})"),
            Lod::Bias(b) => format!("textureSampleBias({tex},{smp},{uv},({b})+{bias})"),
            Lod::Level(l) => format!("textureSampleLevel({tex},{smp},{uv},({l})+{bias})"),
            Lod::Grad(dx, dy, b) => {
                let scale = format!("exp2(clamp(({b})+{bias},-32.,32.))");
                format!("textureSampleGrad({tex},{smp},{uv},({dx})*{scale},({dy})*{scale})")
            }
        };
    }
    let dim = dimension(slot.dimension);
    let vector = if slot.dimension == SamplerDimension::D2 {
        "vec2f"
    } else {
        "vec3f"
    };
    let (dx, dy, bias, level) = match lod {
        Lod::Level(l) => (format!("{vector}(0)"), format!("{vector}(0)"), l, "true"),
        Lod::Grad(x, y, b) => (x.to_owned(), y.to_owned(), b, "false"),
        Lod::Implicit | Lod::Bias(_) => (
            format!("dpdx({uv})"),
            format!("dpdy({uv})"),
            if let Lod::Bias(b) = lod { b } else { "0." },
            "false",
        ),
    };
    let result = format!("read_{dim}({tex},{smp},{uv},{dx},{dy},{bias},{level},sampling[{index}])");
    if slot.stage == ShaderStage::Pixel && slot.dimension == SamplerDimension::D2 {
        format!("filter_mono({result},{tex},{uv},{reg}u)")
    } else {
        result
    }
}

pub(super) fn declare(out: &mut String, slots: &[TextureSlot]) {
    if slots.is_empty() {
        return;
    }
    writeln!(out,"struct SamplingParams {{ address:vec4u, args:vec4u }}\n@group(1) @binding(40) var<uniform> sampling:array<SamplingParams,{}>;",slots.len()).unwrap();
    if slots.iter().any(|s| s.dimension != SamplerDimension::Cube) {
        out.push_str(include_str!("sample_address.wgsl"));
    }
    for dim in [SamplerDimension::D2, SamplerDimension::Volume] {
        if !slots.iter().any(|s| s.dimension == dim) {
            continue;
        }
        let volume = dim == SamplerDimension::Volume;
        // Metal backends that lower 3D gradients as gradient2d cannot compile
        // this overload. Use the same footprint as border sampling for volumes.
        let gradient = if volume {
            ""
        } else {
            "if native_filter {let scale=exp2(clamp(b,-32.,32.));return textureSampleGrad(t,s,uv,dx*sign_vec*scale,dy*sign_vec*scale);}"
        };
        let body=include_str!("sample_cartesian.wgsl")
            .replace("NATIVE_GRADIENT",gradient)
            .replace("KIND",dimension(dim)).replace("DIM",if volume {"3d"} else {"2d"})
            .replace("VECD",if volume {"vec3"} else {"vec2"})
            .replace("AXES", if volume {"xyz"} else {"xy"})
            .replace("TAPS",if volume {"8u"} else {"4u"})
            .replace("CORNER",if volume {"vec3u(i&1u,(i>>1u)&1u,i>>2u)"} else {"vec2u(i&1u,i>>1u)"})
            .replace("ADDRESS", if volume {"vec3i(address_texel(p.x,n.x,a.x),address_texel(p.y,n.y,a.y),address_texel(p.z,n.z,a.z))"} else {"vec2i(address_texel(p.x,n.x,a.x),address_texel(p.y,n.y,a.y))"})
            .replace("WEIGHT", if volume {"w.x*w.y*w.z"} else {"w.x*w.y"});
        out.push_str(&body);
    }
}
