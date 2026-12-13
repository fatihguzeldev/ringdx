const RASTER_EXTRA_CLIP_PLANES = 0u;
const RASTER_POLYGON_VERTICES = 9u + RASTER_EXTRA_CLIP_PLANES;
alias RasterClipDistances = array<vec3<f32>, max(1u, RASTER_EXTRA_CLIP_PLANES)>;

struct RasterClipVertex {
    position: vec4<f32>,
    weights: vec3<f32>,
}

struct RasterPolygon {
    vertices: array<RasterClipVertex, RASTER_POLYGON_VERTICES>,
    len: u32,
}

fn raster_distance(p: vec4<f32>, plane: u32) -> f32 {
    switch plane {
        case 0u: { return p.w * 0.5 + p.x * 0.5; }
        case 1u: { return p.w * 0.5 - p.x * 0.5; }
        case 2u: { return p.w * 0.5 + p.y * 0.5; }
        case 3u: { return p.w * 0.5 - p.y * 0.5; }
        case 4u: { return p.z; }
        default: { return p.w * 0.5 - p.z * 0.5; }
    }
}

fn raster_intersection(outside: RasterClipVertex, inside: RasterClipVertex, d: f32, e: f32, plane: u32) -> RasterClipVertex {
    // The orientation of a shared edge must not change its intersection.
    let scale = max(d, e);
    let a = d / scale;
    let t = a / (a + e / scale);
    var p = outside.position * (1.0 - t) + inside.position * t;
    switch plane {
        case 0u: { p.x = -p.w; }
        case 1u: { p.x = p.w; }
        case 2u: { p.y = -p.w; }
        case 3u: { p.y = p.w; }
        case 4u: { p.z = 0.0; }
        case 5u: { p.z = p.w; }
        default: {}
    }
    return RasterClipVertex(p, outside.weights * (1.0 - t) + inside.weights * t);
}

fn raster_clip(positions: array<vec4<f32>, 3>, depth_clip: bool) -> RasterPolygon {
    return raster_clip_distances(positions, depth_clip, RasterClipDistances());
}

fn raster_clip_distances(positions: array<vec4<f32>, 3>, depth_clip: bool, user: RasterClipDistances) -> RasterPolygon {
    var polygon: RasterPolygon;
    for (var i = 0u; i < 3u; i++) {
        let p = positions[i];
        if !all(abs(p) <= vec4<f32>(3.402823466e+38)) {
            return polygon;
        }
        var weights = vec3<f32>(0.0);
        weights[i] = 1.0;
        polygon.vertices[i] = RasterClipVertex(p, weights);
    }
    polygon.len = 3u;
    let frustum = select(4u, 6u, depth_clip);
    for (var plane = 0u; plane < frustum + RASTER_EXTRA_CLIP_PLANES && polygon.len != 0u; plane++) {
        let edge = select(plane, 6u, plane >= frustum);
        var output: RasterPolygon;
        var previous = polygon.vertices[polygon.len - 1u];
        var d = raster_clip_distance(previous, plane, frustum, user);
        for (var i = 0u; i < polygon.len; i++) {
            let current = polygon.vertices[i];
            let e = raster_clip_distance(current, plane, frustum, user);
            if d < 0.0 && e > 0.0 {
                output.vertices[output.len] = raster_intersection(previous, current, -d, e, edge);
                output.len++;
            } else if e < 0.0 && d > 0.0 {
                output.vertices[output.len] = raster_intersection(current, previous, -e, d, edge);
                output.len++;
            }
            if e >= 0.0 {
                output.vertices[output.len] = current;
                output.len++;
            }
            previous = current;
            d = e;
        }
        polygon = output;
    }
    var positive: RasterPolygon;
    for (var i = 0u; i < polygon.len; i++) {
        let vertex = polygon.vertices[i];
        if vertex.position.w > 0.0 {
            positive.vertices[positive.len] = vertex;
            positive.len++;
        }
    }
    return positive;
}

