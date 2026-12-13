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
    ) -> Result<()> {
        use TextureDimension::*;
        let declared = table.layer_declaration(slot + 1)?;
        let (dimension, faces) = match declared.dimension {
            D1Array => (D1, 1),
            D2Array => (D2, 1),
            D2MsArray => (D2Ms, 1),
            CubeArray => (Cube, 6),
            _ => return Err(Error::INVALID_ARGUMENT),
        };
        let entries = self.entries.borrow();
        let span = entries
            .get(start as usize..(start + live) as usize)
            .ok_or(Error::INVALID_ARGUMENT)?;
        let size = span.len().max(1) * 4;
        let mut rows = Vec::new();
        rows.try_reserve_exact(size)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        rows.resize(size, 0);
        let mut layers = Vec::new();
        let mut indices = HashMap::new();
        let mut null_format = None;
        for (row, entry) in rows.chunks_exact_mut(4).zip(span) {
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
                } if range.dimension == dimension && range.layers == faces => {
                    let texture = resource.upgrade()?;
                    let key = (Rc::as_ptr(&texture.color), range.mip, range.layer);
                    let index = if let Some(&index) = indices.get(&key) {
                        let (_, previous): &(Texture, SampleRange) = &layers[index];
                        if previous != range {
                            return Err(Error::UNSUPPORTED);
                        }
                        index
                    } else {
                        let next = layers.len();
                        // Multisample array views occupy one plane per sample.
                        let capacity = table.layer_limit() / range.layers / texture.sample_count();
                        if next >= capacity as usize {
                            return Err(Error::UNSUPPORTED);
                        }
                        indices.insert(key, next);
                        layers.push((texture, *range));
                        next
                    };
                    row.copy_from_slice(&(index as u32 + 1).to_le_bytes());
                }
                _ => return Err(Error::INVALID_ARGUMENT),
            }
        }
        table.bind_texture_layers(slot + 1, &layers, declared)?;
        table.bind_synthetic_srv(
            slot,
            BufferMemory::new(rows.into()),
            None,
            ComponentMapping::default(),
        )
    }
}
