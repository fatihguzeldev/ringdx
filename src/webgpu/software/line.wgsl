const LINE_ALIASED = 0u;
const LINE_ANTIALIASED = 1u;
const LINE_QUADRILATERAL = 2u;

fn software_line_mode() -> u32 {
    return draw_params.raster_state.z & 3u;
}

fn raster_line(a: vec4<f32>, b: vec4<f32>, depth_clip: bool, region: SoftwareRegion, user: RasterClipDistances) -> SoftwarePrimitive {
    var result: SoftwarePrimitive;
    if !all(abs(a) <= vec4<f32>(3.402823466e+38))
        || !all(abs(b) <= vec4<f32>(3.402823466e+38)) {
        return result;
    }
    var start = RasterClipVertex(a, vec3<f32>(1.0, 0.0, 0.0));
    var end = RasterClipVertex(b, vec3<f32>(0.0, 1.0, 0.0));
    let frustum = select(4u, 6u, depth_clip);
    for (var plane = 0u; plane < frustum + RASTER_EXTRA_CLIP_PLANES; plane++) {
        let edge = select(plane, 6u, plane >= frustum);
        let d = raster_clip_distance(start, plane, frustum, user);
        let e = raster_clip_distance(end, plane, frustum, user);
        if d < 0.0 && e < 0.0 { return result; }
        if d < 0.0 {
            start = raster_intersection(start, end, -d, e, edge);
        } else if e < 0.0 {
            end = raster_intersection(end, start, -e, d, edge);
        }
    }
    if start.position.w <= 0.0 || end.position.w <= 0.0 { return result; }
    let first = raster_project(start, region.viewport, region.depth.xy);
    let last = raster_project(end, region.viewport, region.depth.xy);
    return raster_projected_line(first, last);
}

fn raster_projected_line(first: RasterVertex, last: RasterVertex) -> SoftwarePrimitive {
    var result: SoftwarePrimitive;
    let delta = last.xy - first.xy;
    if all(delta == vec2<i32>(0)) { return result; }
    let radius = select(128.0, 1.4 * 128.0, software_line_mode() == LINE_QUADRILATERAL);
    let normal = normalize(vec2<f32>(vec2<i32>(-delta.y, delta.x)));
    let offset = vec2<i32>(round(normal * radius));
    result.polygon[0] = first;
    result.polygon[0].xy -= offset;
    result.polygon[1] = last;
    result.polygon[1].xy -= offset;
    result.polygon[2] = last;
    result.polygon[2].xy += offset;
    result.polygon[3] = first;
    result.polygon[3].xy += offset;
    result.bounds = vec4<i32>(min(first.xy, last.xy) - abs(offset), max(first.xy, last.xy) + abs(offset));
    result.lengths.x = 4u;
    return result;
}

fn software_wireframe() -> bool {
    return SOFTWARE_CORNERS == 3u && (draw_params.raster_state.z & 4u) != 0u;
}

fn wireframe_edges(polygon: SoftwarePrimitive) -> array<SoftwarePrimitive, 3> {
    var edges: array<SoftwarePrimitive, 3>;
    let count = polygon.lengths.x;
    // Test the snapped, clipped polygon. A clipped polygon can start
    // with collinear vertices even though a later fan triangle has area.
    var nonzero = false;
    var clockwise = false;
    for (var i = 2u; i < count; i++) {
        let area = raster_edge(polygon.polygon[0].xy, polygon.polygon[i - 1u].xy, polygon.polygon[i].xy);
        if any(area != vec2<u32>(0u)) {
            nonzero = true;
            clockwise = bitcast<i32>(area.y) >= 0;
            break;
        }
    }
    if !nonzero { return edges; }
    let cull = draw_params.draw_state.y;
    if (cull == 1u && clockwise) || (cull == 2u && !clockwise) { return edges; }
    var previous = polygon.polygon[count - 1u];
    for (var i = 0u; i < count; i++) {
        let current = polygon.polygon[i];
        for (var missing = 0u; missing < 3u; missing++) {
            if previous.weights[missing] == 0.0 && current.weights[missing] == 0.0 {
                let edge = (missing + 1u) % 3u;
                let line = raster_projected_line(previous, current);
                if line.lengths.x != 0u {
                    edges[edge] = line;
                    edges[edge].lengths.y = u32(clockwise);
                    edges[edge].lengths.z = polygon.lengths.z;
                    edges[edge].lengths.w = polygon.lengths.w;
                }
                break;
            }
        }
        previous = current;
    }
    return edges;
}

