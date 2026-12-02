struct Params {
    geometry: vec4<u32>,
    grid: vec4<u32>,
    attributes: array<vec4<u32>, 32>,
}

@group(0) @binding(0) var<storage, read> source: array<u32>;
@group(0) @binding(1) var<storage, read_write> dest: array<u32>;
@group(0) @binding(2) var<uniform> params: Params;

@compute @workgroup_size(64)
fn pack_stream(@builtin(global_invocation_id) id: vec3<u32>) {
    let row = id.x + id.y * params.grid.y;
    if row >= params.geometry.w {
        return;
    }
    let src = params.geometry.x + row * params.geometry.y;
    let dst = row * params.geometry.z;
    for (var attr = 0u; attr < params.grid.x; attr += 1u) {
        let field = params.attributes[attr];
        let address = src + field.x;
        let bytes = 4u * field.z;
        if address >= params.grid.z && bytes <= params.grid.w && address <= params.grid.w - bytes {
            for (var word = 0u; word < field.z; word += 1u) {
                dest[dst + field.y + word] = source[address / 4u + word];
            }
        }
    }
}
