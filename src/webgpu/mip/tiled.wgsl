@group(0) @binding(0) var dx_atlas_rows: texture_2d<u32>;
@group(0) @binding(1) var dx_atlas_pixels: texture_2d_array<u32>;
@group(0) @binding(2) var<storage, read_write> page: array<atomic<u32>>;
@group(0) @binding(3) var<uniform> job: Dispatch;

struct Dispatch {
    extent: vec4u, // destination texture width, height, rectangle width, height
    destination: vec4u, // rectangle origin x, y, physical byte offset and pitch
    format: vec4u, // bytes per sample, color kind, swap red/blue, adjacent slice weight bits
    channels: vec4u,
}

fn load_mip(point: vec2i, layer: u32) -> vec4f {
    return bitcast<vec4f>(dx_atlas_texel(DxAtlasTexture(0u, false), point, layer, 0u, 0u));
}

fn mip_color(position: vec2u, layer: u32) -> vec4f {
    let size = dx_atlas_dims(DxAtlasTexture(0u, false), 0u).xy;
    let at = (vec2f(position) + 0.5) * vec2f(size) / vec2f(job.extent.xy) - 0.5;
    let base = vec2i(floor(at));
    let weight = fract(at);
    let lo = clamp(base, vec2i(0), vec2i(size) - 1);
    let hi = clamp(base + 1, vec2i(0), vec2i(size) - 1);
    let top = mix(load_mip(lo, layer), load_mip(vec2i(hi.x, lo.y), layer), weight.x);
    let bottom = mix(load_mip(vec2i(lo.x, hi.y), layer), load_mip(hi, layer), weight.x);
    return mix(top, bottom, weight.y);
}

fn store_mip(address: u32, words: vec4u) {
    let base = address / 4u;
    if job.format.x < 4u {
        let shift = (address % 4u) * 8u;
        let mask = texel_width_mask(job.format.x * 8u) << shift;
        atomicAnd(&page[base], ~mask);
        atomicOr(&page[base], (words.x << shift) & mask);
        return;
    }
    for (var word = 0u; word < job.format.x / 4u; word++) {
        atomicStore(&page[base + word], words[word]);
    }
}

@compute @workgroup_size(8, 8)
fn generate_tiled_mip(@builtin(global_invocation_id) id: vec3u) {
    if any(id.xy >= job.extent.zw) { return; }
    let xy = job.destination.xy + id.xy;
    var color = mip_color(xy, 0u);
    if job.format.w != 0u {
        color = mix(color, mip_color(xy, 1u), bitcast<f32>(job.format.w));
    }
    var channels = raster_encode_color(bitcast<vec4u>(color), job.channels, job.format.y);
    if job.format.z != 0u {
        channels = channels.zyxw;
    }
    let address = job.destination.z + id.y * job.destination.w + id.x * job.format.x;
    store_mip(address, raster_pack_color(channels, job.channels));
}
