@group(0) @binding(0) var<storage, read_write> words: array<u32>;
struct Clear {
    range: vec4<u32>,
    values: vec4<u32>,
}

@group(0) @binding(1) var<uniform> clear: Clear;

@compute @workgroup_size(64)
fn clear_buffer(@builtin(global_invocation_id) id: vec3<u32>) {
    let word = id.x + id.y * clear.range.z;
    if word < clear.range.y {
        words[clear.range.x + word] = clear.values[word % clear.range.w];
    }
}


@compute @workgroup_size(64)
fn clear_buffer_edges(@builtin(global_invocation_id) id: vec3<u32>) {
    let word = id.x + id.y * clear.range.z;
    if word >= clear.range.y { return; }
    var mask = 0xffffffffu;
    if word == 0u { mask &= clear.values.y; }
    if word + 1u == clear.range.y { mask &= clear.values.z; }
    let index = clear.range.x + word;
    if mask == 0xffffffffu {
        words[index] = clear.values.x;
    } else {
        words[index] = (words[index] & ~mask) | (clear.values.x & mask);
    }
}
