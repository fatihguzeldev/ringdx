@group(0) @binding(0) var<storage, read_write> counts: array<vec4<u32>>;
struct FinishParams {
    strides: vec4<u32>,
    edges: vec4<u32>,
    inside: vec4<u32>,
    draw: vec4<u32>,
}

@group(0) @binding(1) var<uniform> params: FinishParams;
@group(0) @binding(2) var<storage, read_write> domain_args: vec3<u32>;
@group(0) @binding(3) var<storage, read_write> raster_args: array<u32>;
@group(0) @binding(4) var<storage, read_write> domain_config: array<vec4<u32>, 2>;
@group(0) @binding(10) var<uniform> hull_config: vec4u;

@compute @workgroup_size(1)
fn offsets() {
    var total = vec2<u32>(0u);
    for (var row = 0u; row < params.strides.x; row += 1u) {
        let count = select(vec2<u32>(0u), counts[row].xy, row < hull_config.x);
        counts[row] = vec4<u32>(count, total);
        total += count;
    }
    domain_args = vec3<u32>((total.x + 63u) / 64u, 1u, 1u);
    raster_args[0] = total.y;
    raster_args[1] = 1u;
    raster_args[2] = 0u;
    raster_args[3] = 0u;
    if params.draw.w == 0u { raster_args[4] = hull_config.w; }
    domain_config[0] = vec4<u32>(total.x, 0u, params.strides.z, params.strides.y);
    domain_config[1] = vec4u(hull_config.w, params.draw.yzw);
}

@group(0) @binding(5) var<storage, read> points: array<vec4<u32>>;
@group(0) @binding(6) var<storage, read_write> work: array<vec4<u32>>;

@compute @workgroup_size(64)
fn pack_points(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_index) lane: u32) {
    let record = counts[group.x];
    for (var i = lane; i < record.x; i += 64u) {
        work[record.z + i] = points[group.x * 4225u + i];
    }
}

@group(0) @binding(7) var<storage, read> indices: array<u32>;
@group(0) @binding(8) var<storage, read> domain_output: array<vec4<u32>>;
@group(0) @binding(9) var<storage, read_write> raster: array<vec4<u32>>;

@compute @workgroup_size(64)
fn expand_indices(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_index) lane: u32) {
    let record = counts[group.x];
    for (var i = lane; i < record.y * params.strides.w; i += 64u) {
        let vertex = i / params.strides.w;
        let reg = i % params.strides.w;
        let point = indices[group.x * 24576u + vertex];
        raster[record.w * params.strides.w + i] = domain_output[(record.z + point) * params.strides.w + reg];
        let corners = params.draw.w;
        if corners != 0u && reg == 0u && vertex % corners == 0u {
            raster_args[4u + (record.w + vertex) / corners] = hull_config.w + group.x;
        }
    }
}
