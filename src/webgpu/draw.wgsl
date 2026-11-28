struct StageParams {
    operation: vec4u,
    color_args: vec4u,
    alpha_args: vec4u,
    addressing: vec4u,
    constant_color: vec4f,
    border_color: vec4f,
    bump_matrix: vec4f,
    bump_luminance: vec4f,
}

struct DrawParams {
    flags: vec4u,
    alpha: vec4u,
    fog_color: vec4f,
    texture_factor: vec4f,
    stages: array<StageParams, 8>,
}

@group(0) @binding(0) var<uniform> draw: DrawParams;
@group(0) @binding(1) var stage_texture0: texture_2d<f32>;
@group(0) @binding(2) var stage_texture1: texture_2d<f32>;
@group(0) @binding(3) var stage_texture2: texture_2d<f32>;
@group(0) @binding(4) var stage_texture3: texture_2d<f32>;
@group(0) @binding(5) var stage_texture4: texture_2d<f32>;
@group(0) @binding(6) var stage_texture5: texture_2d<f32>;
@group(0) @binding(7) var stage_texture6: texture_2d<f32>;
@group(0) @binding(8) var stage_texture7: texture_2d<f32>;
@group(0) @binding(9) var stage_sampler0: sampler;
@group(0) @binding(10) var stage_sampler1: sampler;
@group(0) @binding(11) var stage_sampler2: sampler;
@group(0) @binding(12) var stage_sampler3: sampler;
@group(0) @binding(13) var stage_sampler4: sampler;
@group(0) @binding(14) var stage_sampler5: sampler;
@group(0) @binding(15) var stage_sampler6: sampler;
@group(0) @binding(16) var stage_sampler7: sampler;
@group(0) @binding(17) var stage_palettes: texture_2d<f32>;
@group(0) @binding(18) var previous_target: texture_2d<f32>;

struct LegacyVertex {
    @location(0) position: vec4f,
    @location(1) diffuse: vec4f,
    @location(2) specular: vec4f,
    @location(3) uv0: vec4f,
    @location(4) uv1: vec4f,
    @location(5) uv2: vec4f,
    @location(6) uv3: vec4f,
    @location(7) uv4: vec4f,
    @location(8) uv5: vec4f,
    @location(9) uv6: vec4f,
    @location(10) uv7: vec4f,
    @location(11) fog: f32,
}

struct LegacyVaryings {
    @builtin(position) position: vec4f,
    @location(0) diffuse: vec4f,
    @location(1) specular: vec4f,
    @location(2) uv0: vec4f,
    @location(3) uv1: vec4f,
    @location(4) uv2: vec4f,
    @location(5) uv3: vec4f,
    @location(6) uv4: vec4f,
    @location(7) uv5: vec4f,
    @location(8) uv6: vec4f,
    @location(9) uv7: vec4f,
    @location(10) fog: f32,
}

@vertex fn legacy_vertex(input: LegacyVertex) -> LegacyVaryings {
    return LegacyVaryings(input.position, input.diffuse, input.specular,
        input.uv0, input.uv1, input.uv2, input.uv3,
        input.uv4, input.uv5, input.uv6, input.uv7, input.fog);
}

fn stage_size(stage: u32, level: i32) -> vec2i {
    switch stage {
        case 0u: { return vec2i(textureDimensions(stage_texture0, level)); }
        case 1u: { return vec2i(textureDimensions(stage_texture1, level)); }
        case 2u: { return vec2i(textureDimensions(stage_texture2, level)); }
        case 3u: { return vec2i(textureDimensions(stage_texture3, level)); }
        case 4u: { return vec2i(textureDimensions(stage_texture4, level)); }
        case 5u: { return vec2i(textureDimensions(stage_texture5, level)); }
        case 6u: { return vec2i(textureDimensions(stage_texture6, level)); }
        default: { return vec2i(textureDimensions(stage_texture7, level)); }
    }
}

fn stage_levels(stage: u32) -> i32 {
    switch stage {
        case 0u: { return i32(textureNumLevels(stage_texture0)); }
        case 1u: { return i32(textureNumLevels(stage_texture1)); }
        case 2u: { return i32(textureNumLevels(stage_texture2)); }
        case 3u: { return i32(textureNumLevels(stage_texture3)); }
        case 4u: { return i32(textureNumLevels(stage_texture4)); }
        case 5u: { return i32(textureNumLevels(stage_texture5)); }
        case 6u: { return i32(textureNumLevels(stage_texture6)); }
        default: { return i32(textureNumLevels(stage_texture7)); }
    }
}

