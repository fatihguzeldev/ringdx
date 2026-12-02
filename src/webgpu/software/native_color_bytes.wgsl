struct ColorTransfer {
    shape: vec4<u32>,
    packing: vec4<u32>,
}

@group(0) @binding(0) var<storage, read_write> packed: array<u32>;
@group(0) @binding(1) var<storage, read_write> linear: array<u32>;
@group(0) @binding(2) var<uniform> params: ColorTransfer;

@compute @workgroup_size(8, 8)
fn import_texels(@builtin(global_invocation_id) id: vec3<u32>) {
    let shape = params.shape;
    if any(id.xy >= shape.xy) { return; }
    let offset = id.x * shape.w;
    let texel = id.y * shape.z + offset / 4u;
    let words = params.packing.x;
    let destination = (id.x + id.y * shape.x) * words;
    if shape.w < 4u {
        let mask = (1u << (8u * shape.w)) - 1u;
        packed[destination] = (linear[texel] >> ((offset & 3u) * 8u)) & mask;
    } else {
        for (var word = 0u; word < words; word++) {
            packed[destination + word] = linear[texel + word];
        }
    }
}

@compute @workgroup_size(8, 8)
fn export_texels(@builtin(global_invocation_id) id: vec3<u32>) {
    let shape = params.shape;
    let group = max(1u, 4u / shape.w);
    let x = id.x * group;
    if x >= shape.x || id.y >= shape.y { return; }
    let offset = x * shape.w;
    let texel = id.y * shape.z + offset / 4u;
    let words = params.packing.x;
    let source = (x + id.y * shape.x) * words;
    if shape.w < 4u {
        let mask = (1u << (shape.w * 8u)) - 1u;
        var bits = 0u;
        for (var pixel = 0u; pixel < group && x + pixel < shape.x; pixel++) {
            bits |= (packed[source + pixel] & mask) << (pixel * shape.w * 8u);
        }
        linear[texel] = bits;
    } else {
        for (var word = 0u; word < words; word++) {
            linear[texel + word] = packed[source + word];
        }
        if words < shape.w / 4u {
            linear[texel + words] = params.packing.y;
        }
    }
}
