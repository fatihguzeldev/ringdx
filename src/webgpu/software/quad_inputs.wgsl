    let point = pixel / 256;
    let base = point & vec2<i32>(~1);
    let offset = point - base;
    let lane_id = u32(offset.x + 2 * offset.y);
    let samples = software_coverage_samples();
    let full_mask = (1u << samples) - 1u;
    let sample_mask = select(draw_params.draw_state.z & full_mask, full_mask, software_forced_samples() != 0u);
    var inputs: array<array<vec4<u32>, 32>, 4>;
    var coverage: vec4<u32>;
    /* INTERPOLATION_LOCALS */
    for (var lane = 0u; lane < 4u; lane++) {
        if lane == lane_id {
            inputs[lane] = current.registers;
            coverage[lane] = input_coverage;
            /* INTERPOLATION_CURRENT */
            continue;
        }
        let neighbor = base + vec2<i32>(i32(lane & 1u), i32(lane >> 1u));
        let center = neighbor * 256 + 128;
        var centroid_at = center;
        if SOFTWARE_QUAD_COVERAGE {
            coverage[lane] = software_neighbor_coverage(primitive, row, reciprocal, neighbor, samples);
            // Uncovered helper lanes still interpolate centroid attributes using the sample mask.
            let centroid_mask = select(sample_mask, coverage[lane], coverage[lane] != 0u);
            if !SOFTWARE_CONSERVATIVE_RASTER && centroid_mask != 0u && (SOFTWARE_CUSTOM_POSITIONS || centroid_mask != full_mask) {
                centroid_at = software_sample_location(neighbor, samples, firstTrailingBit(centroid_mask));
            }
        }
        var sample_at = center + sample - pixel;
        if SOFTWARE_CUSTOM_POSITIONS && SOFTWARE_SAMPLE_FREQUENCY {
            sample_at = software_sample_location(neighbor, samples, sample_index);
        }
        inputs[lane] = software_fragment_inputs(
            row, triangle, reciprocal, center, centroid_at, sample_at, front_facing, sample_index, primitive_id
        ).registers;
        /* INTERPOLATION_NEIGHBOR */
    }
    return dx_software_fragment(inputs, current.depth, coverage, lane_id /* INTERPOLATION_ARGUMENT */);
}

fn software_neighbor_coverage(primitive: SoftwarePrimitive, row: u32, original_w: vec3f,
    pixel: vec2i, samples: u32) -> u32 {
    let clip = software_region(primitive.lengths.z).clip;
    let start = vec2<i32>(clip.xy);
    let end = vec2<i32>(clip.zw);
    if any(pixel < start) || any(pixel >= end) {
        return 0u;
    }
    let center = pixel * 256 + 128;
    if SOFTWARE_INNER_COVERAGE {
        return software_inner_coverage(primitive, center, software_polygon_face(primitive));
    }
    let line_mode = software_line_mode();
    let centered = (SOFTWARE_CORNERS == 2u || software_wireframe()) && line_mode != LINE_QUADRILATERAL;
    var mask = 0u;
    if centered {
        let a = (primitive.polygon[0].xy + primitive.polygon[3].xy) / 2;
        let b = (primitive.polygon[1].xy + primitive.polygon[2].xy) / 2;
        if (line_mode == LINE_ALIASED && line_exit_diamond(a, b, center))
            || (line_mode == LINE_ANTIALIASED && line_alpha(primitive.polygon, center) > 0.0) {
            mask = (1u << samples) - 1u;
        }
    } else {
        for (var i = 2u; i < primitive.lengths.x; i++) {
            let triangle = raster_triangle(primitive.polygon[0], primitive.polygon[i - 1u], primitive.polygon[i]);
            mask |= software_pattern_coverage(triangle, pixel, samples);
        }
    }
    if SOFTWARE_CONSERVATIVE_RASTER && RASTER_EXTRA_CLIP_PLANES != 0u {
        mask = software_conservative_clip_mask(row, software_polygon_face(primitive),
            original_w, pixel, samples, mask);
    }
    return select(mask & draw_params.draw_state.z, mask, software_forced_samples() != 0u);
}
