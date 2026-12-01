use super::SamplerDimension;

const ID: [[f32; 4]; 4] = [
    [1., 0., 0., 0.],
    [0., 1., 0., 0.],
    [0., 0., 1., 0.],
    [0., 0., 0., 1.],
];

/// A light in eye space. Position.w holds its D3DLIGHTTYPE, direction.w the range.
/// Cone contains cos(theta/2), cos(phi/2), and falloff.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
#[cfg_attr(target_arch = "wasm32", derive(bytemuck::Pod, bytemuck::Zeroable))]
pub struct FixedLight {
    pub position: [f32; 4],
    pub direction: [f32; 4],
    pub diffuse: [f32; 4],
    pub ambient: [f32; 4],
    pub specular: [f32; 4],
    pub attenuation: [f32; 4],
    pub cone: [f32; 4],
}
/// Changes to this snapshot never change the shader variant.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug)]
#[cfg_attr(target_arch = "wasm32", derive(bytemuck::Pod, bytemuck::Zeroable))]
pub struct FixedUniforms {
    pub world_view_projection: [[f32; 4]; 4],
    pub world_view: [[f32; 4]; 4],
    pub normal_view: [[f32; 4]; 4],
    pub texture_matrices: [[[f32; 4]; 4]; 8],
    pub clip_planes: [[f32; 4]; 6],
    pub lights: [FixedLight; 8],
    pub material_diffuse: [f32; 4],
    pub material_ambient: [f32; 4],
    pub material_specular: [f32; 4],
    pub material_emissive: [f32; 4],
    pub scene_ambient: [f32; 4],
    pub texture_factor: [f32; 4],
    pub fog_color: [f32; 4],
    /// start, end, density, material power
    pub fog_params: [f32; 4],
    /// enabled light count, lighting flags, vertex fog mode, table fog mode.
    /// Flags use bit 0 lighting, 1 specular, 2 normalize, 3 local viewer, 4 range fog.
    pub modes: [u32; 4],
    /// color material sources in diffuse, ambient, specular, emissive order (0 material, 1 color0, 2 color1).
    pub material_sources: [u32; 4],
    /// User clip mask, alpha comparison (0 disables), alpha reference, reserved.
    pub raster: [u32; 4],
    /// Monochrome convolution samplers, kernel width, kernel height, reserved.
    pub mono: [u32; 4],
    /// Per-stage factors, D3DTSS_BUMPENVMAT00/01/10/11, and luminance scale/offset.
    pub stage_constants: [[f32; 4]; 8],
    pub bump_matrix: [[f32; 4]; 8],
    pub bump_luminance: [[f32; 4]; 8],
    pub depth_bias: [f32; 4],
    pub world: [[f32; 4]; 4],
    /// World displacement for unit clip-space X/Y offsets of an expanded point.
    pub clip_axes: [[f32; 4]; 2],
    pub point_scale: [f32; 4],
    pub view: [[f32; 4]; 4],
    pub projection: [[f32; 4]; 4],
    /// D3DVERTEXBLENDFLAGS, indexed enable, tween factor bits, reserved.
    pub vertex_blend: [u32; 4],
}
impl Default for FixedUniforms {
    fn default() -> Self {
        Self {
            world_view_projection: ID,
            world_view: ID,
            normal_view: ID,
            texture_matrices: [ID; 8],
            clip_planes: [[0.; 4]; 6],
            lights: [FixedLight::default(); 8],
            material_diffuse: [1.; 4],
            material_ambient: [1.; 4],
            material_specular: [0.; 4],
            material_emissive: [0.; 4],
            scene_ambient: [0.; 4],
            texture_factor: [1.; 4],
            fog_color: [0.; 4],
            fog_params: [0., 1., 1., 0.],
            modes: [0; 4],
            material_sources: [0; 4],
            raster: [0; 4],
            mono: [0; 4],
            stage_constants: [[0.; 4]; 8],
            bump_matrix: [[0.; 4]; 8],
            bump_luminance: [[0.; 4]; 8],
            depth_bias: [0.; 4],
            world: ID,
            clip_axes: [ID[0], ID[1]],
            point_scale: [0., 1., 0., 0.],
            view: ID,
            projection: ID,
            vertex_blend: [0; 4],
        }
    }
}
/// Only structural state belongs in the pipeline cache key. Operations pack
/// D3DTOP in the low byte and ARG1, ARG2, ARG0 in the next three bytes.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Default)]
pub struct FixedStage {
    pub rgb: u32,
    pub alpha: u32,
    pub write_temp: bool,
    pub coordinates: u32,
    pub transform: u16,
    pub texture: Option<SamplerDimension>,
}

