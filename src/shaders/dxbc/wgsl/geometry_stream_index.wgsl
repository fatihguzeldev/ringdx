@group(0) @binding(6) var<storage, read> dx_ia_indices: array<u32>;

fn dx_capture_index(row: u32) -> u32 {
    let bounds = dx_capture_layout.index;
    return dx_ia_index(dx_capture_result.arguments[2] + row, vec4u(bounds.xyz, bounds.x));
}
