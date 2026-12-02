    let clamped = clamp(tap, vec2<i32>(0), size - vec2<i32>(1));
    let outside = tap != clamped;
    if !any(outside) {
        let loaded = textureLoad(tex, tap, layer, 0);
        return VALUE;
    }
    if all(outside) {
        let x = dx_cube_edge_address(vec2<i32>(tap.x, clamped.y), size, layer);
        let y = dx_cube_edge_address(vec2<i32>(clamped.x, tap.y), size, layer);
        let a = dx_gather_component_NAME(textureLoad(tex, clamped, layer, 0), channel, comparison);
        let b = dx_gather_component_NAME(textureLoad(tex, x.texel, x.layer, 0), channel, comparison);
        let c = dx_gather_component_NAME(textureLoad(tex, y.texel, y.layer, 0), channel, comparison);
        return AVERAGE;
    }
    let adjacent = dx_cube_edge_address(tap, size, layer);
    let loaded = textureLoad(tex, adjacent.texel, adjacent.layer, 0);
    return VALUE;
