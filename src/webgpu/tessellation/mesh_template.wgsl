@group(0) @binding(0) var<storage, read_write> raster_mesh: array<vec4u>;

fn patch_word(base: u32, offset: u32) -> u32 {
    return patch_factors[offset];
}

fn point(mesh: ptr<function, Mesh>, uv: vec2u) {
    raster_mesh[1u + MAX_INDICES + (*mesh).point_count] = vec4u(point_coords(uv), 0u);
    (*mesh).point_count++;
}

fn index(mesh: ptr<function, Mesh>, value: u32) {
    raster_mesh[1u + (*mesh).index_count] = raster_mesh[1u + MAX_INDICES + value];
    (*mesh).index_count++;
}

@compute @workgroup_size(1)
fn prepare_tessellation_mesh() {
    var mesh = Mesh(0u, 0u, 0u);
    fixed_domain(&mesh, 0u);
    if params.inside.w == 0u {
        for (var at = 0u; at < mesh.point_count; at++) {
            index(&mesh, at);
        }
    }
    raster_mesh[0] = vec4u(mesh.index_count, 0u, 0u, 0u);
}
