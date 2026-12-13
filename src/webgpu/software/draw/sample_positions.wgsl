    if SOFTWARE_CUSTOM_POSITIONS {
        // Pixel parity belongs to the render target, independent of viewport,
        // scissor, tile origin and the local workgroup.
        let parity = u32((pixel.x & 1) + 2 * (pixel.y & 1));
        let quad = (draw_params.raster_state.w & 8u) != 0u;
        let slot = select(0u, parity * count, quad) + index;
        let word = bitcast<i32>(draw_params.positions[slot / 4u]);
        let shift = (slot % 4u) * 8u;
        let delta = vec2i(extractBits(word, shift, 4u), extractBits(word, shift + 4u, 4u));
        return pixel * 256 + 128 + delta * 16;
    }
