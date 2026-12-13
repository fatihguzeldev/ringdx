struct SoftwarePrimitive {
    polygon: array<RasterVertex, RASTER_POLYGON_VERTICES>,
    bounds: vec4<i32>,
    lengths: vec4<u32>,
}

struct SoftwarePrimitivePage {
    passed_samples: array<atomic<u32>, 2>,
    row_count: u32,
    /* SOFTWARE_STATISTIC_FIELDS */
    rows: array<SoftwarePrimitive>,
}

struct SoftwareRegion {
    viewport: vec4<f32>,
    depth: vec4<f32>,
    clip: vec4<u32>,
}

struct SoftwareColorTarget {
    packing: vec4<u32>,
    widths: vec4<u32>,
    rgb: vec4<u32>,
    alpha: vec4<u32>,
}

struct SoftwareParams {
    viewport: vec4<f32>,
    depth_range: vec4<f32>,
    scissor: vec4<u32>,
    geometry: vec4<u32>,
    draw_state: vec4<u32>,
    depth_state: vec4<u32>,
    front_stencil: vec4<u32>,
    front_ops: vec4<u32>,
    back_stencil: vec4<u32>,
    back_ops: vec4<u32>,
    constant_color: vec4<f32>,
    assembly: vec4<u32>,
    raster_state: vec4<u32>,
    primitive_ids: vec3<u32>,
    output_layer: u32,
    /* SOFTWARE_SAMPLE_TABLE */
    row_bounds: vec4<u32>,
    targets: array<SoftwareColorTarget, SOFTWARE_COLOR_SLOTS>,
}

@group(0) @binding(1) var<storage, read_write> primitive_page: SoftwarePrimitivePage;
@group(0) @binding(4) var<uniform> draw_params: SoftwareParams;
var<workgroup> tile_count: atomic<u32>;
const SOFTWARE_COLOR_INVOCATIONS = select(1u, RASTER_SAMPLE_CAPACITY, SOFTWARE_SAMPLE_FREQUENCY);

fn software_depth_range(depth: f32, range: vec2<f32>) -> f32 {
    let value = select(depth, range.x, texel_float_nan(depth));
    return clamp(value, range.x, range.y);
}

struct SoftwareDistances {
    clip: RasterClipDistances,
    rejected: bool,
}

fn software_point(position: vec4<f32>, depth_clip: bool, region: SoftwareRegion) -> SoftwarePrimitive {
    var result: SoftwarePrimitive;
    if !all(abs(position) <= vec4<f32>(3.402823466e+38))
        || position.w <= 0.0
        || any(abs(position.xy) > vec2<f32>(position.w))
        || (depth_clip && (position.z < 0.0 || position.z > position.w)) {
        return result;
    }
    let center = raster_project(
        RasterClipVertex(position, vec3<f32>(1.0, 0.0, 0.0)),
        region.viewport, region.depth.xy
    );
    let offsets = array<vec2<i32>, 4>(
        vec2<i32>(-128, -128), vec2<i32>(128, -128),
        vec2<i32>(128, 128), vec2<i32>(-128, 128)
    );
    for (var i = 0u; i < 4u; i++) {
        result.polygon[i] = center;
        result.polygon[i].xy += offsets[i];
    }
    result.lengths.x = 4u;
    result.bounds = vec4<i32>(center.xy - 128, center.xy + 128);
    return result;
}


