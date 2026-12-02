fn dx_buffer_store_float(source: u32, width: u32, encoding: u32) -> u32 {
    let value = bitcast<f32>(source);
    switch encoding {
        case 0u: { return dx_buffer_texel_encode_mini_float(value, 10u, true); }
        case 2u: { return dx_buffer_texel_encode_snorm(value, width); }
        case 5u: { return dx_buffer_texel_encode_mini_float(value, width - 5u, false); }
        default: { return dx_buffer_texel_encode_unorm(value, dx_buffer_texel_width_mask(width)); }
    }
}
