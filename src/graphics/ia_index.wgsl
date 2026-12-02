fn dx_ia_index(row: u32, bounds: vec4u) -> u32 {
    let address = bounds.x + row * bounds.y;
    if address < bounds.w || bounds.y > bounds.z || address > bounds.z - bounds.y {
        return 0u;
    }
    let word = dx_ia_indices[address / 4u];
    if bounds.y == 4u {
        return word;
    }
    return (word >> ((address & 2u) * 8u)) & 65535u;
}
