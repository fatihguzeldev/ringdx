// Each pixel owns its ordered raster stream. The pipeline excludes stages with
// externally visible vertex effects, so replay across pixels is safe.
@group(0) @binding(6) var<storage, read> draw_records: array<u32>;
var<private> stream_arguments: array<u32, 5>;

fn load_record(record: u32) {
    let base = stream_draw(primitive_page.arguments[3] + record * primitive_page.arguments[2]);
    for (var slot = 0u; slot < primitive_page.arguments[4]; slot++) {
        stream_arguments[slot] = draw_records[base + slot];
    }
}

fn software_pixel(at: vec2u) -> u32 {
    if any(at >= draw_params.scissor.zw - draw_params.scissor.xy) { return 0u; }
    let count = min(primitive_page.arguments[0], primitive_page.arguments[1]);
    var passed = 0u;
    for (var record = 0u; record < count; record++) {
        load_record(record);
        passed += software_record(at);
    }
    return passed;
}
