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
    debug_assert!((1..=TextureUse::LAYER_MASK).contains(&base));
    let routes = indexed_mapping(format, mapping) ^ ComponentMapping::default().bits();
    base | (u32::from(routes) << TextureUse::LAYER_BITS)
}

// Contiguous slices from one backing range can be captured once even
// when many selectors overlap. Never bridge a hole, retain slices from
// another mip range, or merge incompatible typed interpretations.
fn project_slices(
    layers: &mut Vec<(Texture, SampleRange)>,
    rows: &mut [u8],
    stride: usize,
    faces: u32,
) -> u32 {
    let mut groups = HashMap::new();
    let mut order = Vec::with_capacity(layers.len());
    for (index, (texture, range)) in layers.iter().enumerate() {
        let key = (
            Rc::as_ptr(&texture.color),
            range.mip,
            range.levels,
            range.format,
            range.aspect,
        );
        let group = *groups.entry(key).or_insert(index);
        order.push((group, range.layer, index));
    }
    order.sort_unstable();
    let mut bases = vec![0u32; layers.len()];
    let original = std::mem::take(layers);
    let mut previous = None;
    let mut planes = 0;
    for (group, first, index) in order {
        let (texture, range) = &original[index];
        if previous == Some(group)
            && let Some((_, merged)) = layers.last_mut()
            && first <= merged.layer + merged.layers
        {
            let offset = first - merged.layer;
            bases[index] = (planes - merged.layers + offset) / faces + 1;
            let added = (offset + range.layers).saturating_sub(merged.layers);
            planes += added;
            merged.layers += added;
        } else {
            bases[index] = planes / faces + 1;
            planes += range.layers;
            layers.push((texture.clone(), *range));
        }
        previous = Some(group);
    }
    for row in rows.chunks_exact_mut(stride) {
        let ordinal = u32::from_le_bytes(row[..4].try_into().unwrap());
        if ordinal != 0 {
            row[..4].copy_from_slice(&bases[ordinal as usize - 1].to_le_bytes());
        }
    }
    planes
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
        for (index, entry) in span.iter().enumerate() {
            let Some(entry) = entry else { continue };
            match &entry.0 {
                View::Texture {
                    resource,
                    range,
                    write: false,
                } if range.dimension == dimension
                    && (array || volume || range.layers == faces)
                    && range.component() == declared.component =>
                {
                    let texture = resource.upgrade()?;
                    if declared.samples != 0 && declared.samples != texture.sample_count() {
                        continue;
                    }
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
                        range.aspect,
                    );
                    let ordinal = if let Some(&index) = indices.get(&key) {
                        let (_, previous): &(Texture, SampleRange) = &layers[index];
                        if *previous != range {
                            return Err(Error::UNSUPPORTED);
                        }
                        index + 1
                    } else {
                        // At most one million descriptors of 2048 layers.
                        planes += range.layers;
                        indices.insert(key, layers.len());
                        layers.push((texture, range));
                        layers.len()
                    } as u32;
                    let row = &mut rows[index * stride..(index + 1) * stride];
                    // A descriptor index fits in 20 bits. An array slice
                    // base may not, so pack the mapping with its count.
                    if array {
                        row[..4].copy_from_slice(&ordinal.to_le_bytes());
                        let count = selector_word(range.layers / faces, range.format, mapping);
                        row[4..8].copy_from_slice(&count.to_le_bytes());
                    } else {
                        let selector = selector_word(ordinal, range.format, mapping);
                        row[..4].copy_from_slice(&selector.to_le_bytes());
                    }
                    if clamp != 0. {
                        row[stride - 4..].copy_from_slice(&clamp.to_le_bytes());
                    }
                }
                _ => continue,
            }
        }
        drop(indices);
        if array && planes > layers.len() as u32 * faces {
            planes = project_slices(&mut layers, &mut rows, stride, faces);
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
fn indexed_selector_pack_preserves_the_full_descriptor_count() {
    let last = 1_000_000;
    let mapping = ComponentMapping::new(0x1b6d).unwrap();
    let mapped = selector_word(last, PixelFormat::Abgr8888, mapping);
    assert_eq!(mapped & TextureUse::LAYER_MASK, last);
    assert_eq!((mapped >> TextureUse::LAYER_BITS) ^ 0x1688, 0x1b6d);
}
