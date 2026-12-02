struct Params {
    geometry: vec4u,
    grid: vec4u,
    index_bounds: vec4u,
    stepping: vec4u,
    attributes: array<vec4u, 32>,
}

@group(0) @binding(0) var<storage, read> source: array<u32>;
@group(0) @binding(1) var<storage, read_write> dest: array<u32>;
@group(0) @binding(2) var<uniform> params: Params;
@group(0) @binding(3) var<storage, read> dx_ia_indices: array<u32>;

fn copy_row(row: u32, source_row: u32) {
    let src = params.geometry.x + source_row * params.geometry.y;
    let dst = row * params.geometry.z;
    for (var attr = 0u; attr < params.grid.x; attr += 1u) {
        let field = params.attributes[attr];
        let address = src + field.x;
        let bytes = field.z;
        if address >= params.grid.z && bytes <= params.grid.w && address <= params.grid.w - bytes {
            let row = address / 4u;
            let shift = (address % 4u) * 8u;
            for (var word = 0u; word * 4u < bytes; word += 1u) {
                let position = row + word;
                let high = select(0u, source[position + 1u], shift != 0u && position + 1u < arrayLength(&source));
                dest[dst + field.y + word] = dx_ia_join_words(source[position], high, shift);
            }
        }
    }
}

@compute @workgroup_size(64)
fn pack_stream(@builtin(global_invocation_id) id: vec3u) {
    let row = id.x + id.y * params.grid.y;
    if row < params.geometry.w {
        let step = params.stepping.x;
        copy_row(row, select(0u, row / max(step, 1u), step != 0u));
    }
}

@compute @workgroup_size(64)
fn gather_stream(@builtin(global_invocation_id) id: vec3u) {
    let row = id.x + id.y * params.grid.y;
    if row < params.geometry.w {
        copy_row(row, dx_ia_index(row, params.index_bounds));
    }
}

@compute @workgroup_size(64)
fn remap_strip(@builtin(global_invocation_id) id: vec3u) {
    let row = id.x + id.y * params.grid.y;
    if row < params.geometry.w {
        let original = dx_ia_index(row, params.index_bounds);
        let cut = select(65535u, 4294967295u, params.index_bounds.y == 4u);
        dest[row] = select(row, 4294967295u, original == cut);
    }
}
