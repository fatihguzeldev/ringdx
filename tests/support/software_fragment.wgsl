@group(0) @binding(0) var<storage, read> cases: array<vec4<u32>>;
@group(0) @binding(1) var<storage, read_write> results: array<vec4<u32>>;

@compute @workgroup_size(64)
fn fragment_oracle(@builtin(global_invocation_id) id: vec3<u32>) {
    let case_count = arrayLength(&cases) / 2u;
    if id.x >= case_count {
        return;
    }
    let config = cases[id.x * 2u];
    if config.x == 0u {
        let vertices = array<vec4<f32>, 3>(
            vec4<f32>(-1.0, 1.0, 0.5, 1.0),
            vec4<f32>(2.0, 2.0, 1.0, 2.0),
            vec4<f32>(-4.0, -4.0, 2.0, 4.0)
        );
        let viewport = vec4<f32>(0.0, 0.0, 4.0, 4.0);
        let depth = vec2<f32>(0.0, 1.0);
        let a = raster_project(RasterClipVertex(vertices[0], vec3<f32>(1.0, 0.0, 0.0)), viewport, depth);
        let b = raster_project(RasterClipVertex(vertices[1], vec3<f32>(0.0, 1.0, 0.0)), viewport, depth);
        let c = raster_project(RasterClipVertex(vertices[2], vec3<f32>(0.0, 0.0, 1.0)), viewport, depth);
        let uv = raster_interpolate(raster_triangle(a, b, c), bitcast<vec2<i32>>(config.yz), vec3<f32>(1.0, 2.0, 4.0));
        let original = vec3<f32>(0.125, 0.25, 0.5);
        results[id.x] = bitcast<vec4<u32>>(vec4<f32>(
            dot(uv.perspective, original), dot(uv.linear, original), uv.position.z, uv.position.w
        ));
        return;
    }
    let positions = array<vec4<f32>, 3>(
        vec4<f32>(-1.0, 1.0, 0.75, 1.0),
        vec4<f32>(3.0, 1.0, 0.75, 1.0),
        vec4<f32>(-1.0, -3.0, 0.75, 1.0)
    );
    let polygon = raster_clip(positions, true);
    let viewport = vec4<f32>(0.0, 0.0, 4.0, 4.0);
    let depth_range = vec2<f32>(0.0, 1.0);
    let a = raster_project(polygon.vertices[0], viewport, depth_range);
    var coverage = 0u;
    for (var fan = 1u; fan + 1u < polygon.len; fan++) {
        let b = raster_project(polygon.vertices[fan], viewport, depth_range);
        let c = raster_project(polygon.vertices[fan + 1u], viewport, depth_range);
        coverage |= raster_coverage(raster_triangle(a, b, c), vec2<i32>(1), config.x);
    }
    var inputs: array<vec4<u32>, 32>;
    let shaded = dx_software_fragment(inputs, 0.75, coverage);
    let stencil = RasterStencil(false, 7u, 0u, 0u, 0u, 0u, 0u, 0u);
    let state = RasterDepthStencil(RASTER_DEPTH_D24, 1u, true, stencil);
    var samples: array<RasterDepthStencilSample, 8>;
    var depths: array<f32, 8>;
    for (var sample = 0u; sample < 8u; sample++) {
        samples[sample] = RasterDepthStencilSample(config.y, 0u);
        depths[sample] = shaded.depth;
    }
    var passed = 0u;
    if shaded.survives {
        passed = raster_test_fragment(coverage, depths, state, &samples);
    }
    results[id.x] = vec4<u32>(countOneBits(passed), samples[0].depth, shaded.colors[0].x, shaded.colors[2].y);
}
