//! Resolve descriptors at the same submission boundary as ordinary SRVs.
//! Repeated views share a layer. The selector map uses zero for null.
use super::*;
use crate::graphics::modern::BufferMemory;
use std::collections::HashMap;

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
        let stride = if array { 8 } else { 4 };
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
        let mut capacity = None;
        let mut indices = HashMap::new();
        let mut null_format = None;
        for (row, entry) in rows.chunks_exact_mut(stride).zip(span) {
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
                    let mapping = std::mem::take(&mut range.components);
                    let routes = mapping.bits() ^ ComponentMapping::default().bits();
                    let key = (
                        Rc::as_ptr(&texture.color),
                        range.mip,
                        range.layer,
                        range.layers,
                    );
                    let base = if let Some(&(index, base)) = indices.get(&key) {
                        let (_, previous): &(Texture, SampleRange) = &layers[index];
                        if *previous != range {
                            return Err(Error::UNSUPPORTED);
                        }
                        base
                    } else {
                        let base = planes / faces;
                        // Multisample array views occupy one plane per sample.
                        let capacity = *capacity.get_or_insert_with(|| {
                            table.layer_limit(&texture, range.mip).min(u16::MAX.into())
                        });
                        if range.layers > capacity.saturating_sub(planes) {
                            return Err(Error::UNSUPPORTED);
                        }
                        indices.insert(key, (layers.len(), base));
                        planes += range.layers;
                        layers.push((texture, range));
                        base
                    };
                    let selector = (base + 1) | (u32::from(routes) << 16);
                    row[..4].copy_from_slice(&selector.to_le_bytes());
                    if array {
                        row[4..].copy_from_slice(&(range.layers / faces).to_le_bytes());
                    }
                }
                _ => return Err(Error::INVALID_ARGUMENT),
            }
        }
        table.bind_texture_layers(slot + 1, &layers, declared, planes)?;
        table.bind_synthetic_srv(
            slot,
            BufferMemory::new(rows.into()),
            None,
            ComponentMapping::default(),
        )
    }
}
