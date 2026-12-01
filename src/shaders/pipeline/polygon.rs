use super::{F, PipelineShader};
use std::fmt::Write as _;

impl PipelineShader {
    pub fn polygon_source(&self, wireframe: bool) -> Option<String> {
        if self.points {
            return None;
        }
        let mut source = String::with_capacity(self.source.len() + 3000);
        source.push_str(&self.source[..self.vertex_inputs.start]);
        source.push_str("@group(2) @binding(0) var<storage,read> records:array<vec4u>;\nfn short2(word:u32)->vec2i { return vec2i(bitcast<i32>(word<<16u)>>16u,bitcast<i32>(word)>>16u); }\nfn shade(index:u32,instance:u32)->Interpolants {\n");
        for (j, slot) in self.inputs.iter().enumerate() {
            let fetch = fetched(slot.field.format).replace("raw", &format!("raw{j}"));
            writeln!(source, "let field{j}=records[{}];let raw{j}=records[field{j}.x + select(index,instance,field{j}.y!=0u)*field{j}.z];let a{j}={fetch};", j+1)
                .unwrap();
        }
        source.push_str(&self.source[self.vertex_inputs.end..]);
        writeln!(
            source,
            "const wireframe={wireframe};const face_table={}u;",
            1 + self.inputs.len()
        )
        .unwrap();
        source.push_str("fn edge_at(a:Interpolants,b:Interpolants,t:f32)->Interpolants {var v=a;v.position=mix(a.position,b.position,t);v.clip=mix(a.clip,b.clip,t);v.fog=mix(a.fog,b.fog,t);\n");
        for j in 0..self.varying_count {
            writeln!(source, "v.v{j}=mix(a.v{j},b.v{j},t);").unwrap();
        }
        source.push_str("return v;}\n");
        source.push_str(include_str!("polygon.wgsl"));
        for j in 0..u16::BITS {
            if self.flat_varyings & (1 << j) != 0 {
                writeln!(source, "out.v{j}=a.v{j};").unwrap();
            }
        }
        source.push_str("return out;\n}\n");
        Some(source)
    }
}

// Recreate WebGPU vertex fetch types. The existing guest vertex program then applies its
// usual D3D swizzles and declaration conversions, identically to the solid pipeline.
fn fetched(format: F) -> &'static str {
    match format {
        F::Float1 => "bitcast<f32>(raw.x)",
        F::Float2 => "bitcast<vec2f>(raw.xy)",
        F::Float3 => "bitcast<vec3f>(raw.xyz)",
        F::Float4 => "bitcast<vec4f>(raw)",
        F::D3dColor | F::Ubyte4N => "unpack4x8unorm(raw.x)",
        F::Ubyte4 => "(vec4u(raw.x)>>vec4u(0,8,16,24))&vec4u(255)",
        F::Short2 => "short2(raw.x)",
        F::Short4 => "vec4i(short2(raw.x),short2(raw.y))",
        F::Short2N => "unpack2x16snorm(raw.x)",
        F::Short4N => "vec4f(unpack2x16snorm(raw.x),unpack2x16snorm(raw.y))",
        F::Ushort2N => "unpack2x16unorm(raw.x)",
        F::Ushort4N => "vec4f(unpack2x16unorm(raw.x),unpack2x16unorm(raw.y))",
        F::Udec3 | F::Dec3N => "raw.x",
        F::Float16Two => "unpack2x16float(raw.x)",
        F::Float16Four => "vec4f(unpack2x16float(raw.x),unpack2x16float(raw.y))",
    }
}