fn software_build_primitive(row: u32) -> SoftwarePrimitive {
    var empty: SoftwarePrimitive;
    let accepts_layer = software_accepts_layer(row);
    if !accepts_layer && !software_measure_clipping() { return empty; }
    let region_index = software_region_index(row);
    let region = software_region(region_index);
    if SOFTWARE_ROUTES_VIEWPORTS && any(region.clip.xy >= region.clip.zw) {
        return empty;
    }
    software_count_clipping(1u, 0u);
    let distances = software_primitive_distances(row);
    if distances.rejected || (SOFTWARE_CORNERS == 1u && software_reject_point(distances.clip)) {
        return empty;
    }
    let position_slot = draw_params.geometry.z;
    let depth_clip = draw_params.raster_state.x != 0u;
    let primitive_id = software_primitive_id(row);
    if SOFTWARE_CORNERS == 1u {
        var point = software_point(
            bitcast<vec4<f32>>(software_vertex(row, 0u, position_slot)), depth_clip, region
        );
        point.lengths.z = region_index;
        point.lengths.w = primitive_id;
        software_count_clipping(0u, u32(point.lengths.x != 0u));
        if !accepts_layer { return empty; }
        return point;
    }
    if SOFTWARE_CORNERS == 2u {
        var line = raster_line(
            bitcast<vec4<f32>>(software_vertex(row, 0u, position_slot)),
            bitcast<vec4<f32>>(software_vertex(row, 1u, position_slot)), depth_clip, region, distances.clip
        );
        line.lengths.z = region_index;
        line.lengths.w = primitive_id;
        software_count_clipping(0u, u32(line.lengths.x != 0u));
        if !accepts_layer { return empty; }
        return line;
    }
    let first_position = bitcast<vec4<f32>>(software_vertex(row, 0u, position_slot));
    let clipped = raster_clip_distances(array<vec4<f32>, 3>(
        first_position,
        bitcast<vec4<f32>>(software_vertex(row, 1u, position_slot)),
        bitcast<vec4<f32>>(software_vertex(row, 2u, position_slot))
    ), depth_clip, distances.clip);
    software_count_clipping(0u, clipped.len - min(clipped.len, 2u));
    if !accepts_layer { return empty; }
    var result: SoftwarePrimitive;
    result.lengths.x = clipped.len;
    result.lengths.z = region_index;
    result.lengths.w = primitive_id;
    var minimum = vec2<i32>(2147483647);
    var maximum = vec2<i32>(-2147483647);
    for (var i = 0u; i < clipped.len; i++) {
        let vertex = raster_project(clipped.vertices[i], region.viewport, region.depth.xy);
        result.polygon[i] = vertex;
        minimum = min(minimum, vertex.xy);
        maximum = max(maximum, vertex.xy);
    }
    let unit_bias = bitcast<i32>(draw_params.assembly.z);
    let slope_bias = draw_params.depth_range.w;
    let wireframe = software_wireframe();
    if clipped.len >= 2u && (unit_bias != 0 || slope_bias != 0.0) {
        var maximum_depth = 0.0;
        for (var i = 0u; i < clipped.len; i++) {
            maximum_depth = max(maximum_depth, abs(result.polygon[i].z));
        }
        var slope = bitcast<f32>(select(0u, 0x7f800000u, wireframe && slope_bias != 0.0));
        if slope_bias != 0.0 {
            for (var i = 2u; i < clipped.len; i++) {
                let value = raster_depth_slope(result.polygon[0], result.polygon[i - 1u], result.polygon[i]);
                if value >= 0.0 {
                    slope = value;
                    break;
                }
            }
        }
        var bias = f32(unit_bias) * raster_depth_unit(maximum_depth, draw_params.depth_state.x)
            + slope_bias * slope;
        let bias_clamp = bitcast<f32>(draw_params.assembly.w);
        if bias_clamp > 0.0 { bias = min(bias_clamp, bias); }
        if bias_clamp < 0.0 { bias = max(bias_clamp, bias); }
        for (var i = 0u; i < clipped.len; i++) { result.polygon[i].z += bias; }
    }
    result.bounds = vec4<i32>(minimum, maximum);
    if SOFTWARE_CONSERVATIVE_RASTER && clipped.len != 0u {
        result.bounds += vec4<i32>(-RASTER_CONSERVATIVE_GROWTH, -RASTER_CONSERVATIVE_GROWTH,
            RASTER_CONSERVATIVE_GROWTH, RASTER_CONSERVATIVE_GROWTH);
        for (var i = clipped.len; i < 3u; i++) {
            result.polygon[i] = result.polygon[clipped.len - 1u];
        }
        result.lengths.x = max(clipped.len, 3u);
        if all(software_polygon_face(result).area == vec2u(0u)) {
            // A post-snap degenerate uses the original vertex zero attributes.
            let front = first_position.z / first_position.w;
            let flat_depth = front * (region.depth.y - region.depth.x) + region.depth.x;
            let bias = result.polygon[0].z
                - raster_project(clipped.vertices[0], region.viewport, region.depth.xy).z;
            for (var i = 0u; i < result.lengths.x; i++) {
                result.polygon[i].z = flat_depth + bias;
                result.polygon[i].reciprocal_w = 1.0 / first_position.w;
            }
        }
    }
    return result;
}

