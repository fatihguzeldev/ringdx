// GPU virtual address, descriptor word, alignment mask, allocation word,
// allocation length in bytes, scratch words, and transfer direction.
struct Params {
    address: vec4u,
    range: vec4u,
}
@group(0) @binding(0) var<storage, read> arguments: array<u32>;
@group(0) @binding(1) var<storage, read> source: array<u32>;
@group(0) @binding(2) var<storage, read_write> destination: array<u32>;
@group(0) @binding(3) var<uniform> params: Params;

@compute @workgroup_size(64)
fn project(@builtin(global_invocation_id) id: vec3u, @builtin(num_workgroups) groups: vec3u) {
    let index = id.x + id.y * groups.x * 64u;
    let word = params.address.z;
    let lo = arguments[word];
    let hi = arguments[word + 1u];
    let carry = u32(lo < params.address.x);
    let delta = lo - params.address.x;
    if hi < carry || hi - carry != params.address.y || (lo & params.address.w) != 0u ||
       delta >= params.range.y || index >= min(params.range.z, (params.range.y - delta) / 4u) { return; }
    let at = params.range.x + delta / 4u + index;
    if params.range.w != 0u { destination[at] = source[index]; }
    else { destination[index] = source[at]; }
}