fn line_fraction_before(a: vec2<i32>, b: vec2<i32>) -> bool {
    return bitcast<i32>(raster_edge(vec2<i32>(0), a, b).y) < 0;
}

fn line_diamond_axis(p: vec2<i32>) -> vec2<i32> {
    return vec2<i32>(p.x + p.y, p.x - p.y);
}

fn line_at_edge(start: i32, delta: i32, fraction: vec2<i32>, edge: i32) -> bool {
    return all(raster_product(edge - start, fraction.y) == raster_product(delta, fraction.x));
}

fn line_exit_diamond(a: vec2<i32>, b: vec2<i32>, center: vec2<i32>) -> bool {
    let start = line_diamond_axis(a - center);
    let finish = line_diamond_axis(b - center);
    let delta = finish - start;
    let major = abs(b - a);
    let y_major = major.y > major.x;
    let ends_inside = finish.x > -128 && finish.x <= 128 && finish.y >= -128
        && (finish.y < 128 || (finish.y == 128 && finish.x == 128 && y_major));
    if ends_inside { return false; }

    var enter = vec2<i32>(0, 1);
    var exit = vec2<i32>(1, 1);
    for (var axis = 0u; axis < 2u; axis++) {
        let origin = start[axis];
        let direction = delta[axis];
        if direction == 0 {
            let excluded = select(-128, 128, axis == 1u);
            if abs(origin) > 128 || origin == excluded { return false; }
            continue;
        }
        let distance = abs(direction);
        let first = vec2<i32>(select(origin - 128, -128 - origin, direction > 0), distance);
        let last = vec2<i32>(select(origin + 128, 128 - origin, direction > 0), distance);
        if line_fraction_before(enter, first) { enter = first; }
        if line_fraction_before(last, exit) { exit = last; }
    }
    if line_fraction_before(exit, enter) { return false; }
    if line_fraction_before(enter, exit) { return true; }
    if line_at_edge(start.x, delta.x, enter, -128) { return false; }
    if line_at_edge(start.y, delta.y, enter, 128) {
        return y_major && line_at_edge(start.x, delta.x, enter, 128);
    }
    return true;
}

fn line_alpha(polygon: array<RasterVertex, RASTER_POLYGON_VERTICES>, center: vec2<i32>) -> f32 {
    var corners: array<vec2<f32>, 8>;
    var length = 4u;
    for (var i = 0u; i < 4u; i++) {
        corners[i] = vec2<f32>(polygon[i].xy - center) / 256.0;
    }
    for (var edge = 0u; edge < 4u && length > 0u; edge++) {
        let axis = edge % 2u;
        let sign = select(-1.0, 1.0, edge < 2u);
        var clipped: array<vec2<f32>, 8>;
        var count = 0u;
        var previous = corners[length - 1u];
        var previous_distance = 0.5 + sign * previous[axis];
        for (var i = 0u; i < length; i++) {
            let current = corners[i];
            let distance = 0.5 + sign * current[axis];
            if (previous_distance < 0.0 && distance > 0.0)
                || (previous_distance > 0.0 && distance < 0.0) {
                let t = previous_distance / (previous_distance - distance);
                clipped[count] = mix(previous, current, t);
                count++;
            }
            if distance >= 0.0 {
                clipped[count] = current;
                count++;
            }
            previous = current;
            previous_distance = distance;
        }
        length = count;
        corners = clipped;
    }
    if length < 3u { return 0.0; }
    var area = 0.0;
    var previous = corners[length - 1u];
    for (var i = 0u; i < length; i++) {
        let current = corners[i];
        area += previous.x * current.y - previous.y * current.x;
        previous = current;
    }
    return saturate(abs(area) * 0.5);
}

fn line_color(value: vec4<u32>, alpha: f32) -> vec4<u32> {
    return vec4<u32>(value.rgb, bitcast<u32>(bitcast<f32>(value.a) * alpha));
}
