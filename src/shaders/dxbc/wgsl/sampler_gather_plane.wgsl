    if (mode.x == 4u && (tap.x < 0 || tap.x >= size.x))
        || (mode.y == 4u && (tap.y < 0 || tap.y >= size.y)) {
        return BORDER;
    }
    let pos = vec2<i32>(dx_address_component(tap.x, size.x, mode.x), dx_address_component(tap.y, size.y, mode.y));
    let loaded = textureLoad(tex, posLAYER, 0);
    return VALUE;
