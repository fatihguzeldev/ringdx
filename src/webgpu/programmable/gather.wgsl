// Dimensions: word count, row width, element width (zero for a repeat), fan.
@group(0) @binding(0) var<storage, read> source: array<u32>;
@group(0) @binding(1) var<storage, read_write> output_words: array<u32>;
@group(0) @binding(2) var<uniform> params: array<vec4u, 3>;

@compute @workgroup_size(64)
fn gather(@builtin(global_invocation_id) id: vec3u) {
    let dims = params[0];
    let i = id.x + id.y * dims.y;
    if (i >= dims.x) { return; }
    let p = params[1];
    if (dims.z == 0u) {
        let record = (i / p.z) / p.w;
        output_words[i] = source[p.x + p.y * record + (i % p.z)];
        return;
    }
    // As on the host path, fans start at the advancing rim (provoking vertex).
    var ordinal = i;
    if (dims.w != 0u) {
        ordinal = select(i / 3u + i % 3u + 1u, 0u, i % 3u == 2u);
    }
    let at = p.x + ordinal;
    let word = source[(at * dims.z) >> 2u];
    let index = select(word, (word >> ((at & 1u) * 16u)) & 65535u, dims.z == 2u);
    // Only the declared vertex range has been validated on the host.
    output_words[i] = select(p.y, index, index >= p.y && index < p.z) + p.w;
}

@group(0) @binding(3) var<storage, read> auxiliary: array<u32>;

fn control(at: u32, format: u32) -> vec4f {
    var v = vec4f(0., 0., 0., 1.);
    if format < 4u {
        for (var c = 0u; c <= format; c++) { v[c] = bitcast<f32>(source[at+c]); }
    } else if format == 4u { v = unpack4x8unorm(source[at]).bgra; }
    else if format == 5u { v = unpack4x8unorm(source[at]) * 255.; }
    else {
        let n = select(2u, 4u, format == 7u);
        for (var c = 0u; c < n; c++) {
            v[c] = f32(extractBits(bitcast<i32>(source[at+c/2u]), 16u*(c%2u), 16u));
        }
    }
    return v;
}

@compute @workgroup_size(64)
fn patch_field(@builtin(global_invocation_id) id: vec3u) {
    let i = id.x + id.y * params[0].y;
    if i >= params[0].x { return; }
    let src = params[1];
    let dst = params[2];
    var result = vec4f(0.);
    var dv = vec3f(0.);
    for (var j = 0u; j < dst.z; j++) {
        let pos = (i*dst.z+j)*4u;
        let term = vec4u(auxiliary[pos],auxiliary[pos+1u],auxiliary[pos+2u],auxiliary[pos+3u]);
        let v = control(src.x + term.x*src.y, src.z);
        let coeff = bitcast<vec3f>(term.yzw);
        result += v * coeff[select(min(src.w,2u),1u,src.w==3u)];
        dv += v.xyz * coeff.z;
    }
    if src.w == 3u { result = vec4f(cross(result.xyz, dv),1.); }
    let out_at = dst.x + i*dst.y;
    let format = select(2u, src.z, src.w == 0u);
    if format < 4u {
        for (var c = 0u; c <= format; c++) { output_words[out_at+c] = bitcast<u32>(result[c]); }
    } else if format == 4u { output_words[out_at] = pack4x8unorm(result.bgra); }
    else if format == 5u { output_words[out_at] = pack4x8unorm(result/255.); }
    else {
        let lanes = vec4u(vec4i(round(clamp(result,vec4f(-32768.),vec4f(32767.))))) & vec4u(65535u);
        output_words[out_at] = lanes.x | (lanes.y << 16u);
        if format == 7u { output_words[out_at+1u] = lanes.z | (lanes.w << 16u); }
    }
}

// Half-precision vertex fetch does not imply shader half unpack support.
fn widen(bits: u32) -> u32 {
    let sign = (bits & 0x8000u) << 16u;
    let frac = bits & 0x3ffu;
    let exp = (bits >> 10u) & 31u;
    if exp == 0u { return sign | bitcast<u32>(f32(frac) * 0x1p-24); }
    return sign | (select(exp + 112u, 255u, exp == 31u) << 23u) | (frac << 13u);
}

// Gather a declaration field into the polygon shader's vec4u table.
// The face table references ordinals, independent of sparse guest indices.
@compute @workgroup_size(64)
fn fetch_field(@builtin(global_invocation_id) id: vec3u) {
    let dims = params[0];
    let i = id.x + id.y * dims.y;
    if i >= dims.x { return; }
    let field = params[1];
    let elements = params[2];
    var index = elements.x + i;
    if dims.z != 0u {
        let byte = elements.y + index*dims.z;
        let word = auxiliary[byte/4u];
        index = select(word, (word >> (8u*(byte%4u))) & 65535u, dims.z == 2u) + elements.z;
    }
    let src = field.x + index*field.y;
    let dst = (field.w + i)*4u;
    if dims.w != 0u {
        if field.z == 1u { output_words[dst+3u] = bitcast<u32>(1.); }
        for (var j = 0u; j < field.z; j++) {
            let pair = source[src+j];
            output_words[dst+2u*j] = widen(pair);
            output_words[dst+2u*j+1u] = widen(pair >> 16u);
        }
    } else {
        for (var j = 0u; j < field.z; j++) { output_words[dst+j] = source[src+j]; }
    }
}
