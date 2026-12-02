const RASTER_DEPTH_NONE = 0u;
const RASTER_DEPTH_D16 = 1u;
const RASTER_DEPTH_D24 = 2u;
const RASTER_DEPTH_D32_FLOAT = 3u;

fn raster_depth_at(triangle: RasterTriangle, sample: vec2<i32>) -> f32 {
    let a = triangle.vertices[0];
    let b = triangle.vertices[1];
    let c = triangle.vertices[2];
    let y = raster_edge(c.xy, a.xy, sample);
    let z = raster_edge(a.xy, b.xy, sample);
    let edges = vec2<f32>(f32(y.x), f32(z.x))
        + vec2<f32>(f32(y.y), f32(z.y)) * 4294967296.0;
    let area = f32(triangle.area.x) + f32(triangle.area.y) * 4294967296.0;
    return a.z + dot(edges / area, vec2<f32>(b.z - a.z, c.z - a.z));
}

fn raster_unorm(value: f32, maximum: u32) -> u32 {
    if !(value > 0.0) { return 0u; }
    if value >= 1.0 { return maximum; }
    // Convert the f32 significand exactly. Multiplication in f32 first can
    // round onto the wrong side of a D24 half-integer.
    let bits = bitcast<u32>(value);
    let shift = 150u - (bits >> 23u);
    if shift > 48u { return 0u; }
    let significand = (bits & 0x007fffffu) | 0x00800000u;
    let product = raster_product(i32(significand), i32(maximum));
    var integer = 0u;
    var half = 0u;
    var remainder = 0u;
    var low = 0u;
    if shift < 32u {
        integer = (product.x >> shift) | (product.y << (32u - shift));
        half = 1u << (shift - 1u);
        remainder = product.x & ((half << 1u) - 1u);
    } else if shift == 32u {
        integer = product.y;
        half = 0x80000000u;
        remainder = product.x;
    } else {
        let hi_shift = shift - 32u;
        integer = product.y >> hi_shift;
        half = 1u << (hi_shift - 1u);
        remainder = product.y & ((half << 1u) - 1u);
        low = product.x;
    }
    return integer + u32(remainder > half || (remainder == half && (low != 0u || (integer & 1u) != 0u)));
}

fn raster_store_depth(depth: f32, format: u32) -> u32 {
    switch format {
        case RASTER_DEPTH_D16: { return raster_unorm(depth, 65535u); }
        case RASTER_DEPTH_D24: { return raster_unorm(depth, 16777215u); }
        case RASTER_DEPTH_D32_FLOAT: { return bitcast<u32>(clamp(depth, 0.0, 1.0)); }
        default: { return 0u; }
    }
}

struct RasterDepthStencilSample {
    depth: u32,
    stencil: u32,
}

struct RasterStencil {
    enabled: bool,
    compare: u32,
    reference: u32,
    read_mask: u32,
    write_mask: u32,
    fail: u32,
    depth_fail: u32,
    pass_op: u32,
}

struct RasterDepthStencil {
    depth_format: u32,
    depth_compare: u32,
    depth_write: bool,
    stencil: RasterStencil,
}

struct RasterDepthStencilResult {
    updated: RasterDepthStencilSample,
    passes: bool,
}

fn raster_compare(equal: bool, less: bool, greater: bool, comparison: u32) -> bool {
    switch comparison {
        case 0u: { return false; }
        case 1u: { return less; }
        case 2u: { return equal; }
        case 3u: { return less || equal; }
        case 4u: { return greater; }
        case 5u: { return !equal; }
        case 6u: { return greater || equal; }
        default: { return true; }
    }
}

fn raster_stencil_update(before: u32, state: RasterStencil, op: u32) -> u32 {
    var after = before;
    switch op {
        case 1u: { after = 0u; }
        case 2u: { after = state.reference; }
        case 3u: { after = min(before + 1u, 255u); }
        case 4u: { after = max(before, 1u) - 1u; }
        case 5u: { after = ~before; }
        case 6u: { after = before + 1u; }
        case 7u: { after = before - 1u; }
        default: {}
    }
    return (before & ~state.write_mask) | (after & state.write_mask & 255u);
}

