//! Resolve descriptors at the same submission boundary as ordinary SRVs.
//! Repeated views share a layer. The selector map uses zero for null.
use super::*;
use crate::graphics::modern::BufferMemory;
use std::collections::HashMap;

// Fold missing channels into the existing selector. Constants 4 and 5
// mean 0 and 1, including on border taps and out-of-range loads.
fn indexed_mapping(format: PixelFormat, mapping: ComponentMapping) -> u16 {
    let channels = match format {
        PixelFormat::R8Unorm => 0b0001,
        PixelFormat::Rg8Unorm => 0b0011,
        PixelFormat::Xrgb8888 | PixelFormat::Xrgb8888Srgb => 0b0111,
        PixelFormat::A8Unorm => 0b1000,
        _ => return mapping.bits(),
    };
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
        let array = declared.dimension == dimension;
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
                } if range.dimension == dimension && (array || range.layers == faces) => {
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
                    let routes =
                        indexed_mapping(range.format, mapping) ^ ComponentMapping::default().bits();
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
                        let base = planes / faces;
                        // The low half of each selector holds a one-based layer.
                        // Backing capacity depends on the full set of views.
                        if range.layers > u32::from(u16::MAX) - planes {
                            return Err(Error::UNSUPPORTED);
                        }
                        indices.insert(key, (layers.len(), base));
                        planes += range.layers;
                        layers.push((texture, range));
                        base
                    };
                    let row = &mut rows[index * stride..(index + 1) * stride];
                    let selector = (base + 1) | (u32::from(routes) << 16);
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
