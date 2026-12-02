    let outside = any(vec3<bool>(
        modes.x == 4u && (raw.x < 0 || raw.x >= size.x),
        modes.y == 4u && (raw.y < 0 || raw.y >= size.y),
        modes.z == 4u && (raw.z < 0 || raw.z >= size.z),
    ));
    if outside { return dx_compare_sample(border, comparison); }
    let tap = vec3<i32>(
        dx_address_component(raw.x, size.x, modes.x),
        dx_address_component(raw.y, size.y, modes.y),
        dx_address_component(raw.z, size.z, modes.z),
    );
    return dx_compare_sample(textureLoad(tex, tapCOORDS, lod), comparison);
