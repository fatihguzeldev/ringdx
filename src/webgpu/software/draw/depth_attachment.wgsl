fn software_read_depth(offset: u32, format: u32, words: u32) -> RasterDepthStencilSample {
    let raw = read_depth_word(offset);
    if words == 2u {
        return RasterDepthStencilSample(raw, read_depth_word(offset + 1u) & 255u);
    }
    let packed_stencil = format == RASTER_DEPTH_D24;
    return RasterDepthStencilSample(
        select(raw, raw & 0xffffffu, packed_stencil),
        select(0u, raw >> 24u, packed_stencil)
    );
}

fn software_write_depth(offset: u32, format: u32, words: u32, value: RasterDepthStencilSample) {
    write_depth_word(offset, value.depth | select(0u, value.stencil << 24u, format == RASTER_DEPTH_D24));
    if words == 2u { write_depth_word(offset + 1u, value.stencil); }
}
