fn dx_atlas_row(index: u32) -> vec4<u32> {
    let coord = vec2u(index % dx_atlas_row_width, index / dx_atlas_row_width);
    return textureLoad(dx_atlas_rows, vec2i(coord), 0);
}

struct DxAtlasTexture {
    slot: u32,
    volume: bool,
}

// Mixed arrays select per-layer dimensions. Volume tables select an
// independent mip chain, including its own shrinking Z extent.
fn dx_atlas_view(tex: DxAtlasTexture, layer: u32) -> DxAtlasTexture {
    let first = dx_atlas_row(tex.slot * 2u + 1u).w;
    if first == 0u { return tex; }
    return DxAtlasTexture(first + layer, tex.volume);
}

// The uniform case specializes away. Mixed views point at two shared
// rows of per-channel bounds through their local header.
fn dx_atlas_border(tex: DxAtlasTexture, per_view: bool, raw: vec4<f32>, uniform_color: vec4<f32>) -> vec4<f32> {
    if !per_view { return uniform_color; }
    let row = dx_atlas_row(tex.slot * 2u + 1u).w;
    return clamp(raw, bitcast<vec4<f32>>(dx_atlas_row(row)), bitcast<vec4<f32>>(dx_atlas_row(row + 1u)));
}

fn dx_atlas_unorm(tex: DxAtlasTexture, per_view: bool, uniform_bits: u32) -> u32 {
    if !per_view { return uniform_bits; }
    let row = dx_atlas_row(tex.slot * 2u + 1u).w;
    return dx_atlas_row(row + 2u).x;
}

fn dx_atlas_levels(tex: DxAtlasTexture) -> u32 {
    return dx_atlas_row(tex.slot * 2u + 1u).x;
}

fn dx_atlas_samples(tex: DxAtlasTexture) -> u32 {
    return dx_atlas_row(tex.slot * 2u + 1u).y;
}

fn dx_atlas_layers(tex: DxAtlasTexture) -> u32 {
    return dx_atlas_row(tex.slot * 2u).w;
}

fn dx_atlas_dims(tex: DxAtlasTexture, mip: u32) -> vec3<u32> {
    let size = dx_atlas_row(tex.slot * 2u).yzw;
    return max(size >> vec3<u32>(min(mip, 31u)), vec3<u32>(1u));
}

fn dx_atlas_texel(tex: DxAtlasTexture, position: vec2<i32>, layer: u32, mip: u32, sample: u32) -> vec4<u32> {
    let header = dx_atlas_row(tex.slot * 2u);
    let samples = dx_atlas_samples(tex);
    var row = header.x;
    if tex.volume {
        for (var level = 0u; level < mip; level += 1u) {
            row += max(header.w >> level, 1u);
        }
    } else {
        row += mip * header.w * samples;
    }
    let plane = dx_atlas_row(row + layer * samples + sample);
    /* DXBC tiled atlas lookup */
    let placement = plane;
    // Resolve the address first. A second dense textureLoad per tap truncated
    // wide shaders on Metal when an occlusion query forced software raster.
    var coordinate = position + vec2i(placement.xy);
    var sheet = placement.z;
    if (placement.w & 0x80000000u) != 0u {
        let dims = dx_atlas_dims(tex, mip).xy;
        if any(vec2u(position) >= dims) {
            return vec4u(0u, 0u, 0u, dx_atlas_row(tex.slot * 2u + 1u).z);
        }
        let offset = u32(position.y) * dims.x + u32(position.x);
        let shift = placement.w & 31u;
        let mask = (1u << shift) - 1u;
        if (placement.w & 0x40000000u) != 0u {
            let address = placement.x + offset;
            coordinate = vec2i(vec2u(address & mask, (address >> shift) & mask));
            sheet += address >> (2u * shift);
        } else {
            coordinate = vec2i(placement.xy + vec2u(offset & mask, offset >> shift));
        }
    }
    /* DXBC compressed atlas loads */
    return textureLoad(dx_atlas_pixels, coordinate, i32(sheet), 0);
}

fn dx_atlas_tap_plane_f32(tex: DxAtlasTexture, position: vec2<i32>, mip: i32) -> vec4<f32> {
    return bitcast<vec4<f32>>(dx_atlas_texel(tex, position, 0u, u32(mip), 0u));
}

fn dx_atlas_tap_array_f32(tex: DxAtlasTexture, position: vec2<i32>, layer: i32, mip: i32) -> vec4<f32> {
    return bitcast<vec4<f32>>(dx_atlas_texel(tex, position, u32(layer), u32(mip), 0u));
}

fn dx_atlas_tap_volume_f32(tex: DxAtlasTexture, position: vec3<i32>, mip: i32) -> vec4<f32> {
    return bitcast<vec4<f32>>(dx_atlas_texel(tex, position.xy, u32(position.z), u32(mip), 0u));
}

fn dx_atlas_tap_plane_u32(tex: DxAtlasTexture, position: vec2<i32>, mip: i32) -> vec4<u32> {
    return dx_atlas_texel(tex, position, 0u, u32(mip), 0u);
}

fn dx_atlas_tap_array_u32(tex: DxAtlasTexture, position: vec2<i32>, layer: i32, mip: i32) -> vec4<u32> {
    return dx_atlas_texel(tex, position, u32(layer), u32(mip), 0u);
}

fn dx_atlas_tap_plane_i32(tex: DxAtlasTexture, position: vec2<i32>, mip: i32) -> vec4<i32> {
    return bitcast<vec4<i32>>(dx_atlas_texel(tex, position, 0u, u32(mip), 0u));
}

fn dx_atlas_tap_array_i32(tex: DxAtlasTexture, position: vec2<i32>, layer: i32, mip: i32) -> vec4<i32> {
    return bitcast<vec4<i32>>(dx_atlas_texel(tex, position, u32(layer), u32(mip), 0u));
}
