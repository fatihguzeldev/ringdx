@group(0) @binding(0) var<storage, read> arguments: array<u32>;
@group(0) @binding(1) var<storage, read_write> hull_bounds: array<vec4u, 2>;
@group(0) @binding(2) var<uniform> input: vec4u;

@compute @workgroup_size(1)
fn limit_hull() {
    let vertices = arguments[0];
    let limit = vertices / input.x;
    if input.y != 0u {
        hull_bounds[0].x = min(hull_bounds[0].x, limit);
        hull_bounds[0].w = arguments[3];
        if input.z != 0u { hull_bounds[1].x = arguments[4]; }
    } else {
        let first = hull_bounds[0].w;
        hull_bounds[0].x = min(hull_bounds[0].x, max(first, limit) - first);
        let start = first * input.x;
        hull_bounds[1].x = min(hull_bounds[1].x, vertices - min(start, vertices));
    }
}

@group(0) @binding(3) var<uniform> hull: array<vec4u, 2>;
@group(0) @binding(4) var<uniform> domain: vec4<u32>;
@group(0) @binding(5) var<uniform> params: array<vec4<u32>, 4>;
@group(0) @binding(6) var<storage, read_write> statistics: array<vec2<u32>, 11>;

fn add_count(index: u32, count: u32) {
    let previous = statistics[index];
    let low = previous.x + count;
    statistics[index] = vec2<u32>(low, previous.y + u32(low < previous.x));
}

@compute @workgroup_size(1)
fn count_tessellation() {
    let patches = hull[0].x;
    add_count(0u, hull[1].x);
    add_count(1u, patches);
    add_count(2u, patches * params[3].y);
    add_count(8u, patches);
    add_count(9u, domain.x);
}
