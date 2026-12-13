// Both the argument buffer and an amplification shader can supply dimensions.
// Check the axes before multiplying, and the product before the final axis.
fn mesh_group_count(dims: vec3u) -> u32 {
    if any(dims > vec3u(65535u)) || dims.z == 0u { return 0u; }
    let xy = dims.x * dims.y;
    if xy > (1u << 22u) / dims.z { return 0u; }
    return xy * dims.z;
}
