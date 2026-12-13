// The two producers run as compute kernels. Only clipping and pixel
// invocations from the generated draw belong in the ordinary counters.
@group(0) @binding(0) var<storage, read> primary: array<vec2u, 11>;
@group(0) @binding(1) var<storage, read> amplification: array<vec2u, 11>;
@group(0) @binding(2) var<storage, read> mesh: array<vec2u, 11>;
@group(0) @binding(3) var<storage, read_write> result: array<vec2u>;

@compute @workgroup_size(11)
fn merge(@builtin(local_invocation_index) i: u32) {
    var v = primary[i];
    if i >= 5u && i <= 7u {
        v += mesh[i];
        v.y += u32(v.x < primary[i].x);
    }
    result[i] = v;
    if i == 0u && arrayLength(&result) >= 14u {
        result[11] = amplification[10];
        result[12] = mesh[10];
        result[13] = mesh[1];
    }
}