fn raster_clip_distance(vertex: RasterClipVertex, plane: u32, frustum: u32, user: RasterClipDistances) -> f32 {
    if RASTER_EXTRA_CLIP_PLANES != 0u && plane >= frustum {
        return dot(user[plane - frustum], vertex.weights);
    }
    return raster_distance(vertex.position, plane);
}

struct RasterVertex {
    xy: vec2<i32>,
    // Window-space depth is interpolated using snapped coordinates.
    z: f32,
    reciprocal_w: f32,
    weights: vec3<f32>,
}

fn raster_project(vertex: RasterClipVertex, viewport: vec4<f32>, depth_range: vec2<f32>) -> RasterVertex {
    let ndc = vertex.position.xyz / vertex.position.w;
    let screen = (ndc.xy * vec2<f32>(0.5, -0.5) + 0.5) * viewport.zw + viewport.xy;
    return RasterVertex(
        vec2<i32>(round(screen * 256.0)),
        ndc.z * (depth_range.y - depth_range.x) + depth_range.x,
        1.0 / vertex.position.w,
        vertex.weights,
    );
}

// WGSL's i32 products cannot hold n.8 edge equations over the D3D11 viewport.
fn raster_product(a: i32, b: i32) -> vec2<u32> {
    let product = texel_multiply_words(u32(abs(a)), u32(abs(b)));
    if (a < 0) != (b < 0) {
        return vec2<u32>(0u - product.x, 0u - product.y - u32(product.x != 0u));
    }
    return product;
}

fn raster_edge(a: vec2<i32>, b: vec2<i32>, p: vec2<i32>) -> vec2<u32> {
    let edge = b - a;
    let sample = p - a;
    let lhs = raster_product(edge.x, sample.y);
    let rhs = raster_product(edge.y, sample.x);
    return vec2<u32>(lhs.x - rhs.x, lhs.y - rhs.y - u32(lhs.x < rhs.x));
}

struct RasterTriangle {
    vertices: array<RasterVertex, 3>,
    area: vec2<u32>,
    clockwise: bool,
}

fn raster_triangle(a: RasterVertex, b: RasterVertex, c: RasterVertex) -> RasterTriangle {
    let area = raster_edge(a.xy, b.xy, c.xy);
    if bitcast<i32>(area.y) < 0 {
        return RasterTriangle(array<RasterVertex, 3>(a, c, b), raster_edge(a.xy, c.xy, b.xy), false);
    }
    return RasterTriangle(array<RasterVertex, 3>(a, b, c), area, true);
}

fn raster_edge_covers(a: vec2<i32>, b: vec2<i32>, p: vec2<i32>) -> bool {
    let value = raster_edge(a, b, p);
    if all(value == vec2<u32>(0u)) {
        let edge = b - a;
        return edge.y < 0 || (edge.y == 0 && edge.x > 0);
    }
    return bitcast<i32>(value.y) >= 0;
}

// A 1/256-pixel uncertainty region surrounds the 16.8 fixed-point primitive.
const RASTER_CONSERVATIVE_GROWTH = 1;
const RASTER_CONSERVATIVE_RADIUS = 128 + RASTER_CONSERVATIVE_GROWTH;

fn raster_conservative_edge(a: vec2i, b: vec2i, center: vec2i, radius: i32) -> bool {
    let edge = b - a;
    let corner = center + vec2i(select(radius, -radius, edge.y >= 0),
                               select(-radius, radius, edge.x >= 0));
    return bitcast<i32>(raster_edge(a, b, corner).y) >= 0;
}

fn raster_conservative_covers(triangle: RasterTriangle, center: vec2i) -> bool {
    let a = triangle.vertices[0].xy;
    let b = triangle.vertices[1].xy;
    let c = triangle.vertices[2].xy;
    let radius = RASTER_CONSERVATIVE_RADIUS;
    // The square axes and the three triangle edges separate disjoint shapes,
    // including a triangle that snaps to a line or a point.
    return all(max(max(a, b), c) >= center - radius)
        && all(min(min(a, b), c) <= center + radius)
        && raster_conservative_edge(a, b, center, radius)
        && raster_conservative_edge(b, c, center, radius)
        && raster_conservative_edge(c, a, center, radius);
}