pub(super) fn shade(
    source: &mut String,
    stages: &[FixedStage; 8],
    uvs: [Option<usize>; 8],
    textures: &[super::TextureSlot],
) {
    use std::fmt::Write as _;
    source.push_str("var current=input.v0;var tmp=vec4f(0);var delta=vec2f(0);var lum=1.;\n");
    for (slot, stage) in stages.iter().take_while(|s| s.rgb & 255 > 1).enumerate() {
        source.push_str("{\n");
        if let Some(dim) = stage.texture {
            let j = uvs[slot].unwrap();
            writeln!(source, "var coord=input.v{j};").unwrap();
            if stage.transform & 256 != 0 {
                let lane = ["x", "y", "z", "w"][usize::from(stage.transform & 7) - 1];
                writeln!(source, "coord/=coord.{lane};").unwrap();
            }
            let swizzle = if dim == SamplerDimension::D2 {
                "xy"
            } else {
                "xyz"
            };
            let input = textures
                .iter()
                .find(|t| t.stage == super::ShaderStage::Pixel && usize::from(t.register) == slot)
                .unwrap();
            let sample = super::sampling::read(
                input,
                &format!("coord.{swizzle}"),
                super::sampling::Lod::Implicit,
            );
            writeln!(
                source,
                "coord.x+=delta.x;coord.y+=delta.y;let raw={sample};"
            )
            .unwrap();
        } else {
            source.push_str("let raw=vec4f(1);\n")
        }
        source.push_str("let sampled=vec4f(raw.rgb*lum,raw.a);lum=1.;delta=vec2f(0);\n");
        if matches!(stage.rgb & 255, 22 | 23) {
            writeln!(source,"let m=ff.bump_matrix[{slot}]; let bump=sampled.rg*2.-1.; delta=vec2f(dot(bump,m.xz),dot(bump,m.yw));").unwrap();
            if stage.rgb & 255 == 23 {
                writeln!(source,"lum=clamp(sampled.b*ff.bump_luminance[{slot}].x+ff.bump_luminance[{slot}].y,0.,1.);").unwrap()
            }
        } else {
            let prior = slot.checked_sub(1).map(|i| stages[i]).unwrap_or_default();
            let prev = match (prior.rgb & 255 == 17, prior.alpha & 255 == 17) {
                (true, true) => "current*sampled",
                (true, false) => "vec4f(current.rgb*sampled.rgb,current.a)",
                (false, true) => "vec4f(current.rgb,current.a*sampled.a)",
                (false, false) => "current",
            };
            writeln!(source,"let arg=StageColors(input.v0,{prev},sampled,input.v1,tmp,ff.stage_constants[{slot}]);\n{}=clamp(vec4f(texture_op({}u,arg).rgb,texture_op({}u,arg).a),vec4f(0),vec4f(1));",if stage.write_temp{"tmp"}else{"current"},stage.rgb,stage.alpha).unwrap();
        }
        source.push_str("}\n");
    }
    source.push_str(
        "out.c0=vec4f(current.rgb+select(vec3f(0),input.v1.rgb,(ff.modes.y&2u)!=0u),current.a);\n",
    );
}
