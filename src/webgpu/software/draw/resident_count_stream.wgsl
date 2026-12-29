// Geometry and tessellation share a mesh within each workgroup. Even lanes
// outside the scissor must participate in every record's assembly barriers.
@group(0) @binding(6) var<storage, read> draw_records: array<u32>;
var<private> stream_arguments: array<u32, 5>;
var<workgroup> stream_count: u32;

fn software_pixel(at: vec2u) -> u32 {
    if resident_lane == 0u {
        stream_count = min(primitive_page.arguments[0], primitive_page.arguments[1]);
    }
    let count = workgroupUniformLoad(&stream_count);
    let stride = primitive_page.arguments[2];
    let first = primitive_page.arguments[3];
    let words = primitive_page.arguments[4];
    var passed = 0u;
    for (var record = 0u; record < count; record++) {
        let base = stream_draw(first + record * stride);
        for (var slot = 0u; slot < words; slot++) {
            stream_arguments[slot] = draw_records[base + slot];
        }
        software_begin_workgroup(resident_lane);
        passed += software_record(at);
        storageBarrier();
    }
    return passed;
}
