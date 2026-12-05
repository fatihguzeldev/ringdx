use super::{BITS, buffer_image_coord, emit_atomic_page_access, emit_sparse_image_range};
use crate::shaders::dxbc::{PackedTextureStore, StorageTextureUse, TextureComponent};
use std::fmt::Write;

pub(super) fn emit(
    result: &mut String,
    binding: StorageTextureUse,
    store: PackedTextureStore,
    [first, pages]: [u8; 2],
    sparse: bool,
) {
    let slot = binding.slot;
    let shape_index = slot * 2;
    let location_index = shape_index + 1;
    let coord = buffer_image_coord(binding.dimension);
    let bytes = store.bytes;
    let kind = store.kind;
    let [r, g, b, a] = store.widths;
    if sparse {
        emit_sparse_image_range(
            result,
            binding,
            bytes,
            &format!("cs_packed_image_range{slot}"),
        );
    } else {
        let address = if pages == 1 {
            "return vec2<u32>(location.x + row * shape.w + address_byte / 4u, 1u);"
        } else {
            "return vec2<u32>(location.x + (row % location.y) * shape.w + address_byte / 4u, row / location.y + 1u);"
        };
        writeln!(
            result,
            "fn cs_packed_image_range{slot}(address: {BITS}) -> vec2<u32> {{
    let p = {coord};
    let shape = cs_image_metadata[{shape_index}];
    if any(p >= shape.xyz) {{ return vec2<u32>(0u); }}
    let location = cs_image_metadata[{location_index}];
    let row = p.z * shape.y + p.y;
    let address_byte = p.x * {bytes}u;
    {address}
}}"
        )
        .unwrap();
    }
    let shift = if sparse {
        "span.z".to_owned()
    } else {
        format!("((address.x * {bytes}u) & 3u) * 8u")
    };
    let data: Vec<_> = (first..first + pages)
        .map(|group| format!("cs_atomic_image_data{group}"))
        .collect();
    if binding.read {
        let mut semantic = ['x'; 4];
        for (physical, channel) in store.channels.into_iter().enumerate() {
            semantic[channel as usize] = ['x', 'y', 'z', 'w'][physical];
        }
        let semantic: String = semantic.into_iter().collect();
        let (decode, missing_alpha) = match binding.component {
            TextureComponent::Float => (
                format!("bitcast<{BITS}>(raster_decode_float_color(channels, widths, {kind}u))"),
                "0x3f800000u",
            ),
            TextureComponent::Uint => ("raster_decode_uint_color(channels, widths)".into(), "1u"),
            TextureComponent::Sint => (
                format!("bitcast<{BITS}>(raster_decode_sint_color(channels, widths))"),
                "1u",
            ),
        };
        let alpha = if a == 0 { missing_alpha } else { "0u" };
        writeln!(
            result,
            "fn cs_read_image{slot}(address: {BITS}) -> {BITS} {{
    let span = cs_packed_image_range{slot}(address);
    if span.y == 0u {{ return {BITS}(0u, 0u, 0u, {alpha}); }}
    var words = {BITS}(0u);"
        )
        .unwrap();
        emit_atomic_page_access(result, &data, |buffer| {
            (0..bytes.div_ceil(4))
                .map(|word| format!("words[{word}] = atomicLoad(&{buffer}[span.x + {word}u]);"))
                .collect::<Vec<_>>()
                .join(" ")
        });
        if bytes < 4 {
            writeln!(result, "    words.x >>= {shift};").unwrap();
        }
        writeln!(
            result,
            "    let widths = {BITS}({r}u, {g}u, {b}u, {a}u);
    let channels = raster_unpack_color(words, widths);
    let decoded = {decode};
    return decoded.{semantic};
}}"
        )
        .unwrap();
    }
    if !binding.write {
        return;
    }
    let [red, green, blue, alpha] = store
        .channels
        .map(|lane| ['x', 'y', 'z', 'w'][lane as usize]);
    writeln!(
        result,
        "fn cs_write_image{slot}(address: {BITS}, value: {BITS}) {{
    let span = cs_packed_image_range{slot}(address);
    let widths = {BITS}({r}u, {g}u, {b}u, {a}u);
    let bits = value.{red}{green}{blue}{alpha};
    let packed = raster_pack_color(raster_encode_color(bits, widths, {kind}u), widths);"
    )
    .unwrap();
    if bytes < 4 {
        writeln!(
            result,
            "    let shift = {shift};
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
