@group(0) @binding(10) var<storage, read_write> resident_mesh_pool: array<u32>;
const POOL_MESH_WORDS = 2u * MAX_POINTS + MAX_INDICES;
var<private> resident_base: u32;

fn resident_set_workgroup(group: u32) { resident_base = group * RESIDENT_WORKSPACE_WORDS; }

fn resident_store_point(index: u32, uv: vec2u) {
    let address = resident_base + index * 2u;
    resident_mesh_pool[address] = uv.x;
    resident_mesh_pool[address + 1u] = uv.y;
}
fn resident_load_point(index: u32) -> vec2u {
    let address = resident_base + index * 2u;
    return vec2u(resident_mesh_pool[address], resident_mesh_pool[address + 1u]);
}
fn resident_store_index(index: u32, value: u32) {
    resident_mesh_pool[resident_base + 2u * MAX_POINTS + index] = value;
}
fn resident_load_index(index: u32) -> u32 {
    return resident_mesh_pool[resident_base + 2u * MAX_POINTS + index];
}
