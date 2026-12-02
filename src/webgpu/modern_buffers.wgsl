struct CopyParams {
    offsets_and_size: vec4<u32>,
    row_width: vec4<u32>,
}

@group(0) @binding(0) var<storage, read> source: array<u32>;
@group(0) @binding(1) var<storage, read_write> dest: array<u32>;
@group(0) @binding(2) var<uniform> params: CopyParams;

@compute @workgroup_size(64)
fn copy_bytes(@builtin(global_invocation_id) id: vec3<u32>) {
    let word = id.x + id.y * params.row_width.x;
    let bounds = params.offsets_and_size;
    if word >= bounds.w {
        return;
    }
    let dest_word = bounds.y / 4u + word;
    var value = dest[dest_word];
    for (var byte = 0u; byte < 4u; byte += 1u) {
        let offset = dest_word * 4u + byte;
        if offset >= bounds.y && offset - bounds.y < bounds.z {
            let src = bounds.x + (offset - bounds.y);
            let src_byte = (source[src / 4u] >> ((src % 4u) * 8u)) & 255u;
            let shift = byte * 8u;
            value = (value & ~(255u << shift)) | (src_byte << shift);
        }
    }
    dest[dest_word] = value;
}
