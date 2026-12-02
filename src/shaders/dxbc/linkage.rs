use super::{
    ShaderError,
    container::{Chunk, Parts},
};
use std::collections::HashMap;

mod program;
mod program_resources;
pub use program::specialize_class_linkage;

pub(super) const MAX_INTERFACES: u32 = 253;

const MAX_CLASSES: usize = u16::MAX as usize;
const MAX_NAME_BYTES: usize = 1024;
const MAX_NAME_STORAGE: usize = 16 << 20;
const MAX_TABLE_ENTRIES: usize = 1 << 20;
const HEADER_BYTES: usize = 28;

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub struct ClassOffsets {
    pub constant_buffer: u32,
    pub constant_vector: u32,
    pub texture: u32,
    pub sampler: u32,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ClassBinding {
    pub type_id: u32,
    pub offsets: ClassOffsets,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ClassType {
    pub id: u32,
    pub name: String,
    pub constants: u32,
    pub textures: u32,
    pub samplers: u32,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ClassInstance {
    pub name: String,
    pub type_id: u32,
    pub index: u32,
    pub offsets: ClassOffsets,
}

#[derive(Clone, Debug)]
pub struct ClassLinkage {
    pub types: Vec<ClassType>,
    pub instances: Vec<ClassInstance>,
    slot_ends: Vec<u32>,
    tables: Vec<Vec<(u32, u32)>>,
    reserved: ReservedSlots,
}

#[derive(Clone, Copy, Debug, Default)]
struct ReservedSlots {
    textures: u128,
    samplers: u128,
}

impl ClassLinkage {
    pub fn interface_slot_count(&self) -> u32 {
        self.slot_ends.last().copied().unwrap_or_default()
    }

    pub fn default_bindings(&self) -> Option<Vec<ClassBinding>> {
        let mut result = Vec::with_capacity(self.interface_slot_count() as usize);
        let mut types = HashMap::new();
        let mut occupied = self.reserved;
        for (&end, choices) in self.slot_ends.iter().zip(&self.tables) {
            let &(type_id, _) = choices.first()?;
            let ty = self.types.get(type_id as usize)?;
            let offsets = *types.entry(type_id).or_insert_with(|| ClassOffsets {
                texture: reserve_range(
                    &mut occupied.textures,
                    self.reserved.textures,
                    ty.textures,
                    128,
                ),
                sampler: reserve_range(
                    &mut occupied.samplers,
                    self.reserved.samplers,
                    ty.samplers,
                    16,
                ),
                ..ClassOffsets::default()
            });
            result.resize(end as usize, ClassBinding { type_id, offsets });
        }
        Some(result)
    }

    pub fn table_for(&self, slot: u32, type_id: u32) -> Option<u32> {
        let span = self.slot_ends.partition_point(|&end| end <= slot);
        let entries = self.tables.get(span)?;
        let index = entries.binary_search_by_key(&type_id, |&(id, _)| id).ok()?;
        Some(entries[index].1)
    }

    fn resolve(&self, slot: u32, binding: ClassBinding) -> Result<u32, ShaderError> {
        let table = self.table_for(slot, binding.type_id).ok_or_else(|| {
            ShaderError::invalid(0, "class does not implement the DXBC interface")
        })?;
        let ty = &self.types[binding.type_id as usize];
        let offsets = binding.offsets;
        let fits = |base: u32, count: u32, limit| {
            count == 0 || base.checked_add(count).is_some_and(|end| end <= limit)
        };
        if (ty.constants != 0 && offsets.constant_buffer >= 14)
            || !fits(offsets.constant_vector, ty.constants, 4096)
            || !fits(offsets.texture, ty.textures, 128)
            || !fits(offsets.sampler, ty.samplers, 16)
        {
            return Err(ShaderError::invalid(
                0,
                "DXBC class binding extends beyond resources",
            ));
        }
        Ok(table)
    }

    pub(super) fn parse(chunk: Chunk<'_>) -> Result<Self, ShaderError> {
        let instance_count = chunk.word(0)? as usize;
        let type_count = chunk.word(4)? as usize;
        let span_count = chunk.word(8)? as usize;
        let slot_count = chunk.word(12)?;
        let class_start = chunk.word(20)? as usize;
        let span_start = chunk.word(24)? as usize;
        if instance_count > MAX_CLASSES
            || type_count > MAX_CLASSES
            || slot_count > MAX_INTERFACES
            || span_count > slot_count as usize
        {
            return Err(ShaderError::invalid(
                chunk.offset,
                "DXBC class or interface count",
            ));
        }

        let mut names_remaining = MAX_NAME_STORAGE;
        let mut types = Vec::with_capacity(type_count);
        let class_bytes = type_count * 12 + instance_count * 16;
        let records = region(chunk, class_start, class_bytes)?;
        let (type_records, instance_records) = records.split_at(type_count * 12);
        for (id, class) in type_records.chunks_exact(12).enumerate() {
            // FXC writes a reserved 16-bit field after the name. The table IDs use row indexes.
            types.push(ClassType {
                id: id as u32,
                name: name(chunk, u32_at(class, 0), &mut names_remaining)?.into(),
                constants: u16_at(class, 6),
                textures: u16_at(class, 8),
                samplers: u16_at(class, 10),
            });
        }
        let mut instances = Vec::with_capacity(instance_count);
        let mut names = HashMap::new();
        for row in instance_records.chunks_exact(16) {
            let name = name(chunk, u32_at(row, 0), &mut names_remaining)?;
            let type_id = u16_at(row, 4);
            if type_id as usize >= type_count {
                return Err(ShaderError::invalid(
                    chunk.offset,
                    "unknown DXBC class instance type",
                ));
            }
            let index = names.entry(name).or_insert(0);
            instances.push(ClassInstance {
                name: name.into(),
                type_id,
                index: *index,
                offsets: ClassOffsets {
                    constant_buffer: u16_at(row, 8),
                    constant_vector: u16_at(row, 10),
                    texture: u16_at(row, 12) & 127,
                    sampler: u16_at(row, 14) & 15,
                },
            });
            *index += 1;
        }

        let mut tables = Vec::with_capacity(span_count);
        let mut slot_ends = Vec::with_capacity(span_count);
        let mut entries_remaining = MAX_TABLE_ENTRIES;
        let mut end = 0u32;
        for span in region(chunk, span_start, span_count * 16)?.chunks_exact(16) {
            let count = u32_at(span, 0);
            let entries = u32_at(span, 4) as usize;
            end = end
                .checked_add(count)
                .filter(|&next| count != 0 && next <= slot_count)
                .ok_or_else(|| {
                    ShaderError::invalid(chunk.offset, "invalid DXBC class slot span")
                })?;
            if entries > type_count || entries > entries_remaining {
                return Err(ShaderError::invalid(
                    chunk.offset,
                    "invalid DXBC class slot entries",
                ));
            }
            entries_remaining -= entries;
            let ids = region(chunk, u32_at(span, 8) as usize, entries * 2)?;
            let functions = region(chunk, u32_at(span, 12) as usize, entries * 4)?;
            let mut choices = Vec::with_capacity(entries);
            for index in 0..entries {
                let type_id = u16_at(ids, index * 2);
                if type_id as usize >= type_count {
                    return Err(ShaderError::invalid(
                        chunk.offset,
                        "unknown DXBC interface type",
                    ));
                }
                choices.push((type_id, u32_at(functions, index * 4)));
            }
            choices.sort_unstable();
            if choices.windows(2).any(|pair| pair[0].0 == pair[1].0) {
                return Err(ShaderError::invalid(
                    chunk.offset,
                    "duplicate DXBC interface type",
                ));
            }
            slot_ends.push(end);
            tables.push(choices);
        }
        if end != slot_count {
            return Err(ShaderError::invalid(
                chunk.offset,
                "missing DXBC interface slots",
            ));
        }
        Ok(Self {
            types,
            instances,
            tables,
            slot_ends,
            reserved: ReservedSlots::default(),
        })
    }
}

pub fn read_class_linkage(bytes: &[u8]) -> Result<Option<ClassLinkage>, ShaderError> {
    let parts = Parts::parse(bytes)?;
    let Some(mut linkage) = parts.class_linkage()? else {
        return Ok(None);
    };
    if linkage.interface_slot_count() != 0
        && let Some((program, _)) = parts.program
    {
        linkage.reserved = program::reserved_slots(program)?;
    }
    Ok(Some(linkage))
}

fn reserve_range(occupied: &mut u128, reserved: u128, count: u32, capacity: u32) -> u32 {
    if count == 0 || count > capacity {
        return 0;
    }
    let range = u128::MAX >> (128 - count);
    let find = |slots| (0..=capacity - count).find(|&base| slots & (range << base) == 0);
    // Under pressure, two class types may share an offset if their shader resource types match.
    let base = find(*occupied)
        .or_else(|| find(reserved))
        .unwrap_or_default();
    *occupied |= range << base;
    base
}

fn region(chunk: Chunk<'_>, offset: usize, length: usize) -> Result<&[u8], ShaderError> {
    if length == 0 {
        return Ok(&[]);
    }
    if offset >= HEADER_BYTES
        && let Some(bytes) = chunk.bytes.get(offset..offset.saturating_add(length))
    {
        return Ok(bytes);
    }
    Err(ShaderError::invalid(
        chunk.offset,
        "truncated DXBC interface records",
    ))
}

fn name<'a>(chunk: Chunk<'a>, offset: u32, remaining: &mut usize) -> Result<&'a str, ShaderError> {
    let offset = offset as usize;
    let name = chunk
        .bytes
        .get(offset..)
        .filter(|_| offset >= HEADER_BYTES)
        .and_then(|tail| {
            let end = tail
                .iter()
                .take(MAX_NAME_BYTES + 1)
                .position(|&byte| byte == 0)?;
            Some(&tail[..end])
        })
        .filter(|name| !name.is_empty() && name.len() <= *remaining)
        .and_then(|name| std::str::from_utf8(name).ok())
        .ok_or_else(|| ShaderError::invalid(chunk.offset, "invalid DXBC class name"))?;
    *remaining -= name.len();
    Ok(name)
}

fn u16_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from(u16::from_le_bytes(
        bytes[offset..offset + 2].try_into().unwrap(),
    ))
}

fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fxc_interface_slot_span_and_local_type_ids() {
        // IFCE metadata from Microsoft's FXC interface1.dxbc converter fixture.
        let words: [u32; 26] = [
            0,
            2,
            1,
            253,
            76,
            52,
            36,
            0,
            0x2fc9_c852,
            253,
            2,
            76,
            80,
            88,
            0x0001_0000,
            0x0001_0001,
            96,
            0x0001_0000,
            0x0001_0001,
            0x0001_0000,
            0,
            1,
            0x6f63_6553,
            0xab00_646e,
            0x7372_6946,
            0xabab_0074,
        ];
        let bytes = words
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>();
        let linkage = ClassLinkage::parse(Chunk {
            bytes: &bytes,
            offset: 0,
        })
        .unwrap();
        assert_eq!(linkage.interface_slot_count(), 253);
        assert_eq!(linkage.types[0].name, "Second");
        assert_eq!(linkage.types[1].name, "First");
        assert_eq!(linkage.types[1].constants, 1);
        assert_eq!(linkage.types[1].textures, 1);
        assert_eq!(linkage.types[1].samplers, 1);
        assert_eq!(linkage.table_for(0, 0), Some(0));
        assert_eq!(linkage.table_for(252, 1), Some(1));
        assert_eq!(linkage.table_for(253, 1), None);
        assert_eq!(linkage.table_for(0, 2), None);
        assert!(
            ClassLinkage::parse(Chunk {
                bytes: &bytes[..100],
                offset: 0
            })
            .is_err()
        );
    }
}