fn load_stage_texel(stage: u32, p: vec2i, level: i32) -> vec4f {
    switch stage {
        case 0u: { return textureLoad(stage_texture0, p, level); }
        case 1u: { return textureLoad(stage_texture1, p, level); }
        case 2u: { return textureLoad(stage_texture2, p, level); }
        case 3u: { return textureLoad(stage_texture3, p, level); }
        case 4u: { return textureLoad(stage_texture4, p, level); }
        case 5u: { return textureLoad(stage_texture5, p, level); }
        case 6u: { return textureLoad(stage_texture6, p, level); }
        default: { return textureLoad(stage_texture7, p, level); }
    }
}

fn sample_native(stage: u32, uv: vec2f, grad_x: vec2f, grad_y: vec2f) -> vec4f {
    switch stage {
        case 0u: { return textureSampleGrad(stage_texture0, stage_sampler0, uv, grad_x, grad_y); }
        case 1u: { return textureSampleGrad(stage_texture1, stage_sampler1, uv, grad_x, grad_y); }
        case 2u: { return textureSampleGrad(stage_texture2, stage_sampler2, uv, grad_x, grad_y); }
        case 3u: { return textureSampleGrad(stage_texture3, stage_sampler3, uv, grad_x, grad_y); }
        case 4u: { return textureSampleGrad(stage_texture4, stage_sampler4, uv, grad_x, grad_y); }
        case 5u: { return textureSampleGrad(stage_texture5, stage_sampler5, uv, grad_x, grad_y); }
        case 6u: { return textureSampleGrad(stage_texture6, stage_sampler6, uv, grad_x, grad_y); }
        default: { return textureSampleGrad(stage_texture7, stage_sampler7, uv, grad_x, grad_y); }
    }
}

fn address_texel(index: i32, size: i32, mode: u32) -> i32 {
    switch mode {
        case 1u: { return (index % size + size) % size; }
        case 2u: {
            let period = size * 2;
            let offset = (index % period + period) % period;
            return min(offset, period - 1 - offset);
        }
        case 4u: { return select(-1, index, index >= 0 && index < size); }
        default: { return clamp(index, 0, size - 1); }
    }
}

fn load_addressed(stage: u32, p: vec2i, size: vec2i, level: i32, params: StageParams, format: u32) -> vec4f {
    let coord = vec2i(
        address_texel(p.x, size.x, params.addressing.x),
        address_texel(p.y, size.y, params.addressing.y));
    if (any(coord < vec2i(0))) { return params.border_color; }
    let color = load_stage_texel(stage, coord, level);
    if (format == indexed8) {
        return textureLoad(stage_palettes, vec2i(i32(round(color.r * 255)), i32(stage)), 0);
    }
    return fixed_alpha(color, format);
}

fn sample_addressed(
    stage: u32, uv: vec2f, level: i32, within_level: u32, params: StageParams, format: u32,
) -> vec4f {
    let size = stage_size(stage, level);
    let texel = uv * vec2f(size);
    if (within_level == 2u) {
        let offset = texel - 0.5;
        let lo = vec2i(floor(offset));
        let f = fract(offset);
        let a = load_addressed(stage, lo, size, level, params, format);
        let b = load_addressed(stage, lo + vec2i(1, 0), size, level, params, format);
        let c = load_addressed(stage, lo + vec2i(0, 1), size, level, params, format);
        let d = load_addressed(stage, lo + vec2i(1, 1), size, level, params, format);
        return mix(mix(a, b, f.x), mix(c, d, f.x), f.y);
    }
    return load_addressed(stage, vec2i(floor(texel)), size, level, params, format);
}

fn sample_legacy_texture(
    stage: u32, position: vec2f, grad_x: vec2f, grad_y: vec2f, params: StageParams,
) -> vec4f {
    if ((params.operation.w & 1u) == 0u) { return vec4f(1); }
    let format = params.operation.w >> 8u;
    let mode_u = params.addressing.x;
    let mode_v = params.addressing.y;
    let uv = vec2f(select(position.x, abs(position.x), mode_u == 5u),
                   select(position.y, abs(position.y), mode_v == 5u));
    if (format != indexed8 && mode_u != 4u && mode_v != 4u) {
        return fixed_alpha(sample_native(stage, uv, grad_x, grad_y), format);
    }

    let base_size = vec2f(stage_size(stage, 0));
    let major_axis = max(length(grad_x * base_size), length(grad_y * base_size));
    let within_level = select(params.addressing.z, params.alpha_args.w, major_axis > 1);
    let mip = params.addressing.w;
    if (mip <= 1u) {
        return sample_addressed(stage, uv, 0, within_level, params, format);
    }
    let maximum_level = stage_levels(stage) - 1;
    let lod = clamp(log2(max(1.0, major_axis)), 0, f32(maximum_level));
    if (mip == 2u) {
        return sample_addressed(stage, uv, i32(round(lod)), within_level, params, format);
    }
    let first = i32(floor(lod));
    let second = min(first + 1, maximum_level);
    let a = sample_addressed(stage, uv, first, within_level, params, format);
    let b = sample_addressed(stage, uv, second, within_level, params, format);
    return mix(a, b, fract(lod));
}