const RASTER_OFFSETS_4 = array<vec2<i32>, 4>(
    vec2<i32>(-2, -6), vec2<i32>(6, -2), vec2<i32>(-6, 2), vec2<i32>(2, 6)
);
const RASTER_OFFSETS_8 = array<vec2<i32>, 8>(
    vec2<i32>(1, -3), vec2<i32>(-1, 3), vec2<i32>(5, 1), vec2<i32>(-3, -5),
    vec2<i32>(-5, 5), vec2<i32>(-7, -1), vec2<i32>(3, 7), vec2<i32>(7, -7)
);

const RASTER_OFFSETS_16 = array<vec2<i32>, 16>(
    vec2<i32>(1, 1), vec2<i32>(-1, -3), vec2<i32>(-3, 2), vec2<i32>(4, -1),
    vec2<i32>(-5, -2), vec2<i32>(2, 5), vec2<i32>(5, 3), vec2<i32>(3, -5),
    vec2<i32>(-2, 6), vec2<i32>(0, -7), vec2<i32>(-4, -6), vec2<i32>(-6, 4),
    vec2<i32>(-8, 0), vec2<i32>(7, -4), vec2<i32>(6, 7), vec2<i32>(-7, -8)
);

fn raster_sample(pixel: vec2<i32>, count: u32, index: u32) -> vec2<i32> {
    /* RASTER_POSITION_OVERRIDE */
    var offset = vec2<i32>(0);
    if count == 2u { offset = vec2i(select(4, -4, index == 1u)); }
    if count == 4u { offset = RASTER_OFFSETS_4[index]; }
    if count == 8u { offset = RASTER_OFFSETS_8[index]; }
    if count == 16u { offset = RASTER_OFFSETS_16[index]; }
    return pixel * 256 + 128 + offset * 16;
}

fn raster_coverage(triangle: RasterTriangle, pixel: vec2<i32>, count: u32) -> u32 {
    if all(triangle.area == vec2<u32>(0u)) {
        return 0u;
    }
    let a = triangle.vertices[0].xy;
    let b = triangle.vertices[1].xy;
    let c = triangle.vertices[2].xy;
    var mask = 0u;
    for (var index = 0u; index < count; index++) {
        let sample = raster_sample(pixel, count, index);
        if raster_edge_covers(a, b, sample) && raster_edge_covers(b, c, sample) && raster_edge_covers(c, a, sample) {
            mask |= 1u << index;
        }
    }
    return mask;
}

fn raster_signed_value(bits: vec2<u32>) -> f32 {
    if bitcast<i32>(bits.y) >= 0 {
        return f32(bits.x) + f32(bits.y) * 4294967296.0;
    }
    let magnitude = vec2<u32>(0u - bits.x, 0u - bits.y - u32(bits.x != 0u));
    return -(f32(magnitude.x) + f32(magnitude.y) * 4294967296.0);
}

struct RasterInterpolation {
    perspective: vec3<f32>,
    linear: vec3<f32>,
    position: vec4<f32>,
}

fn raster_interpolate(triangle: RasterTriangle, sample: vec2<i32>, original_w: vec3<f32>) -> RasterInterpolation {
    let a = triangle.vertices[0];
    let b = triangle.vertices[1];
    let c = triangle.vertices[2];
    let area = raster_signed_value(triangle.area);
    let weights = vec3<f32>(
        raster_signed_value(raster_edge(b.xy, c.xy, sample)),
        raster_signed_value(raster_edge(c.xy, a.xy, sample)),
        raster_signed_value(raster_edge(a.xy, b.xy, sample))
    ) / area;
    let projective = weights * vec3<f32>(a.reciprocal_w, b.reciprocal_w, c.reciprocal_w);
    let original = projective.x * a.weights + projective.y * b.weights + projective.z * c.weights;
    let reciprocal_w = dot(projective, vec3<f32>(1.0));
    let depth = dot(weights, vec3<f32>(a.z, b.z, c.z));
    return RasterInterpolation(
        original / reciprocal_w,
        original * original_w,
        vec4<f32>(vec2<f32>(sample) / 256.0, depth, reciprocal_w)
    );
}
