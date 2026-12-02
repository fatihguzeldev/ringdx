use super::{BITS, buffer_image_coord, emit_atomic_page_access};
use crate::shaders::dxbc::{PackedTextureStore, StorageTextureUse};
use std::fmt::Write;

pub(super) fn emit(
    result: &mut String,
    binding: StorageTextureUse,
    store: PackedTextureStore,
    [first, pages]: [u8; 2],
) {
    let slot = binding.slot;
    let shape_index = slot * 2;
    let location_index = shape_index + 1;
    let coord = buffer_image_coord(binding.dimension);
    let bytes = store.bytes;
    let kind = store.kind;
    let [r, g, b, a] = store.widths;
    let [red, green, blue, alpha] = store.channels.map(|lane| match lane {
        0 => "value.x",
        1 => "value.y",
        2 => "value.z",
        3 => "value.w",
        4 => "0u",
        5 => "0x3f800000u",
        _ => unreachable!("packed texture store channel"),
    });
    let address = if pages == 1 {
        "let span = vec2<u32>(location.x + row * shape.w + address_byte / 4u, 1u);"
    } else {
        "let span = vec2<u32>(location.x + (row % location.y) * shape.w + address_byte / 4u, row / location.y + 1u);"
    };
    writeln!(
        result,
        "fn cs_write_image{slot}(address: {BITS}, value: {BITS}) {{
    let p = {coord};
    let shape = cs_atomic_image_metadata[{shape_index}];
    if any(p >= shape.xyz) {{ return; }}
    let location = cs_atomic_image_metadata[{location_index}];
    let row = p.z * shape.y + p.y;
    let address_byte = p.x * {bytes}u;
    {address}
    let widths = vec4<u32>({r}u, {g}u, {b}u, {a}u);
    let bits = {BITS}({red}, {green}, {blue}, {alpha});
    let packed = raster_pack_color(raster_encode_color(bits, widths, {kind}u), widths);"
    )
    .unwrap();
    let data: Vec<_> = (first..first + pages)
        .map(|group| format!("cs_atomic_image_data{group}"))
        .collect();
    if bytes < 4 {
        writeln!(
            result,
            "    let shift = (address_byte & 3u) * 8u;
    let mask = {}u << shift;
    let replacement = (packed.x << shift) & mask;",
            (1u32 << (bytes * 8)) - 1
        )
        .unwrap();
        emit_atomic_page_access(result, &data, |buffer| {
            format!("let cell = &{buffer}[span.x];
            var previous = atomicLoad(cell);
            loop {{
                let attempt = atomicCompareExchangeWeak(cell, previous, (previous & ~mask) | replacement);
                if attempt.exchanged {{ break; }}
                previous = attempt.old_value;
            }}")
        });
    } else {
        let words = bytes / 4;
        emit_atomic_page_access(result, &data, |buffer| {
            (0..words)
                .map(|lane| format!("atomicStore(&{buffer}[span.x + {lane}u], packed[{lane}]);"))
                .collect::<Vec<_>>()
                .join(" ")
        });
    }
    result.push_str("}\n");
}
