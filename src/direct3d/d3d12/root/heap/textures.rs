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
        count: u32,
    ) -> Result<()> {
        let live = self.extent(File::Srv).saturating_sub(start).min(count);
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
                    dimension: TextureDimension::D2,
                    format,
                    ..
                } => {
                    if null_format != Some(*format) {
                        table.write_null_texture(
                            slot + 1,
                            false,
                            TextureDimension::D2Array,
                            *format,
                        )?;
                        null_format = Some(*format);
                    }
                }
                View::Texture {
                    resource, range, ..
                } if range.dimension == TextureDimension::D2 => {
                    let texture = resource.upgrade()?;
                    let key = (Rc::as_ptr(&texture.color), range.mip);
                    let index = if let Some(&index) = indices.get(&key) {
                        let (_, previous): &(Texture, SampleRange) = &layers[index];
                        if previous != range {
                            return Err(Error::UNSUPPORTED);
                        }
                        index
                    } else {
                        let next = layers.len();
                        if next >= table.layer_limit() as usize {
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
        table.bind_texture_layers(slot + 1, &layers)?;
        table.bind_synthetic_srv(
            slot,
            BufferMemory::new(rows.into()),
            None,
            ComponentMapping::default(),
        )
    }
}
