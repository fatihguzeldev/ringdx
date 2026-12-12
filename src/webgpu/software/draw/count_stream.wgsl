// Each pixel owns its ordered raster stream. The pipeline excludes stages with
// externally visible vertex effects, so replay across pixels is safe.
@group(0) @binding(6) var<storage, read> draw_records: array<u32>;
var<private> stream_arguments: array<u32, 5>;

fn software_pixel(at: vec2u) -> u32 {
    if any(at >= draw_params.scissor.zw - draw_params.scissor.xy) { return 0u; }
    let count = min(primitive_page.arguments[0], primitive_page.arguments[1]);
    let stride = primitive_page.arguments[2];
    let first = primitive_page.arguments[3];
    let words = primitive_page.arguments[4];
    var passed = 0u;
    for (var record = 0u; record < count; record++) {
        let base = first + record * stride;
        for (var slot = 0u; slot < words; slot++) {
            stream_arguments[slot] = draw_records[base + slot];
        }
        passed += software_record(at);
    }
    return passed;
}