fn software_polygon_face(primitive: SoftwarePrimitive) -> RasterTriangle {
    var face = raster_triangle(primitive.polygon[0], primitive.polygon[1], primitive.polygon[2]);
    for (var i = 3u; i < primitive.lengths.x && all(face.area == vec2u(0u)); i++) {
        face = raster_triangle(primitive.polygon[0], primitive.polygon[i - 1u], primitive.polygon[i]);
    }
    return face;
}

fn software_inner_coverage(primitive: SoftwarePrimitive, center: vec2i, face: RasterTriangle) -> u32 {
    if !SOFTWARE_CONSERVATIVE_RASTER || all(face.area == vec2u(0u)) { return 0u; }
    // Test only polygon edges, excluding the internal edges of the clipping fan.
    var a = primitive.polygon[primitive.lengths.x - 1u].xy;
    for (var i = 0u; i < primitive.lengths.x; i++) {
        let b = primitive.polygon[i].xy;
        if !raster_conservative_edge(select(b, a, face.clockwise),
            select(a, b, face.clockwise), center, -RASTER_CONSERVATIVE_RADIUS) {
            return 0u;
        }
        a = b;
    }
    return 1u;
}

fn software_interpolate(triangle: RasterTriangle, sample: vec2i, original_w: vec3f) -> RasterInterpolation {
    if SOFTWARE_CONSERVATIVE_RASTER && all(triangle.area == vec2u(0u)) {
        let first = triangle.vertices[0];
        let v0 = vec3f(1.0, 0.0, 0.0);
        return RasterInterpolation(v0, v0, vec4f(vec2f(sample) / 256.0, first.z, first.reciprocal_w));
    }
    return raster_interpolate(triangle, sample, original_w);
}

fn software_depth_at(triangle: RasterTriangle, sample: vec2i) -> f32 {
    if SOFTWARE_CONSERVATIVE_RASTER {
        let a = triangle.vertices[0];
        let b = triangle.vertices[1];
        let c = triangle.vertices[2];
        if all(triangle.area == vec2u(0u)) { return a.z; }
        let y = raster_signed_value(raster_edge(c.xy, a.xy, sample));
        let z = raster_signed_value(raster_edge(a.xy, b.xy, sample));
        let area = raster_signed_value(triangle.area);
        return a.z + dot(vec2f(y, z) / area, vec2f(b.z - a.z, c.z - a.z));
    }
    return raster_depth_at(triangle, sample);
}

fn software_reject_point(planes: RasterClipDistances) -> bool {
    for (var plane = 0u; plane < RASTER_EXTRA_CLIP_PLANES; plane++) {
        if planes[plane].x < 0.0 { return true; }
    }
    return false;
}

fn software_stencil(clockwise: bool) -> RasterStencil {
    let state = select(draw_params.back_stencil, draw_params.front_stencil, clockwise);
    let ops = select(draw_params.back_ops, draw_params.front_ops, clockwise);
    return RasterStencil(state.x != 0u, state.y, state.z, state.w, ops.x, ops.y, ops.z, ops.w);
}

fn alpha_coverage(bits: u32, samples: u32) -> u32 {
    let alpha = bitcast<f32>(bits);
    if !(alpha > 0.0) { return 0u; }
    let covered = u32(round(min(alpha, 1.0) * f32(samples)));
    return (1u << covered) - 1u;
}

