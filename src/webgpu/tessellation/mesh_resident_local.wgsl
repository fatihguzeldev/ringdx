var<workgroup> resident_points: array<vec2u, RESIDENT_POINT_CAPACITY>;
var<workgroup> resident_indices: array<u32, RESIDENT_INDEX_CAPACITY>;

fn resident_store_point(index: u32, uv: vec2u) { resident_points[index] = uv; }
fn resident_load_point(index: u32) -> vec2u { return resident_points[index]; }
fn resident_store_index(index: u32, value: u32) { resident_indices[index] = value; }
fn resident_load_index(index: u32) -> u32 { return resident_indices[index]; }

fn resident_set_workgroup(group: u32) {}
