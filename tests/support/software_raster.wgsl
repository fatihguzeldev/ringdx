struct OracleCase {
    positions: array<vec4<f32>, 3>,
    viewport: vec4<f32>,
    sample: vec4<i32>,
    expected: vec4<u32>,
}

@group(0) @binding(0) var<storage, read> cases: array<OracleCase>;
@group(0) @binding(1) var<storage, read_write> masks: array<u32>;

@compute @workgroup_size(64)
fn raster_oracle(@builtin(global_invocation_id) at: vec3<u32>) {
    if at.x >= arrayLength(&cases) {
        return;
    }
    let input = cases[at.x];
    let polygon = raster_clip(input.positions, input.sample.w != 0);
    var mask = 0u;
    for (var i = 2u; i < polygon.len; i++) {
        let depth = vec2<f32>(0.0, 1.0);
        let triangle = raster_triangle(
            raster_project(polygon.vertices[0], input.viewport, depth),
            raster_project(polygon.vertices[i - 1u], input.viewport, depth),
            raster_project(polygon.vertices[i], input.viewport, depth)
        );
        mask |= raster_coverage(triangle, input.sample.xy, u32(input.sample.z));
    }
    masks[at.x] = mask;
}