fn software_color_state(attachment: SoftwareColorTarget) -> RasterColorState {
    return RasterColorState(
        RasterColorFormat(attachment.packing.z & 255u, attachment.widths),
        attachment.packing.w, (attachment.packing.z & 256u) != 0u, attachment.packing.z >> 9u,
        RasterBlend(attachment.rgb.x, attachment.rgb.y, attachment.rgb.z),
        RasterBlend(attachment.alpha.x, attachment.alpha.y, attachment.alpha.z),
        draw_params.constant_color
    );
}

fn software_forced_samples() -> u32 {
    return SOFTWARE_FORCED_SAMPLES;
}

fn software_coverage_samples() -> u32 {
    let force = software_forced_samples();
    return select(draw_params.geometry.w, force, force != 0u);
}

fn software_center_sample_pattern() -> bool {
    return !SOFTWARE_CUSTOM_POSITIONS && software_forced_samples() == 0u && (draw_params.raster_state.w & 2u) != 0u;
}

fn software_sample_location(pixel: vec2<i32>, samples: u32, index: u32) -> vec2<i32> {
    return raster_sample(pixel, select(samples, 1u, software_center_sample_pattern()), index);
}

fn software_pattern_coverage(triangle: RasterTriangle, pixel: vec2<i32>, samples: u32) -> u32 {
    if SOFTWARE_CONSERVATIVE_RASTER && SOFTWARE_CORNERS == 3u {
        return select(0u, (1u << samples) - 1u, raster_conservative_covers(triangle, pixel * 256 + 128));
    }
    let centered = software_center_sample_pattern();
    let mask = raster_coverage(triangle, pixel, select(samples, 1u, centered));
    return select(mask, (1u << samples) - 1u, centered && mask != 0u);
}

fn software_conservative_clip_mask(row: u32, triangle: RasterTriangle, original_w: vec3f,
    pixel: vec2i, samples: u32, covered: u32) -> u32 {
    if !SOFTWARE_CONSERVATIVE_RASTER || RASTER_EXTRA_CLIP_PLANES == 0u || covered == 0u {
        return covered;
    }
    let distances = software_primitive_distances(row).clip;
    var remaining = covered;
    var result = 0u;
    while remaining != 0u {
        let index = firstTrailingBit(remaining);
        let bit = 1u << index;
        remaining &= ~bit;
        let location = software_sample_location(pixel, samples, index);
        let interpolation = software_interpolate(triangle, location, original_w);
        // User clip distances see all rasterizer-supplied samples, including
        // conservative samples outside the unexpanded triangle.
        if !(interpolation.position.w > 0.0) { continue; }
        var inside = true;
        for (var plane = 0u; plane < RASTER_EXTRA_CLIP_PLANES; plane++) {
            inside = inside && dot(interpolation.perspective, distances[plane]) >= 0.0;
        }
        result |= select(0u, bit, inside);
    }
    return result;
}

struct SoftwarePixelState {
    pixel: vec2u,
    live: bool,
    passed: u32,
    color_base: u32,
    depth_base: u32,
    colors: array<vec4u, RASTER_SAMPLE_CAPACITY>,
    depths: array<RasterDepthStencilSample, RASTER_SAMPLE_CAPACITY>,
}

fn software_open_pixel(pixel: vec2u, pixel_live: bool) -> SoftwarePixelState {
    let samples = draw_params.geometry.w;
    let base = (pixel.x + (pixel.y - draw_params.row_bounds.y) * draw_params.draw_state.x) * samples;
    let color_base = (pixel.x + (pixel.y - draw_params.row_bounds.x) * draw_params.draw_state.x) * samples;
    let first_target = draw_params.targets[0];
    let single_color = SOFTWARE_COLOR_ATTACHMENT && SOFTWARE_COLOR_SLOTS == 1u && first_target.packing.w != 0u;
    let depth_format = draw_params.depth_state.x;
    let has_depth = SOFTWARE_DEPTH_ATTACHMENT && depth_format != RASTER_DEPTH_NONE;
    let depth_words = u32(draw_params.depth_range.z);
    var colors: array<vec4<u32>, RASTER_SAMPLE_CAPACITY>;
    var depths: array<RasterDepthStencilSample, RASTER_SAMPLE_CAPACITY>;
    for (var i = 0u; pixel_live && i < samples; i++) {
        if single_color {
            colors[i] = software_read_color(first_target, color_base + i);
        }
        if has_depth {
            depths[i] = software_read_depth((base + i) * depth_words, depth_format, depth_words);
        }
    }
    return SoftwarePixelState(pixel, pixel_live, 0u, color_base, base, colors, depths);
}

