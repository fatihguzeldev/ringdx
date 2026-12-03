@compute @workgroup_size(1)
fn software_draw() {
    software_begin_serial();
    let size = draw_params.scissor.zw - draw_params.scissor.xy;
    for (var y = 0u; y < size.y; y++) {
        for (var x = 0u; x < size.x; x++) {
            let passed = software_pixel(vec2<u32>(x, y));
            // Shader UAV accesses inside a pixel follow invocation program order. Publish
            // storage before starting the next pixel, also in this physical invocation.
            storageBarrier();
            software_publish_image_writes();
            if draw_params.draw_state.w != 0u && passed != 0u {
                software_count_samples(passed);
            }
        }
    }
}
