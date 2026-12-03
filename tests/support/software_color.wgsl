struct OracleColorOperation {
    colors: array<vec4<u32>, 8>,
    controls: vec4<u32>,
    rgb: vec4<u32>,
    alpha: vec4<u32>,
    factor: vec4<f32>,
}

struct OracleColorCase {
    initial: array<vec4<u32>, 8>,
    widths: vec4<u32>,
    format: vec4<u32>,
    operations: array<OracleColorOperation, 2>,
    expected: array<vec4<u32>, 8>,
}

struct OracleColorResult {
    colors: array<vec4<u32>, 8>,
}

@group(0) @binding(0) var<storage, read> color_cases: array<OracleColorCase>;
@group(0) @binding(1) var<storage, read_write> color_results: array<OracleColorResult>;

@compute @workgroup_size(64)
fn color_oracle(@builtin(global_invocation_id) at: vec3<u32>) {
    if at.x >= arrayLength(&color_cases) { return; }
    let input = color_cases[at.x];
    let format = RasterColorFormat(input.format.x, input.widths);
    var samples = input.initial;
    var depth_samples: array<RasterDepthStencilSample, 8>;
    for (var index = 0u; index < 8u; index++) {
        let value = select(0.25, 0.75, (index & 1u) != 0u);
        depth_samples[index] = RasterDepthStencilSample(bitcast<u32>(value), 0u);
    }
    for (var primitive = 0u; primitive < 2u; primitive++) {
        let op = input.operations[primitive];
        let state = RasterColorState(
            format, op.controls.z, (op.controls.w & 1u) != 0u, 0u,
            RasterBlend(op.rgb.x, op.rgb.y, op.rgb.z),
            RasterBlend(op.alpha.x, op.alpha.y, op.alpha.z), op.factor
        );
        var visible = op.controls.x;
        if (op.controls.w & 2u) != 0u {
            let stencil = RasterStencil(false, 0u, 0u, 0u, 0u, 0u, 0u, 0u);
            let depth = RasterDepthStencil(RASTER_DEPTH_D32_FLOAT, 1u, false, stencil);
            let values = array<f32, 8>(0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 0.5);
            visible = raster_test_fragment(visible, values, depth, &depth_samples);
        }
        raster_merge_fragment_color(visible, op.colors, op.controls.y != 0u, state, &samples);
    }
    color_results[at.x] = OracleColorResult(samples);
}
