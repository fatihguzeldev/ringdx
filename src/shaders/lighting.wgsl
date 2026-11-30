struct VertexLight {
    diffuse: vec4f, ambient: vec4f, specular: vec4f,
    position_range: vec4f, direction_type: vec4f, attenuation: vec4f, cone: vec4f,
}
struct VertexLighting {
    world: mat4x4f, view:mat4x4f,normal_view:mat3x3f, normal_world: mat3x3f, eye: vec4f,
    diffuse: vec4f, ambient: vec4f, specular: vec4f, emissive: vec4f, scene_ambient: vec4f,
    power: vec4f, sources: vec4u, flags: vec4u, lights: array<VertexLight, 8>,
}
@group(0) @binding(66) var<uniform> lighting: VertexLighting;

fn unit(v: vec3f) -> vec3f {
    let len = length(v);
    return select(vec3f(0), v / max(len, 1e-30), len > 0);
}

fn light_material(base: vec4f, source: u32, c0: vec4f, c1: vec4f, colors: u32) -> vec4f {
    if (lighting.flags.y != 0u) {
        if (source == 1u && (colors & 1u) != 0u) { return c0; }
        if (source == 2u && (colors & 2u) != 0u) { return c1; }
    }
    return base;
}

struct LitColors { diffuse: vec4f, specular: vec4f, }
fn light_vertex(position: vec4f, source_normal: vec3f, c0: vec4f, c1: vec4f, colors: u32) -> LitColors {
    if (lighting.flags.x == 0u) { return LitColors(c0, c1); }
    let diffuse = light_material(lighting.diffuse, lighting.sources.x, c0, c1, colors);
    let specular = light_material(lighting.specular, lighting.sources.y, c0, c1, colors);
    let ambient = light_material(lighting.ambient, lighting.sources.z, c0, c1, colors);
    let emissive = light_material(lighting.emissive, lighting.sources.w, c0, c1, colors);
    let world = (lighting.world * position).xyz;
    let transformed = lighting.normal_world * source_normal;
    let normal = select(transformed, unit(transformed), lighting.flags.w != 0u);
    let view = select(vec3f(0,0,-1), unit(lighting.eye.xyz - world), lighting.flags.z != 0u);
    var color = emissive.rgb + ambient.rgb * lighting.scene_ambient.rgb;
    var highlight = vec3f(0);
    for (var i = 0u; i < 8u; i++) {
        let light = lighting.lights[i];
        let kind = light.direction_type.w;
        if (kind == 0) { break; }
        var direction = -unit(light.direction_type.xyz);
        var weight = 1.0;
        if (kind != 3) {
            let delta = light.position_range.xyz - world;
            let d = length(delta);
            let divisor = dot(light.attenuation.xyz, vec3f(1,d,d*d));
            if (d > light.position_range.w || divisor <= 0) { continue; }
            direction = unit(delta);
            weight = 1.0 / divisor;
            if (kind == 2) {
                let cos_angle = dot(-direction, unit(light.direction_type.xyz));
                if (cos_angle < light.cone.y) { continue; }
                if (cos_angle < light.cone.x) {
                    weight *= pow((cos_angle - light.cone.y) / (light.cone.x - light.cone.y), light.cone.z);
                }
            }
        }
        let l = max(0.0, dot(normal, direction));
        color += weight * (ambient.rgb * light.ambient.rgb + diffuse.rgb * light.diffuse.rgb * l);
        if (l > 0 && lighting.power.x > 0) {
            let h = max(0.0, dot(normal, unit(direction + view)));
            highlight += weight * light.specular.rgb * specular.rgb * pow(h, lighting.power.x);
        }
    }
    return LitColors(clamp(vec4f(color, diffuse.a), vec4f(0), vec4f(1)),
                     clamp(vec4f(highlight, c1.a), vec4f(0), vec4f(1)));
}
