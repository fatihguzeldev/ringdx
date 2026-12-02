@group(0) @binding(0) var native_depth: NATIVE_DEPTH_VIEW;
@group(0) @binding(4) var native_stencil: NATIVE_STENCIL_VIEW;

fn source_depth(pixel: vec2<u32>, width: u32, sample: u32) -> u32 {
    let depth = textureLoad(native_depth, vec2<i32>(pixel), NATIVE_SAMPLE);
    return raster_store_depth(depth, shape.samples.y);
}

fn source_stencil(pixel: vec2<u32>, width: u32, sample: u32) -> u32 {
    return textureLoad(native_stencil, vec2<i32>(pixel), NATIVE_SAMPLE).x & 255u;
}
