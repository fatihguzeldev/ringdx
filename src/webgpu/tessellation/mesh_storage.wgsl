@group(0) @binding(0) var<storage, read> patch_data: array<u32>;
@group(0) @binding(1) var<storage, read_write> points: array<vec4<u32>>;
@group(0) @binding(2) var<storage, read_write> indices: array<u32>;
@group(0) @binding(3) var<storage, read_write> counts: array<vec4<u32>>;
@group(0) @binding(4) var<uniform> params: MeshParams;
@group(0) @binding(5) var<uniform> hull_config: vec4u;

fn patch_word(base: u32, offset: u32) -> u32 {
    return patch_data[base + offset];
}

fn point(mesh: ptr<function, Mesh>, uv: vec2<u32>) {
    points[(*mesh).row * MAX_POINTS + (*mesh).point_count] =
        vec4u(point_coords(uv), (*mesh).row);
    (*mesh).point_count += 1u;
}

fn index(mesh: ptr<function, Mesh>, value: u32) {
    indices[(*mesh).row * MAX_INDICES + (*mesh).index_count] = value;
    (*mesh).index_count += 1u;
}

// The fixed-function stage dispatches one independent invocation per input patch.
@compute @workgroup_size(64)
fn subdivide(@builtin(global_invocation_id) inv: vec3<u32>) {
    if inv.x >= hull_config.x {
        return;
    }
    var mesh = Mesh(inv.x, 0u, 0u);
    let base = inv.x * params.strides.y * 4u;
    fixed_domain(&mesh, base);
    if params.inside.w == 0u {
        for (var at = 0u; at < mesh.point_count; at += 1u) {
            index(&mesh, at);
        }
    }
    counts[inv.x] = vec4<u32>(mesh.point_count, mesh.index_count, 0u, 0u);
}
