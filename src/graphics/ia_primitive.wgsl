fn dx_ia_corner(
    start: u32, primitive: u32, corner: u32, width: u32, corners: u32, flags: u32, tail: bool,
) -> u32 {
    let strip = (flags & 1u) != 0u;
    let adjacency = flags & 12u;
    let odd = (primitive & 1u) != 0u;
    if strip && adjacency == 8u {
        let base = start + primitive * 2u;
        let previous = select(base - 2u, base + 1u, primitive == 0u);
        let next = select(base + 6u, base + 5u, tail);
        var rows = array<u32, 6>(base, previous, base + 2u, next, base + 4u, base + 3u);
        if odd {
            rows = array<u32, 6>(base, base + 3u, base + 4u, next, base + 2u, previous);
        }
        return rows[select(corner * 2u, corner, corners == width)];
    }
    let first = start + select(primitive * width, primitive, strip);
    var lane = corner;
    if width != corners {
        lane = select(corner * 2u, corner + 1u, adjacency == 4u);
    } else if strip && width == 3u && odd && corner > 0u {
        lane = 3u - corner;
    }
    return first + lane;
}