fn software_close_pixel(state: ptr<function, SoftwarePixelState>) -> u32 {
    let first_target = draw_params.targets[0];
    let single_color = SOFTWARE_COLOR_ATTACHMENT && SOFTWARE_COLOR_SLOTS == 1u && first_target.packing.w != 0u;
    let depth_format = draw_params.depth_state.x;
    let has_depth = SOFTWARE_DEPTH_ATTACHMENT && depth_format != RASTER_DEPTH_NONE;
    let depth_words = u32(draw_params.depth_range.z);
    for (var i = 0u; (*state).live && i < draw_params.geometry.w; i++) {
        if single_color {
            software_write_color(first_target, (*state).color_base + i, (*state).colors[i]);
        }
        if has_depth {
            software_write_depth(((*state).depth_base + i) * depth_words, depth_format, depth_words, (*state).depths[i]);
        }
    }
    return (*state).passed;
}

fn software_shade_output(primitive: SoftwarePrimitive, row: u32, state: ptr<function, SoftwarePixelState>) {
    if !(*state).live { return; }
    if SOFTWARE_INLINE_VERTEX && software_wireframe() && primitive.lengths.x != 0u {
        let outline = wireframe_edges(primitive);
        for (var edge = 0u; edge < 3u; edge++) {
            software_shade_primitive(outline[edge], row, state);
        }
    } else {
        software_shade_primitive(primitive, row, state);
    }
}

fn software_record(at: vec2<u32>) -> u32 {
    let pixel = at + draw_params.scissor.xy;
    let pixel_live = all(pixel < draw_params.scissor.zw);
    let shape = software_raster_shape(pixel_live);
    let rows = shape.x;
    let instances = shape.y;
    if rows == 0u || instances == 0u { return 0u; }
    var state = software_open_pixel(pixel, pixel_live);
    let wireframe = software_wireframe();
    let edges = select(1u, 3u, wireframe && !SOFTWARE_INLINE_VERTEX);
    let count = rows * edges;
    var instance = 0u;
    var item = 0u;
    var output_count = 0u;
    var subprimitive = 0u;
    loop {
        if instance >= instances { break; }
        let row = item / edges;
        if subprimitive == 0u {
            output_count = software_raster_begin(row, instance);
        }
        if output_count == 0u { continue; }
        let emitted_count = software_raster_batch(item, row, instance, subprimitive);
        for (var emitted = 0u; emitted < emitted_count; emitted++) {
            let primitive = software_raster_output(item, row, instance, subprimitive, emitted);
            software_shade_output(primitive, row, &state);
        }
        continuing {
            subprimitive++;
            if subprimitive >= output_count {
                subprimitive = 0u;
                item++;
                if item == count {
                    item = 0u;
                    instance++;
                }
            }
        }
    }
    return software_close_pixel(&state);
}

