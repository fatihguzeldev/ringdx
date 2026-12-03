// A batch is visible to the raster pass only after the mesh, projected bounds
// and ordered membership bits have all been produced in the same command buffer.
const SHARED_VERTEX_WORDS = 4u * RESIDENT_DOMAIN_REGISTERS;
const SHARED_PRIMITIVES = MAX_INDICES / 3u;
const SHARED_MASK_WORDS = (SHARED_PRIMITIVES + 31u) / 32u;
const SHARED_BIN_EDGE = 64u;
const SHARED_PRIMITIVE_WORDS = 8u + RASTER_POLYGON_VERTICES * 8u;

var<private> shared_read_vertices: bool;
var<private> shared_primitive: u32;
var<private> shared_patch_base: u32;
var<workgroup> shared_patches: u32;
var<workgroup> shared_domain_points: u32;

fn shared_bin_grid() -> vec2u {
    return (draw_params.scissor.zw - draw_params.scissor.xy + vec2u(SHARED_BIN_EDGE - 1u)) / SHARED_BIN_EDGE;
}

fn shared_header_word() -> u32 { return POOL_MESH_WORDS; }
fn shared_vertices_word() -> u32 { return POOL_MESH_WORDS + 4u; }
fn shared_bounds_word() -> u32 { return shared_vertices_word() + MAX_POINTS * SHARED_VERTEX_WORDS; }
fn shared_masks_word() -> u32 { return shared_bounds_word() + SHARED_PRIMITIVE_WORDS * SHARED_PRIMITIVES; }

fn shared_base(patch_index: u32) -> u32 {
    let grid = shared_bin_grid();
    let words = shared_masks_word() + grid.x * grid.y * SHARED_MASK_WORDS;
    // geometry.x holds the reserved patch slots for this pipeline.
    return arrayLength(&primitive_page.workspace) - (draw_params.geometry.x - patch_index) * words;
}

fn shared_patch_count() -> u32 {
    let rows = primitive_count();
    let instances = primitive_page.arguments[1];
    if rows == 0u || instances == 0u || rows > draw_params.geometry.x / instances { return 0u; }
    return rows * instances;
}

fn shared_primitive_count(base: u32) -> u32 {
    return primitive_page.workspace[base + shared_header_word()];
}

fn shared_vertex(corner: u32, slot: u32) -> vec4u {
    let base = shared_patch_base;
    let id = shared_primitive * RESIDENT_DOMAIN_CORNERS + corner;
    let index = primitive_page.workspace[base + 2u * MAX_POINTS + id];
    let address = base + shared_vertices_word() + index * SHARED_VERTEX_WORDS + 4u * slot;
    if slot >= RESIDENT_DOMAIN_REGISTERS { return vec4u(0u); }
    return vec4u(primitive_page.workspace[address], primitive_page.workspace[address + 1u],
        primitive_page.workspace[address + 2u], primitive_page.workspace[address + 3u]);
}

fn shared_prepare_patch(row: u32, instance: u32) -> u32 {
    if !SOFTWARE_INLINE_INDEXED { return resident_prepare_patch(row, instance); }
    // The input count divided by control-point width is an upper bound on the
    // number of complete patches. Strip cuts can leave reserved slots empty.
    resident_domain_points = 0u;
    for (var index = 0u; index < primitive_page.arguments[0]; index++) {
        if resident_assemble_index(index) && resident_patch_id == row {
            return resident_prepare_mesh(row, instance);
        }
    }
    return 0u;
}

@compute @workgroup_size(SHARED_DOMAIN_LANES)
fn software_shared_mesh(@builtin(local_invocation_index) lane: u32, @builtin(workgroup_id) group: vec3u) {
    if lane == 0u { shared_patches = shared_patch_count(); }
    if group.x >= workgroupUniformLoad(&shared_patches) { return; }
    let base = shared_base(group.x);
    let rows = primitive_count();
    let row = group.x % rows;
    let instance = group.x / rows;
    resident_base = base;
    if lane == 0u {
        let count = shared_prepare_patch(row, instance);
        primitive_page.workspace[base + shared_header_word()] = count;
        shared_domain_points = resident_domain_points;
    }
    // Pooled tessellation writes index/coordinate words in storage, while the
    // control points and patch data are broadcast in workgroup memory.
    storageBarrier();
    let points = workgroupUniformLoad(&shared_domain_points);
    for (var vertex = lane; vertex < points; vertex += SHARED_DOMAIN_LANES) {
        dx_demand_domain(bitcast<vec3f>(point_coords(resident_load_point(vertex))), row);
        for (var slot = 0u; slot < RESIDENT_DOMAIN_REGISTERS; slot++) {
            let address = base + shared_vertices_word() + vertex * SHARED_VERTEX_WORDS + 4u * slot;
            let value = domain_output[slot];
            for (var lane = 0u; lane < 4u; lane++) {
                primitive_page.workspace[address + lane] = value[lane];
            }
        }
    }
}