// Coverage, shader discard and any written coverage mask are applied by the caller.
// Select the front/back stencil state before invoking the per-sample tests.
fn raster_test_sample(before: RasterDepthStencilSample, depth: f32, state: RasterDepthStencil) -> RasterDepthStencilResult {
    let stencil = state.stencil;
    var after = before;
    if stencil.enabled {
        let reference = stencil.reference & stencil.read_mask;
        let stored = before.stencil & stencil.read_mask;
        if !raster_compare(reference == stored, (reference < stored), (reference > stored), stencil.compare) {
            after.stencil = raster_stencil_update(before.stencil, stencil, stencil.fail);
            return RasterDepthStencilResult(after, false);
        }
    }
    let quantized = raster_store_depth(depth, state.depth_format);
    var passes = true;
    if state.depth_format == RASTER_DEPTH_D32_FLOAT {
        let input = bitcast<f32>(quantized);
        let stored = bitcast<f32>(before.depth);
        passes = raster_compare(input == stored, (input < stored), (input > stored), state.depth_compare);
    } else if state.depth_format != RASTER_DEPTH_NONE {
        passes = raster_compare(quantized == before.depth, (quantized < before.depth), (quantized > before.depth), state.depth_compare);
    }
    if stencil.enabled {
        after.stencil = raster_stencil_update(before.stencil, stencil, select(stencil.depth_fail, stencil.pass_op, passes));
    }
    if passes && state.depth_write && state.depth_format != RASTER_DEPTH_NONE {
        after.depth = quantized;
    }
    return RasterDepthStencilResult(after, passes);
}

fn raster_test_fragment(coverage: u32, depth: array<f32, 8>, state: RasterDepthStencil, samples: ptr<function, array<RasterDepthStencilSample, 8>>) -> u32 {
    var remaining = coverage & 255u;
    var passed = 0u;
    while remaining != 0u {
        let index = firstTrailingBit(remaining);
        remaining &= remaining - 1u;
        let result = raster_test_sample((*samples)[index], depth[index], state);
        (*samples)[index] = result.updated;
        passed |= u32(result.passes) << index;
    }
    return passed;
}

fn raster_add_samples(count: vec2<u32>, additional: u32) -> vec2<u32> {
    let low = count.x + additional;
    return vec2<u32>(low, count.y + u32(low < count.x));
}

fn raster_depth_slope(a: RasterVertex, b: RasterVertex, c: RasterVertex) -> f32 {
    let v = vec2<f32>(b.xy - a.xy) * (1.0 / 256.0);
    let w = vec2<f32>(c.xy - a.xy) * (1.0 / 256.0);
    let raw_area = raster_edge(a.xy, b.xy, c.xy);
    if all(raw_area == vec2<u32>(0u)) { return -1.0; }
    let area = raster_signed_value(raw_area) * (1.0 / 65536.0);
    let dz = vec2<f32>(b.z - a.z, c.z - a.z);
    let slope = abs(vec2<f32>(dz.x * w.y - dz.y * v.y, v.x * dz.y - w.x * dz.x) / area);
    return max(slope.x, slope.y);
}

fn raster_depth_unit(z: f32, format: u32) -> f32 {
    switch format {
        case RASTER_DEPTH_D16: { return 1.0 / 65535.0; }
        case RASTER_DEPTH_D24: { return 1.0 / 16777215.0; }
        case RASTER_DEPTH_D32_FLOAT: {
            let exponent = max(1u, (bitcast<u32>(z) >> 23u) & 255u);
            if exponent > 23u {
                return bitcast<f32>((exponent - 23u) << 23u);
            }
            return bitcast<f32>(1u << (exponent - 1u));
        }
        default: { return 0.0; }
    }
}
