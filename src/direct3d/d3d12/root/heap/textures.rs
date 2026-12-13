//! Resolve descriptors at the same submission boundary as ordinary SRVs.
//! Repeated views share a layer. The selector map uses zero for null.
use super::*;
use crate::{graphics::modern::BufferMemory, shaders::dxbc::TextureUse};
use std::collections::HashMap;

// Fold missing channels into the existing selector. Constants 4 and 5
// mean 0 and 1, including on border taps and out-of-range loads.
fn indexed_mapping(format: PixelFormat, mapping: ComponentMapping) -> u16 {
    let (_, channels) = format.indexed_sampling();
    if channels == 0xf {
        return mapping.bits();
    }
    let mut bits = mapping.bits();
    for shift in [0, 3, 6, 9] {
        let channel = (bits >> shift) & 7;
        if channel < 4 && channels & (1 << channel) == 0 {
            let constant = 4 + u16::from(channel == 3);
            bits = (bits & !(7 << shift)) | (constant << shift);
        }
    }
    bits
}

fn selector_word(base: u32, format: PixelFormat, mapping: ComponentMapping) -> u32 {
    let routes = indexed_mapping(format, mapping) ^ ComponentMapping::default().bits();
    base | (u32::from(routes) << TextureUse::LAYER_BITS)
}

// Reserve the full span before installing a selector. Zero stays reserved
// for a null descriptor. Cubes use a logical index into consecutive faces.
fn reserve_layers(planes: &mut u32, count: u32, faces: u32) -> Result<u32> {
    let base = *planes / faces;
    *planes = planes
        .checked_add(count)
        .filter(|&end| end > *planes && end <= TextureUse::LAYER_MASK)
        .ok_or(Error::UNSUPPORTED)?;
    Ok(base + 1)
}

impl Heap {
    pub(super) fn bind_texture_array(
        &self,
        table: &ShaderTable,
        start: u32,
        slot: u32,
        live: u32,
        dimension: TextureDimension,
    ) -> Result<()> {
        use TextureDimension::*;
        let declared = table.layer_declaration(slot + 1)?;
        let volume = dimension == D3;
        let array = !volume && declared.dimension == dimension;
        let faces = if matches!(dimension, Cube | CubeArray) {
            6
        } else {
            1
        };
        let mut stride = if array { 8 } else { 4 };
        let mut maximum_clamp = 0f32;
        let entries = self.entries.borrow();
        let span = entries
            .get(start as usize..(start + live) as usize)
            .ok_or(Error::INVALID_ARGUMENT)?;
        let size = span.len().max(1) * stride;
        let mut rows = Vec::new();
        rows.try_reserve_exact(size)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        rows.resize(size, 0);
        let mut layers = Vec::new();
        let mut planes = 0;
        let mut indices = HashMap::new();
        let mut null_format = None;
        for (index, entry) in span.iter().enumerate() {
            let Some(entry) = entry else { continue };
            if entry.file() != File::Srv {
                continue;
            }
            match &entry.0 {
                View::NullTexture {
                    dimension: view,
                    format,
                    ..
                } if *view == dimension => {
                    if null_format != Some(*format) {
                        table.write_null_texture(slot + 1, false, declared.dimension, *format)?;
                        null_format = Some(*format);
                    }
                }
                View::Texture {
                    resource, range, ..
                } if range.dimension == dimension && (array || volume || range.layers == faces) => {
                    let texture = resource.upgrade()?;
                    // Map channels per selector. The backing view can then
                    // share planes across differently swizzled descriptors.
                    let mut range = *range;
                    let clamp = (range.min_lod - range.mip as f32).max(0.);
                    range.min_lod = 0.;
                    if clamp > 0. && maximum_clamp == 0. {
                        // Only a table with an active clamp needs an extra
                        // word. Move prior selectors in place, back to front.
                        rows.try_reserve_exact(span.len() * 4)
                            .map_err(|_| Error::OUT_OF_MEMORY)?;
                        let wide = stride + 4;
                        rows.resize(span.len() * wide, 0);
                        for i in (0..index).rev() {
                            let dest = i * wide;
                            rows.copy_within(i * stride..(i + 1) * stride, dest);
                            rows[dest + stride..dest + wide].fill(0);
                        }
                        stride = wide;
                    }
                    maximum_clamp = maximum_clamp.max(clamp);
                    let mapping = std::mem::take(&mut range.components);
                    let key = (
                        Rc::as_ptr(&texture.color),
                        range.mip,
                        range.levels,
                        range.layer,
                        range.layers,
                        range.format,
                    );
                    let base = if let Some(&(index, base)) = indices.get(&key) {
                        let (_, previous): &(Texture, SampleRange) = &layers[index];
                        if *previous != range {
                            return Err(Error::UNSUPPORTED);
                        }
                        base
                    } else {
                        let base = reserve_layers(&mut planes, range.layers, faces)?;
                        // Volume headers are dense even when depths differ.
                        let base = if volume {
                            layers.len() as u32 + 1
                        } else {
                            base
                        };
                        indices.insert(key, (layers.len(), base));
                        layers.push((texture, range));
                        base
                    };
                    let row = &mut rows[index * stride..(index + 1) * stride];
                    let selector = selector_word(base, range.format, mapping);
                    row[..4].copy_from_slice(&selector.to_le_bytes());
                    if array {
                        row[4..8].copy_from_slice(&(range.layers / faces).to_le_bytes());
                    }
                    if clamp != 0. {
                        row[stride - 4..].copy_from_slice(&clamp.to_le_bytes());
                    }
                }
                _ => return Err(Error::INVALID_ARGUMENT),
            }
        }
        table.bind_texture_layers(slot + 1, &layers, declared, planes, maximum_clamp)?;
        let format = match (array, maximum_clamp > 0.) {
            (false, false) => Some(TypedFormat::R32Uint),
            (true, false) => None,
            (false, true) => Some(TypedFormat::Rg32Uint),
            (true, true) => Some(TypedFormat::Rgb32Uint),
        };
        table.bind_synthetic_srv(
            slot,
            BufferMemory::new(rows.into()),
            format,
            ComponentMapping::default(),
        )
    }
}

#[test]
fn indexed_layer_span_preserves_null_and_the_last_one_based_layer() {
    let mut planes = 0;
    assert_eq!(reserve_layers(&mut planes, 0, 1), Err(Error::UNSUPPORTED));
    assert_eq!(reserve_layers(&mut planes, 65_535, 1), Ok(1));
    assert_eq!(reserve_layers(&mut planes, 1, 1), Ok(65_536));
    let max = 1_048_575;
    assert_eq!(TextureUse::LAYER_MASK, max);
    planes = max - 1;
    assert_eq!(reserve_layers(&mut planes, 2, 1), Err(Error::UNSUPPORTED));
    let last = reserve_layers(&mut planes, 1, 1).unwrap();
    assert_eq!(last, max);
    assert_eq!(reserve_layers(&mut planes, 1, 1), Err(Error::UNSUPPORTED));
    assert_eq!(planes, max);
    let mapping = ComponentMapping::new(0x1b6d).unwrap();
    let mapped = selector_word(last, PixelFormat::Abgr8888, mapping);
    assert_eq!(mapped & TextureUse::LAYER_MASK, max);
    assert_eq!((mapped >> TextureUse::LAYER_BITS) ^ 0x1688, 0x1b6d);
}
