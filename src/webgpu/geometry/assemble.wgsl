struct Params {
    draw: vec4<u32>,
    primitive: vec4<u32>,
    stream: vec4<u32>,
    index: vec4<u32>,
    copy: vec4<u32>,
    fields: array<vec4<u32>, 32>,
}

@group(0) @binding(0) var<storage, read> source: array<u32>;
@group(0) @binding(1) var<storage, read> dx_ia_indices: array<u32>;
@group(0) @binding(2) var<storage, read_write> capture: array<vec4<u32>>;
@group(0) @binding(3) var<uniform> params: Params;

fn index_at(corner: u32) -> vec2<u32> {
    let width = params.index.y;
    if width == 0u {
        return vec2<u32>(params.draw.x + corner, corner);
    }
    let index = dx_ia_index(params.draw.x + corner, vec4<u32>(
        params.index.x, width, params.index.w, params.index.x
    ));
    return vec2<u32>(index + params.draw.y, index);
}

fn source_word(address: u32) -> u32 {
    let start = address / 4u;
    let shift = (address % 4u) * 8u;
    let high = select(0u, source[start + 1u], shift != 0u && start + 1u < arrayLength(&source));
    return dx_ia_join_words(source[start], high, shift);
}

fn field_value(address: u32, size: u32, format: u32) -> vec4<u32> {
    var result = vec4<u32>(0u);
    if address < params.stream.x || size > params.stream.w || address > params.stream.w - size {
        return result;
    }
    if (format & 0x80000000u) != 0u {
        var high = 0u;
        if size > 4u { high = source_word(address + 4u); }
        return dx_ia_convert_packed(vec2u(source_word(address), high), format);
    }
    let words = size / 4u;
    if format == 0u { result.a = 1u; }
    if format == 5u { result.a = 0x3f800000u; }
    if format == 0u || format == 5u {
        for (var i = 0u; i < words; i += 1u) {
            result[i] = source_word(address + i * 4u);
        }
        return result;
    }
    if format <= 2u {
        let packed = source_word(address);
        for (var i = 0u; i < 4u; i += 1u) {
            let value = (packed >> (8u * i)) & 255u;
            result[i] = select(value, bitcast<u32>(f32(value) / 255.0), format == 2u);
        }
        return result;
    }
    for (var i = 0u; i < words * 2u; i += 1u) {
        let raw = (source_word(address + (i / 2u) * 4u) >> ((i % 2u) * 16u)) & 65535u;
        let value = (bitcast<i32>(raw << 16u) >> 16u);
        result[i] = select(bitcast<u32>(value), bitcast<u32>(max(f32(value) / 32767.0, -1.0)), format == 4u);
    }
    return result;
}

@compute @workgroup_size(64)
fn assemble(@builtin(global_invocation_id) id: vec3<u32>) {
    let record = id.x + id.y * params.copy.y;
    if record >= params.primitive.w {
        return;
    }
    let corners = params.primitive.y;
    let primitive = params.draw.w + record / corners;
    let instance = params.index.z + primitive / params.primitive.x;
    let corner = (primitive % params.primitive.x) * corners + record % corners;
    let indexes = index_at(corner);
    let dst = record * params.primitive.z;
    if params.copy.z != 0u {
        capture[dst + params.primitive.z - 1u] = vec4<u32>(indexes.y, instance, 0u, 0u);
        return;
    }

    let step = params.copy.w;
    let instance_row = params.draw.z + select(0u, instance / max(step, 1u), step != 0u);
    let row = select(indexes.x, instance_row, params.stream.z != 0u);
    let source_offset = params.stream.x + row * params.stream.y;
    for (var i = 0u; i < params.copy.x; i += 1u) {
        let field = params.fields[i];
        capture[dst + field.x] = field_value(source_offset + field.y, field.z, field.w);
    }
}
