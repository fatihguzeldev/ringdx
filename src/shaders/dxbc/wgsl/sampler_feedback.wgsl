// Opaque maps carry the paired dimensions and log2(region) in the unused
// typed-layout fields of their bounds. A null UAV has a zero word count.
fn dx_feedbackLABEL(uv: vec3f, dx: vec2f, dy: vec2f, bias: f32, has_level: bool, minimum: f32, state: vec4u, view: u32, resource_min: f32) {
    let map = BOUNDS;
    if map.y == 0u { return; }
    let size = vec2u(map.z & 65535u, map.z >> 16u);
    let shift = vec2u(map.w & 15u, (map.w >> 4u) & 15u);
    let start_mip = view & 15u;
    let mips = (view >> 4u) & 15u;
    let start_layer = (view >> 8u) & 2047u;
    let last_layer = view >> 19u;
    if mips == 0u || resource_min > f32(mips - 1u) { return; }
    let layers = map.w >> 12u;
    let slice = start_layer + u32(clamp(round(uv.z), 0.0, f32(last_layer)));
    let base = slice * (map.y / layers);
    let grid = ((size - 1u) >> shift) + 1u;
    let modes = vec2u(state.y, state.y >> 3u) & vec2u(7u);
    let extent = vec2f(max(size >> vec2u(start_mip), vec2u(1u)));
    let footprint = dx_sample_footprint(vec3f(dx * extent, 0.0), vec3f(dy * extent, 0.0), (state.y >> 12u) & 31u);
    let lod = select(footprint.lod + bias, bias, has_level);
    let clamped = max(dx_sampler_lod(lod, state), max(resource_min, minimum));
    let linear = (state.y & select(512u, 1024u, clamped <= 0.0)) != 0u;
    let mip = f32(start_mip) + round(clamp(clamped, 0.0, f32(mips - 1u)) * 256.0) / 256.0;
    let interpolate = (state.y & 2048u) != 0u;
    let first = u32(select(floor(mip + 0.5), floor(mip), interpolate));
    let last = select(first, u32(ceil(mip)), interpolate);
    var offset = base;
    if !MIN_MIP {
        for (var j = 0u; j < first; j++) {
            let level = max(grid >> vec2u(j), vec2u(1u));
            offset += (level.x * level.y + 31u) >> 5u;
        }
    }
    for (var level = first; level <= last; level++) {
        let pixels = max(size >> vec2u(level), vec2u(1u));
        let cells = select(max(grid >> vec2u(level), vec2u(1u)), grid, MIN_MIP);
        for (var tap = 0u; tap < footprint.taps; tap++) {
            let delta = (f32(tap) + 0.5) / f32(footprint.taps) - 0.5;
            let point = uv.xy + delta * footprint.axis.xy / extent;
            let reduced = vec2f(dx_reduce_coordinate(point.x, modes.x), dx_reduce_coordinate(point.y, modes.y));
            let texel = round((reduced * vec2f(pixels) - select(0.0, 0.5, linear)) * 256.0) / 256.0;
            for (var i = 0u; i < select(1u, 4u, linear); i++) {
                let corner = vec2u(i & 1u, i >> 1u);
                if any((corner == vec2u(1u)) & (fract(texel) == vec2f(0.0))) { continue; }
                let raw = vec2i(floor(texel)) + vec2i(corner);
                if any((modes == vec2u(4u)) & ((raw < vec2i(0)) | (raw >= vec2i(pixels)))) { continue; }
                let xy = vec2u(u32(dx_address_component(raw.x, i32(pixels.x), modes.x)),
                               u32(dx_address_component(raw.y, i32(pixels.y), modes.y)));
                // A small paired mip has fewer texels than the MinMip grid.
                // Share its bit across the covered cells at decode time.
                var cell = xy >> shift;
                if MIN_MIP {
                    cell = select(((xy * size) / pixels) >> shift, xy, pixels < grid);
                }
                cell = min(cell, cells - 1u);
                let index = cell.y * cells.x + cell.x;
                let word = offset + select(index >> 5u, index, MIN_MIP);
                let payload = 1u << select(index & 31u, level, MIN_MIP);
                _ = cs_atomic_orLABEL(cs_rangeLABEL(word * 4u, 0u), payload, 0u);
            }
        }
        offset += (cells.x * cells.y + 31u) >> 5u;
    }
}
