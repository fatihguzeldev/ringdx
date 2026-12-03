fn unit_triangle_point(corner: u32) -> vec2u {
    const one = 65536u;
    return array<vec2u, 3>(vec2u(0u, one), vec2u(0u), vec2u(one, 0u))[corner];
}

fn unit_triangle_corner(corner: u32, reverse: bool) -> u32 {
    return select(corner, 3u - corner, reverse && corner != 0u);
}