// Per-pixel rejection must return to the uniform primitive loop before the
// next cooperative mesh emission.
fn software_shade_primitive(
    primitive: SoftwarePrimitive,
    row: u32,
    state: ptr<function, SoftwarePixelState>,
) {
    let pixel = (*state).pixel;
    let color_base = (*state).color_base;
    let center = vec2i(pixel) * 256 + 128;
    let samples = draw_params.geometry.w;
    let full_mask = (1u << samples) - 1u;
    let forced = software_forced_samples() != 0u;
    let coverage_samples = software_coverage_samples();
    let full_coverage = (1u << coverage_samples) - 1u;
    let wireframe = software_wireframe();
    let first_target = draw_params.targets[0];
    let single_color = SOFTWARE_COLOR_ATTACHMENT && SOFTWARE_COLOR_SLOTS == 1u && first_target.packing.w != 0u;
    let alpha_to_coverage = (draw_params.raster_state.w & 1u) != 0u;
    let depth_format = select(RASTER_DEPTH_NONE, draw_params.depth_state.x, SOFTWARE_DEPTH_ATTACHMENT);
    if primitive.lengths.x < 3u
        || any(center + 128 < primitive.bounds.xy)
        || any(center - 128 > primitive.bounds.zw) {
        return;
    }
    let region = software_region(primitive.lengths.z);
    if SOFTWARE_ROUTES_VIEWPORTS && (any(pixel < region.clip.xy) || any(pixel >= region.clip.zw)) {
        return;
    }
    let position = draw_params.geometry.z;
    let original_w = vec3<f32>(
        bitcast<f32>(software_vertex(row, 0u, position).w),
        bitcast<f32>(software_vertex(row, 1u, position).w),
        bitcast<f32>(software_vertex(row, 2u, position).w)
    );
    var whole_coverage = 0u;
    var triangle_for_sample: array<u32, RASTER_SAMPLE_CAPACITY>;
    var representative: RasterTriangle;
    var coverage_alpha = 1.0;
    if SOFTWARE_CONSERVATIVE_RASTER && SOFTWARE_CORNERS == 3u {
        representative = software_polygon_face(primitive);
        let degenerate = all(representative.area == vec2u(0u));
        let front_ccw = draw_params.raster_state.y != 0u;
        representative.clockwise = select(representative.clockwise, front_ccw, degenerate);
        let cull = draw_params.draw_state.y;
        if (cull == 1u && representative.clockwise) || (cull == 2u && !representative.clockwise) {
            return;
        }
    }
    let line_mode = software_line_mode();
    let center_sampled_line = (SOFTWARE_CORNERS == 2u || wireframe) && line_mode != LINE_QUADRILATERAL;
    let alpha_line = center_sampled_line && line_mode == LINE_ANTIALIASED;
    if center_sampled_line {
        if line_mode == LINE_ALIASED {
            let a = (primitive.polygon[0].xy + primitive.polygon[3].xy) / 2;
            let b = (primitive.polygon[1].xy + primitive.polygon[2].xy) / 2;
            if !line_exit_diamond(a, b, center) { return; }
        } else {
            coverage_alpha = line_alpha(primitive.polygon, center);
            if coverage_alpha == 0.0 { return; }
        }
        whole_coverage = full_coverage;
        representative = raster_triangle(primitive.polygon[0], primitive.polygon[1], primitive.polygon[2]);
    } else {
        for (var i = 2u; i < primitive.lengths.x; i++) {
            let triangle = raster_triangle(primitive.polygon[0], primitive.polygon[i - 1u], primitive.polygon[i]);
            let cull = draw_params.draw_state.y;
            if SOFTWARE_CORNERS == 3u && !wireframe && !SOFTWARE_CONSERVATIVE_RASTER
                && ((cull == 1u && triangle.clockwise) || (cull == 2u && !triangle.clockwise)) {
                continue;
            }
            let covered = software_pattern_coverage(triangle, vec2<i32>(pixel), coverage_samples);
            if covered == 0u { continue; }
            if SOFTWARE_CONSERVATIVE_RASTER {
                // Any triangle in the clipped fan covers the full sample mask.
                if !all(triangle.area == vec2u(0u)) { representative = triangle; }
                whole_coverage = covered;
                break;
            }
            if whole_coverage == 0u { representative = triangle; }
            whole_coverage |= covered;
            var bits = select(covered, 0u, forced);
            while bits != 0u {
                let index = firstTrailingBit(bits);
                bits &= bits - 1u;
                triangle_for_sample[index] = i;
            }
        }
    }
    whole_coverage = software_conservative_clip_mask(row, representative, original_w,
        vec2i(pixel), coverage_samples, whole_coverage);
    if whole_coverage == 0u { return; }
    var covered = select(whole_coverage, full_mask, forced) & draw_params.draw_state.z;
    if covered == 0u { return; }
    let sample_coverage = select(covered, whole_coverage, forced);
    var input_coverage = sample_coverage;
    if SOFTWARE_INNER_COVERAGE {
        input_coverage = software_inner_coverage(primitive, center, representative);
    }
    let centroid = select(
        software_sample_location(vec2<i32>(pixel), coverage_samples, firstTrailingBit(sample_coverage)),
        center, SOFTWARE_CONSERVATIVE_RASTER || center_sampled_line || (!SOFTWARE_CUSTOM_POSITIONS && sample_coverage == full_coverage)
    );
    var facing = select(draw_params.raster_state.y == 0u, representative.clockwise, SOFTWARE_CORNERS == 3u);
    if wireframe { facing = primitive.lengths.y != 0u; }
    let front_facing = facing != (draw_params.raster_state.y != 0u);
    let stencil = software_stencil(facing);
    let depth_state = RasterDepthStencil(depth_format, draw_params.depth_state.y, draw_params.depth_state.z != 0u, stencil);
    let force_early = !forced && (draw_params.depth_state.w & 2u) != 0u;
    var incoming_depth: array<f32, RASTER_SAMPLE_CAPACITY>;
    var visible = 0u;
    if force_early {
        var early_samples = covered;
        while early_samples != 0u {
            let index = firstTrailingBit(early_samples);
            early_samples &= early_samples - 1u;
            var triangle = representative;
            if !center_sampled_line && !SOFTWARE_CONSERVATIVE_RASTER {
                let i = triangle_for_sample[index];
                triangle = raster_triangle(primitive.polygon[0], primitive.polygon[i - 1u], primitive.polygon[i]);
            }
            let location = select(software_sample_location(vec2<i32>(pixel), samples, index), center, center_sampled_line);
            incoming_depth[index] = software_depth_range(software_depth_at(triangle, location), region.depth.xy);
        }
        visible = raster_test_fragment(covered, incoming_depth, depth_state, &(*state).depths);
        software_record_samples(&(*state).passed, countOneBits(visible));
        if visible == 0u { return; }
    }
    var shader_colors: array<array<vec4<u32>, SOFTWARE_COLOR_INVOCATIONS>, SOFTWARE_COLOR_SLOTS>;
    let sample_frequency = SOFTWARE_SAMPLE_FREQUENCY;
    var pixel_result: DxSoftwareFragment;
    if !sample_frequency {
        pixel_result = software_fragment(primitive, row, representative, original_w, center, centroid, center, front_facing, 0u, input_coverage);
        if !pixel_result.survives { return; }
        covered &= pixel_result.coverage;
        if covered == 0u { return; }
        for (var slot = 0u; slot < SOFTWARE_COLOR_SLOTS; slot++) {
            shader_colors[slot][0] = pixel_result.colors[slot];
        }
        if alpha_line { shader_colors[0][0] = line_color(shader_colors[0][0], coverage_alpha); }
        if alpha_to_coverage {
            covered &= alpha_coverage(shader_colors[0][0].a, samples);
            if covered == 0u { return; }
        }
    }
    var remaining = select(select(covered, covered & visible, force_early), 0u, forced);
    while remaining != 0u {
        let index = firstTrailingBit(remaining);
        let bit = 1u << index;
        remaining &= remaining - 1u;
        var triangle = representative;
        if !center_sampled_line && !SOFTWARE_CONSERVATIVE_RASTER {
            let i = triangle_for_sample[index];
            triangle = raster_triangle(primitive.polygon[0], primitive.polygon[i - 1u], primitive.polygon[i]);
        }
        let location = select(software_sample_location(vec2<i32>(pixel), samples, index), center, center_sampled_line);
        var sample_stencil_ref = 0u;
        if sample_frequency {
            let result = software_fragment(primitive, row, triangle, original_w, center, centroid, location, front_facing, index, input_coverage);
            var color = result.colors[0];
            if alpha_line { color = line_color(color, coverage_alpha); }
            if !result.survives || (result.coverage & bit) == 0u
                || (alpha_to_coverage && (alpha_coverage(color.a, samples) & bit) == 0u) {
                covered &= ~bit;
                continue;
            }
            shader_colors[0][index] = color;
            for (var slot = 1u; slot < SOFTWARE_COLOR_SLOTS; slot++) {
                shader_colors[slot][index] = result.colors[slot];
            }
            incoming_depth[index] = result.depth;
            if SOFTWARE_WRITES_STENCIL_REF { sample_stencil_ref = result.stencil_ref; }
        } else {
            incoming_depth[index] = pixel_result.depth;
        }
        if (draw_params.depth_state.w & 1u) == 0u {
            incoming_depth[index] = software_depth_at(triangle, location);
        }
        incoming_depth[index] = software_depth_range(incoming_depth[index], region.depth.xy);
        if SOFTWARE_WRITES_STENCIL_REF && sample_frequency && !force_early {
            var selected_state = depth_state;
            selected_state.stencil.reference = sample_stencil_ref;
            let result = raster_test_sample((*state).depths[index], incoming_depth[index], selected_state);
            (*state).depths[index] = result.updated;
            visible |= u32(result.passes) << index;
        }
    }
    if forced {
        visible = covered;
        software_record_samples(&(*state).passed, countOneBits(input_coverage));
    } else if force_early {
        visible &= covered;
    } else {
        if SOFTWARE_WRITES_STENCIL_REF && !sample_frequency {
            var selected_state = depth_state;
            selected_state.stencil.reference = pixel_result.stencil_ref;
            visible = raster_test_fragment(covered, incoming_depth, selected_state, &(*state).depths);
        } else if !SOFTWARE_WRITES_STENCIL_REF {
            visible = raster_test_fragment(covered, incoming_depth, depth_state, &(*state).depths);
        }
        software_record_samples(&(*state).passed, countOneBits(visible));
    }
    if single_color {
        let color_state = software_color_state(first_target);
        var covered_samples = visible;
        while covered_samples != 0u {
            let index = firstTrailingBit(covered_samples);
            covered_samples &= covered_samples - 1u;
            let input = shader_colors[0][select(0u, index, sample_frequency)];
            (*state).colors[index] = raster_color_sample((*state).colors[index], input, vec4<u32>(0u), color_state, SOFTWARE_OUTPUT_LOGIC);
        }
    } else if SOFTWARE_COLOR_ATTACHMENT && SOFTWARE_COLOR_SLOTS > 1u && visible != 0u {
        for (var slot = 0u; slot < SOFTWARE_COLOR_SLOTS; slot++) {
            let attachment = draw_params.targets[slot];
            if attachment.packing.w == 0u { continue; }
            let state = software_color_state(attachment);
            var covered_samples = visible;
            while covered_samples != 0u {
                let index = firstTrailingBit(covered_samples);
                covered_samples &= covered_samples - 1u;
                let destination = software_read_color(attachment, color_base + index);
                let invocation = select(0u, index, sample_frequency);
                let input = shader_colors[slot][invocation];
                var second = vec4<u32>(0u);
                if SOFTWARE_DUAL_SOURCE {
                    second = shader_colors[1u % SOFTWARE_COLOR_SLOTS][invocation];
                }
                software_write_color(attachment, color_base + index, raster_color_sample(destination, input, second, state, SOFTWARE_OUTPUT_LOGIC));
            }
        }
    }
}

fn software_count_samples(sum: u32) {
    let old = atomicAdd(&primitive_page.passed_samples[0], sum);
    if old > 0xffffffffu - sum {
        atomicAdd(&primitive_page.passed_samples[1], 1u);
    }
}

fn software_record_samples(passed: ptr<function, u32>, count: u32) {
    if SOFTWARE_INLINE_VERTEX && count > 0xffffffffu - *passed {
        if draw_params.draw_state.w != 0u { software_count_samples(*passed); }
        *passed = 0u;
    }
    *passed += count;
}