struct CombinerInputs {
    diffuse: vec4f,
    current: vec4f,
    texture_color: vec4f,
    specular: vec4f,
    temporary: vec4f,
    constant_color: vec4f,
}

fn argument(selector: u32, values: CombinerInputs) -> vec4f {
    var color = values.diffuse;
    switch (selector & 15u) {
        case 1u: { color = values.current; }
        case 2u: { color = values.texture_color; }
        case 3u: { color = draw.texture_factor; }
        case 4u: { color = values.specular; }
        case 5u: { color = values.temporary; }
        case 6u: { color = values.constant_color; }
        default: {}
    }
    if ((selector & 16u) != 0u) { color = 1 - color; }
    if ((selector & 32u) != 0u) { color = vec4f(color.a); }
    return color;
}

fn combine(op: u32, selectors: vec3u, values: CombinerInputs) -> vec4f {
    let a = argument(selectors.y, values);
    let b = argument(selectors.z, values);
    switch op {
        case 2u, 17u: { return a; }
        case 3u: { return b; }
        case 4u: { return a * b; }
        case 5u: { return a * b * 2; }
        case 6u: { return a * b * 4; }
        case 7u: { return a + b; }
        case 8u: { return a + b - 0.5; }
        case 9u: { return (a + b - 0.5) * 2; }
        case 10u: { return a - b; }
        case 11u: { return a + b * (1 - a); }
        case 12u: { return mix(b, a, values.diffuse.a); }
        case 13u: { return mix(b, a, values.texture_color.a); }
        case 14u: { return mix(b, a, draw.texture_factor.a); }
        case 15u: { return a + b * (1 - values.texture_color.a); }
        case 16u: { return mix(b, a, values.current.a); }
        case 18u: { return a + a.a * b; }
        case 19u: { return a * b + a.a; }
        case 20u: { return a + (1 - a.a) * b; }
        case 21u: { return (1 - a) * b + a.a; }
        case 24u: { return vec4f(dot(a.rgb * 2 - 1, b.rgb * 2 - 1)); }
        case 25u: { return argument(selectors.x, values) + a * b; }
        case 26u: { return mix(b, a, argument(selectors.x, values)); }
        default: { return values.current; }
    }
}

fn alpha_test(value: u32, reference: u32, comparison: u32) -> bool {
    switch comparison {
        case 1u: { return false; }
        case 2u: { return value < reference; }
        case 3u: { return value == reference; }
        case 4u: { return value <= reference; }
        case 5u: { return value > reference; }
        case 6u: { return value != reference; }
        case 7u: { return value >= reference; }
        default: { return true; }
    }
}

fn dither_offset(position: vec2f) -> f32 {
    let p = vec2u(position) & vec2u(3);
    let matrix = array<u32, 16>(0, 8, 2, 10, 12, 4, 14, 6, 3, 11, 1, 9, 15, 7, 13, 5);
    return (f32(matrix[p.y * 4 + p.x]) + 0.5) / 16 - 0.5;
}

fn legacy_blend_factor(code: u32, source: vec4f, destination: vec4f) -> vec4f {
    switch code {
        case 1u: { return vec4f(0); }
        case 3u: { return source; }
        case 4u: { return 1 - source; }
        case 5u: { return vec4f(source.a); }
        case 6u: { return vec4f(1 - source.a); }
        case 7u: { return vec4f(destination.a); }
        case 8u: { return vec4f(1 - destination.a); }
        case 9u: { return destination; }
        case 10u: { return 1 - destination; }
        case 11u: { return vec4f(vec3f(min(source.a, 1 - destination.a)), 1); }
        default: { return vec4f(1); }
    }
}

fn legacy_blend(source: vec4f, destination: vec4f) -> vec4f {
    let left = source * legacy_blend_factor(draw.alpha.y, source, destination);
    let right = destination * legacy_blend_factor(draw.alpha.z, source, destination);
    switch draw.alpha.w {
        case 2u: { return left - right; }
        case 3u: { return right - left; }
        case 4u: { return min(source, destination); }
        case 5u: { return max(source, destination); }
        default: { return left + right; }
    }
}

fn projected(coordinate: vec4f) -> vec2f {
    return coordinate.xy / select(1.0, coordinate.w, abs(coordinate.w) > 0.000001);
}

