@group(0) @binding(0) var<storage, read> draw_count: u32;
@group(0) @binding(1) var<storage, read_write> hull_bounds: vec4<u32>;
@group(0) @binding(2) var<uniform> input_width: vec4<u32>;

@compute @workgroup_size(1)
fn limit_hull() {
    let limit = draw_count / input_width.x;
    let first = hull_bounds.w;
    hull_bounds.x = min(hull_bounds.x, max(first, limit) - first);
}

@group(0) @binding(3) var<uniform> hull: vec4<u32>;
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
    let vertices = hull.x * params[3].y;
    add_count(0u, vertices);
    add_count(1u, hull.x);
    add_count(2u, vertices);
    add_count(8u, hull.x);
    add_count(9u, domain.x);
}
