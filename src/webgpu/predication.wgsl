@group(0) @binding(0) var<storage, read> result: u32;
@group(0) @binding(1) var<storage, read> source: array<u32>;
@group(0) @binding(2) var<storage, read_write> guarded: array<u32>;
@group(0) @binding(3) var<uniform> params: vec4<u32>;

@compute @workgroup_size(1)
fn guard_arguments() {
    let execute = u32(result != 0u) != params.x;
    for (var i = 0u; i < params.z; i += 1u) {
        guarded[i] = select(0u, source[params.y + i], execute);
    }
}
