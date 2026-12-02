struct OracleOperation {
    input: vec4<u32>,
    stencil: vec4<u32>,
    mask_ops: vec4<u32>,
}

struct OutputResult {
    count: vec4<u32>,
    depth: array<u32, 8>,
    stencil: array<u32, 8>,
}

struct OutputCase {
    initial: vec4<u32>,
    operations: array<OracleOperation, 2>,
    expected: OutputResult,
}

@group(0) @binding(0) var<storage, read> output_cases: array<OutputCase>;
@group(0) @binding(1) var<storage, read_write> result: array<OutputResult>;

@compute @workgroup_size(64)
fn output_oracle(@builtin(global_invocation_id) at: vec3<u32>) {
    if at.x >= arrayLength(&output_cases) {
        return;
    }
    let input = output_cases[at.x];
    var output: OutputResult;
    var samples: array<RasterDepthStencilSample, 8>;
    let depth = raster_store_depth(bitcast<f32>(input.initial.x), input.initial.z);
    for (var i = 0u; i < 8u; i++) {
        samples[i] = RasterDepthStencilSample(depth, input.initial.y);
    }
    var passed = vec2<u32>(input.initial.w, 0u);
    for (var op = 0u; op < 2u; op++) {
        let operation = input.operations[op];
        let stencil = RasterStencil(
            operation.stencil.x != 0u, operation.stencil.y, operation.stencil.z,
            operation.stencil.w, operation.mask_ops.x, operation.mask_ops.y,
            operation.mask_ops.z, operation.mask_ops.w
        );
        let state = RasterDepthStencil(input.initial.z, operation.input.z, operation.input.w != 0u, stencil);
        let incoming = bitcast<f32>(operation.input.x);
        var coverage = operation.input.y;
        var depths: array<f32, 8>;
        if incoming == -1.0 {
            let weights = vec3<f32>(0.0);
            let triangle = raster_triangle(
                RasterVertex(vec2<i32>(0, 0), 0.0, 1.0, weights),
                RasterVertex(vec2<i32>(256, 0), 0.25, 1.0, weights),
                RasterVertex(vec2<i32>(0, 256), 0.125, 1.0, weights)
            );
            coverage &= raster_coverage(triangle, vec2<i32>(0), 8u);
            for (var sample = 0u; sample < 8u; sample++) {
                if (coverage & (1u << sample)) != 0u {
                    depths[sample] = raster_depth_at(triangle, raster_sample(vec2<i32>(0), 8u, sample));
                }
            }
        } else {
            depths = array<f32, 8>(incoming, incoming, incoming, incoming, incoming, incoming, incoming, incoming);
        }
        let visible = raster_test_fragment(coverage, depths, state, &samples);
        passed = raster_add_samples(passed, countOneBits(visible));
    }
    for (var i = 0u; i < 8u; i++) {
        output.depth[i] = samples[i].depth;
        output.stencil[i] = samples[i].stencil;
    }
    output.count = vec4<u32>(passed, 0u, 0u);
    result[at.x] = output;
}
