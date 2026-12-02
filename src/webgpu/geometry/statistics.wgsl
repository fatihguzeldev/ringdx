struct StatisticsParameters {
    expansion: vec4<u32>,
    frontend: vec4<u32>,
}

@group(0) @binding(0) var<storage, read> counts: array<u32>;
@group(0) @binding(1) var<storage, read> vertices: array<vec4<u32>>;
@group(0) @binding(2) var<storage, read> draw_arguments: array<u32>;
@group(0) @binding(3) var<storage, read_write> statistics: array<atomic<u32>>;
@group(0) @binding(4) var<uniform> params: StatisticsParameters;

fn add_count(index: u32, count: u32) {
    if count == 0u { return; }
    let word = 2u * index;
    let previous = atomicAdd(&statistics[word], count);
    if previous > 0xffffffffu - count {
        atomicAdd(&statistics[word + 1u], 1u);
    }
}

@compute @workgroup_size(1)
fn measure_passthrough() {
    let shaded = draw_arguments[0];
    var accepted = shaded;
    if params.frontend.y != 0u {
        accepted = draw_arguments[4];
    }
    add_count(0u, accepted);
    add_count(1u, shaded / params.frontend.x);
    add_count(2u, shaded);
}

@compute @workgroup_size(64)
fn measure_geometry(@builtin(global_invocation_id) id: vec3<u32>, @builtin(num_workgroups) grid: vec3<u32>) {
    let invocation = id.x + id.y * grid.x * 64u;
    if invocation >= params.expansion.x { return; }
    let has_frontend = params.frontend.z != 0u;
    let assembled = params.frontend.w != 0u;
    if invocation == 0u && has_frontend && assembled {
        add_count(0u, draw_arguments[4]);
    }
    let count = counts[invocation];
    if (count & 0x80000000u) == 0u { return; }
    if has_frontend && invocation % params.frontend.x == 0u {
        if !assembled { add_count(0u, params.frontend.y); }
        add_count(1u, 1u);
        add_count(2u, params.frontend.y);
    }
    add_count(3u, 1u);
    var strip = array<u32, 4>();
    var primitives = 0u;
    let first = invocation * params.expansion.y;
    for (var index = 0u; index < (count & 0x7fffffffu); index += 1u) {
        let emitted = vertices[(first + index) * (params.expansion.z + 1u)];
        let stream = emitted.y;
        strip[stream] = select(strip[stream], 0u, emitted.x != 0u) + 1u;
        primitives += u32(strip[stream] >= params.expansion.w);
    }
    add_count(4u, primitives);
}
