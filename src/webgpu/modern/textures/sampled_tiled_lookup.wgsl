    if plane.w == 0xffffffffu {
        let null_texel = vec4u(0u, 0u, 0u, dx_atlas_row(tex.slot * 2u + 1u).z);
        if any(position < vec2i(0)) || any(vec2u(position) >= dx_atlas_dims(tex, mip).xy) {
            return null_texel;
        }
        let tiling = dx_atlas_row(plane.z);
        let xy = vec2u(position);
        var tile = 0u;
        if tiling.w == 0u {
            tile = xy.y / tiling.y * tiling.z + xy.x / tiling.x;
        } else {
            let block = xy / tiling.w;
            tile = (tiling.y + block.y * tiling.x + block.x * tiling.z) >> 16u;
        }
        let group_id = tile >> 5u;
        let tile_bit = 1u << (tile & 31u);
        var begin = plane.x;
        var end = begin + plane.y;
        while begin < end {
            let probe = begin + (end - begin) / 2u;
            let descriptor = dx_atlas_row(probe);
            if descriptor.x == group_id {
                if (descriptor.z & tile_bit) == 0u { break; }
                let cell_row = descriptor.y + 2u * countOneBits(descriptor.z & (tile_bit - 1u));
                let entry = dx_atlas_row(cell_row);
                if entry.w == 0u { break; }
                let placement = dx_atlas_row(cell_row + 1u);
                let address = position - vec2i(entry.yz) + vec2i(placement.xy);
                return textureLoad(dx_atlas_pixels, address, i32(placement.z), 0);
            }
            if descriptor.x < group_id {
                begin = probe + 1u;
            } else {
                end = probe;
            }
        }
        /* DXBC unmapped access */
        return null_texel;
    }