@compute @workgroup_size(64)
fn software_shared_bounds(@builtin(global_invocation_id) id: vec3u) {
    if id.y >= shared_patch_count() { return; }
    let base = shared_base(id.y);
    if id.x >= shared_primitive_count(base) { return; }
    shared_primitive = id.x;
    shared_patch_base = base;
    shared_read_vertices = true;
    let primitive = software_build_primitive(id.y % primitive_count());
    let address = base + shared_bounds_word() + SHARED_PRIMITIVE_WORDS * id.x;
    let bounds = select(vec4i(1, 1, -1, -1), primitive.bounds, primitive.lengths.x >= 3u);
    for (var lane = 0u; lane < 4u; lane++) {
        primitive_page.workspace[address + lane] = bitcast<u32>(bounds[lane]);
        primitive_page.workspace[address + 4u + lane] = primitive.lengths[lane];
    }
    for (var i = 0u; i < primitive.lengths.x; i++) {
        let vertex = primitive.polygon[i];
        let at = address + 8u * (i + 1u);
        let bits = vec4u(bitcast<vec2u>(vertex.xy), bitcast<u32>(vertex.z), bitcast<u32>(vertex.reciprocal_w));
        for (var lane = 0u; lane < 4u; lane++) {
            primitive_page.workspace[at + lane] = bits[lane];
        }
        for (var lane = 0u; lane < 3u; lane++) {
            primitive_page.workspace[at + 4u + lane] = bitcast<u32>(vertex.weights[lane]);
        }
    }
}

fn shared_projected_primitive(address: u32, bounds: vec4i) -> SoftwarePrimitive {
    var primitive: SoftwarePrimitive;
    primitive.bounds = bounds;
    for (var lane = 0u; lane < 4u; lane++) {
        primitive.lengths[lane] = primitive_page.workspace[address + 4u + lane];
    }
    for (var i = 0u; i < primitive.lengths.x; i++) {
        let at = address + 8u * (i + 1u);
        primitive.polygon[i] = RasterVertex(
            bitcast<vec2i>(vec2u(primitive_page.workspace[at], primitive_page.workspace[at + 1u])),
            bitcast<f32>(primitive_page.workspace[at + 2u]),
            bitcast<f32>(primitive_page.workspace[at + 3u]),
            bitcast<vec3f>(vec3u(primitive_page.workspace[at + 4u],
                primitive_page.workspace[at + 5u], primitive_page.workspace[at + 6u])),
        );
    }
    return primitive;
}

// Each invocation owns one word in one screen bin. Bits are indexed by the
// original primitive order, so parallel construction needs no atomic appends.
@compute @workgroup_size(64)
fn software_shared_bins(@builtin(global_invocation_id) id: vec3u) {
    if id.z >= shared_patch_count() { return; }
    let base = shared_base(id.z);
    let count = shared_primitive_count(base);
    let grid = shared_bin_grid();
    let bin = id.y;
    let word = id.x;
    let first = 32u * word;
    if bin >= grid.x * grid.y || first >= count { return; }
    let origin = vec2u(bin % grid.x, bin / grid.x);
    let lower = vec2i(draw_params.scissor.xy + origin * SHARED_BIN_EDGE) * 256;
    let upper = lower + i32(SHARED_BIN_EDGE) * 256;
    var bits = 0u;
    for (var i = first; i < min(first + 32u, count); i++) {
        let address = base + shared_bounds_word() + SHARED_PRIMITIVE_WORDS * i;
        let lo = bitcast<vec2i>(vec2u(primitive_page.workspace[address], primitive_page.workspace[address + 1u]));
        let hi = bitcast<vec2i>(vec2u(primitive_page.workspace[address + 2u], primitive_page.workspace[address + 3u]));
        if all(lo <= hi) && all(hi >= lower) && all(lo <= upper) {
            bits |= 1u << (i - first);
        }
    }
    primitive_page.workspace[base + shared_masks_word() + bin * SHARED_MASK_WORDS + word] = bits;
}

fn software_shared_pixel(at: vec2u) -> u32 {
    if resident_lane == 0u { shared_patches = shared_patch_count(); }
    let count = workgroupUniformLoad(&shared_patches);
    if count == 0u { return software_pixel(at); }
    let pixel = at + draw_params.scissor.xy;
    if any(pixel >= draw_params.scissor.zw) { return 0u; }
    var state = software_open_pixel(pixel, true);
    let grid = shared_bin_grid();
    let origin = at / SHARED_BIN_EDGE;
    let bin = origin.y * grid.x + origin.x;
    let rows = primitive_count();
    let center = vec2i(pixel) * 256 + 128;
    shared_read_vertices = true;
    for (var patch_index = 0u; patch_index < count; patch_index++) {
        let base = shared_base(patch_index);
        let masks = base + shared_masks_word() + bin * SHARED_MASK_WORDS;
        let words = (shared_primitive_count(base) + 31u) / 32u;
        shared_patch_base = base;
        for (var word = 0u; word < words; word++) {
            var bits = primitive_page.workspace[masks + word];
            while bits != 0u {
                shared_primitive = word * 32u + firstTrailingBit(bits);
                bits &= bits - 1u;
                let address = base + shared_bounds_word() + shared_primitive * SHARED_PRIMITIVE_WORDS;
                let lo = bitcast<vec2i>(vec2u(primitive_page.workspace[address], primitive_page.workspace[address + 1u]));
                let hi = bitcast<vec2i>(vec2u(primitive_page.workspace[address + 2u], primitive_page.workspace[address + 3u]));
                if any(center + 128 < lo) || any(center - 128 > hi) { continue; }
                software_shade_output(shared_projected_primitive(address, vec4i(lo, hi)), patch_index % rows, &state);
            }
        }
    }
    return software_close_pixel(&state);
}
