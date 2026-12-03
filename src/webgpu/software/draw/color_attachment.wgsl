fn software_read_color(attachment: SoftwareColorTarget, sample: u32) -> vec4<u32> {
    let offset = attachment.packing.x + sample * attachment.packing.y;
    var packed: vec4<u32>;
    for (var word = 0u; word < attachment.packing.y; word++) {
        packed[word] = read_color_word(offset + word);
    }
    return raster_unpack_color(packed, attachment.widths);
}

fn software_write_color(attachment: SoftwareColorTarget, sample: u32, value: vec4<u32>) {
    let offset = attachment.packing.x + sample * attachment.packing.y;
    let packed = raster_pack_color(value, attachment.widths);
    for (var word = 0u; word < attachment.packing.y; word++) {
        write_color_word(offset + word, packed[word]);
    }
}