@fragment fn legacy_fragment(input: LegacyVaryings) -> @location(0) vec4f {
    let coordinates = array<vec2f, 8>(input.uv0.xy, input.uv1.xy, input.uv2.xy, input.uv3.xy,
                                    input.uv4.xy, input.uv5.xy, input.uv6.xy, input.uv7.xy);
    let gradient_x = array<vec2f, 8>(dpdx(input.uv0.xy), dpdx(input.uv1.xy), dpdx(input.uv2.xy),
        dpdx(input.uv3.xy), dpdx(input.uv4.xy), dpdx(input.uv5.xy), dpdx(input.uv6.xy), dpdx(input.uv7.xy));
    let gradient_y = array<vec2f, 8>(dpdy(input.uv0.xy), dpdy(input.uv1.xy), dpdy(input.uv2.xy),
        dpdy(input.uv3.xy), dpdy(input.uv4.xy), dpdy(input.uv5.xy), dpdy(input.uv6.xy), dpdy(input.uv7.xy));
    let pr = array<vec2f, 8>(projected(input.uv0), projected(input.uv1), projected(input.uv2), projected(input.uv3),
                             projected(input.uv4), projected(input.uv5), projected(input.uv6), projected(input.uv7));
    let pr_x = array<vec2f, 8>(dpdx(pr[0]), dpdx(pr[1]), dpdx(pr[2]), dpdx(pr[3]),
                                dpdx(pr[4]), dpdx(pr[5]), dpdx(pr[6]), dpdx(pr[7]));
    let pr_y = array<vec2f, 8>(dpdy(pr[0]), dpdy(pr[1]), dpdy(pr[2]), dpdy(pr[3]),
                                dpdy(pr[4]), dpdy(pr[5]), dpdy(pr[6]), dpdy(pr[7]));
    var color = input.diffuse;
    var temporary = vec4f(0);
    var bump_offset = vec2f(0);
    var bump_luminance = 1.0;
    var premodulate = false;
    for (var i = 0u; i < draw.flags.x; i += 1u) {
        let params = draw.stages[i];
        if (params.operation.y == 1u) { break; }
        let coordinates_index = min(params.operation.x, 7u);
        let project = (params.operation.w & 2u) != 0u;
        let uv = select(coordinates[coordinates_index], pr[coordinates_index], project) + bump_offset;
        let grad_x = select(gradient_x[coordinates_index], pr_x[coordinates_index], project);
        let grad_y = select(gradient_y[coordinates_index], pr_y[coordinates_index], project);
        var texel_color = sample_legacy_texture(i, uv, grad_x, grad_y, params);
        texel_color = vec4f(texel_color.rgb * bump_luminance, texel_color.a);
        bump_offset = vec2f(0);
        bump_luminance = 1.0;
        if (params.operation.y == 22u || params.operation.y == 23u) {
            let delta = texel_color.rg * 2 - 1;
            bump_offset = vec2f(dot(params.bump_matrix.xy, delta), dot(params.bump_matrix.zw, delta));
            if (params.operation.y == 23u) {
                bump_luminance = clamp(texel_color.b * params.bump_luminance.x + params.bump_luminance.y, 0, 1);
            }
            continue;
        }
        let current = select(color, color * texel_color, premodulate && (params.operation.w & 1u) != 0u);
        let values = CombinerInputs(input.diffuse, current, texel_color, input.specular,
                                    temporary, params.constant_color);
        let rgb = combine(params.operation.y, params.color_args.xyz, values).rgb;
        let alpha = combine(params.operation.z, params.alpha_args.xyz, values).a;
        let result = clamp(vec4f(rgb, alpha), vec4f(0), vec4f(1));
        premodulate = params.operation.y == 17u;
        if ((params.color_args.w & 15u) == 5u) {
            temporary = result;
        } else {
            color = result;
        }
    }
    if (!alpha_test(u32(round(clamp(color.a, 0, 1) * 255)), draw.alpha.x, draw.flags.w)) {
        discard;
    }
    if ((draw.flags.z & 2u) != 0u) { color = vec4f(color.rgb + input.specular.rgb, color.a); }
    if ((draw.flags.z & 1u) != 0u) {
        color = vec4f(mix(draw.fog_color.rgb, color.rgb, clamp(input.fog, 0, 1)), color.a);
    }
    let format = draw.flags.y;
    if (format == rgb555 || format == rgb565 || format == argb1555 || format == argb4444) {
        if ((draw.flags.z & 8u) != 0u) {
            let prior = textureLoad(previous_target, vec2i(input.position.xy), 0);
            let destination = fixed_alpha(raw_to_color(color_to_raw(prior, format), format), format);
            color = legacy_blend(color, destination);
        }
        if ((draw.flags.z & 4u) != 0u) {
            let amount = dither_offset(input.position.xy);
            let steps = select(vec3f(31, 63, 31), vec3f(15), format == argb4444);
            color = vec4f(color.rgb + amount / steps, color.a);
        }
        color = raw_to_color(color_to_raw(color, format), format);
    }
    return clamp(color, vec4f(0), vec4f(1));
}
