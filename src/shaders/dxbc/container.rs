use super::{ComponentType, Input, ShaderError, SystemValue};

const HEADER_BYTES: usize = 32;
const MAX_PARTS: usize = 256;
const MAX_CONTAINER_BYTES: usize = 16 * 1024 * 1024;
const MAX_SEMANTIC_BYTES: usize = 1024;

pub(super) struct Container<'a> {
    pub program: Chunk<'a>,
    pub input: Vec<Input>,
    pub output: Vec<Input>,
}

#[derive(Clone, Copy)]
pub(super) struct Chunk<'a> {
    pub bytes: &'a [u8],
    pub offset: usize,
}

impl Chunk<'_> {
    fn word(self, offset: usize) -> Result<u32, ShaderError> {
        let bytes = self
            .bytes
            .get(offset..offset + 4)
            .ok_or_else(|| ShaderError::invalid(self.offset + offset, "truncated DXBC word"))?;
        Ok(u32::from_le_bytes(bytes.try_into().unwrap()))
    }
}

impl<'a> Container<'a> {
    pub(super) fn parse(bytes: &'a [u8]) -> Result<Self, ShaderError> {
        if bytes.len() > MAX_CONTAINER_BYTES {
            return Err(ShaderError::unsupported(
                0,
                "DXBC container exceeds byte limit",
            ));
        }
        if bytes.get(..4) != Some(b"DXBC") {
            return Err(ShaderError::invalid(0, "missing DXBC signature"));
        }
        let whole = Chunk { bytes, offset: 0 };
        if whole.word(20)? != 1 || whole.word(24)? as usize != bytes.len() {
            return Err(ShaderError::invalid(20, "invalid DXBC header"));
        }
        let count = whole.word(28)? as usize;
        if count > MAX_PARTS {
            return Err(ShaderError::unsupported(
                28,
                "DXBC part count exceeds limit",
            ));
        }
        let table_end = HEADER_BYTES + count * 4;
        let mut parts = Vec::with_capacity(count);
        for index in 0..count {
            let entry = HEADER_BYTES + index * 4;
            let offset = whole.word(entry)? as usize;
            if offset < table_end
                || offset > bytes.len().saturating_sub(8)
                || !offset.is_multiple_of(4)
            {
                return Err(ShaderError::invalid(entry, "invalid DXBC part offset"));
            }
            let start = offset + 8;
            let end = start
                .checked_add(whole.word(offset + 4)? as usize)
                .filter(|&end| end <= bytes.len())
                .ok_or_else(|| ShaderError::invalid(offset + 4, "truncated DXBC part"))?;
            parts.push((offset, start, end));
        }
        parts.sort_unstable_by_key(|p| p.0);
        let mut program = None;
        let mut input = None;
        let mut output = None;
        let mut previous_end = table_end;
        for (offset, start, end) in parts {
            if offset < previous_end {
                return Err(ShaderError::invalid(offset, "overlapping DXBC parts"));
            }
            previous_end = end;
            let part = Chunk {
                bytes: &bytes[start..end],
                offset: start,
            };
            let tag = &bytes[offset..offset + 4];
            let entry = match tag {
                b"SHDR" | b"SHEX" => &mut program,
                b"ISGN" | b"ISG1" => &mut input,
                b"OSGN" | b"OSG5" | b"OSG1" => &mut output,
                _ => continue,
            };
            if entry.replace((part, tag)).is_some() {
                return Err(ShaderError::invalid(offset, "duplicate DXBC shader part"));
            }
        }
        let (program, _) =
            program.ok_or_else(|| ShaderError::unsupported(0, "no tokenized DXBC program"))?;
        let (input, input_tag) =
            input.ok_or_else(|| ShaderError::invalid(0, "missing DXBC input signature"))?;
        let (output, output_tag) =
            output.ok_or_else(|| ShaderError::invalid(0, "missing DXBC output signature"))?;
        Ok(Self {
            program,
            input: signature(input, input_tag)?,
            output: signature(output, output_tag)?,
        })
    }
}

fn signature(part: Chunk<'_>, tag: &[u8]) -> Result<Vec<Input>, ShaderError> {
    let count = part.word(0)? as usize;
    let offset = part.word(4)? as usize;
    if offset < 8 || !offset.is_multiple_of(4) || count > 128 {
        return Err(ShaderError::invalid(
            part.offset,
            "invalid DXBC signature header",
        ));
    }
    let extra = usize::from(matches!(tag, b"OSG5" | b"ISG1" | b"OSG1")) * 4;
    let precision = usize::from(matches!(tag, b"ISG1" | b"OSG1")) * 4;
    let stride = 24 + extra + precision;
    let names = offset
        .checked_add(count * stride)
        .filter(|&end| end <= part.bytes.len())
        .ok_or_else(|| ShaderError::invalid(part.offset, "truncated DXBC signature entries"))?;
    let mut result: Vec<Input> = Vec::with_capacity(count);
    for index in 0..count {
        let entry = offset + index * stride + extra;
        let at = part.offset + entry;
        if extra != 0 && part.word(entry - 4)? != 0 || precision != 0 && part.word(entry + 24)? != 0
        {
            return Err(ShaderError::unsupported(
                at,
                "DXBC signature stream or minimum precision",
            ));
        }
        let name_offset = part.word(entry)? as usize;
        let bytes = part
            .bytes
            .get(name_offset..)
            .filter(|_| name_offset >= names)
            .ok_or_else(|| ShaderError::invalid(at, "invalid DXBC semantic name"))?;
        // Offsets can alias; bound both the scan and the owned copy per entry.
        let prefix = &bytes[..bytes.len().min(MAX_SEMANTIC_BYTES + 1)];
        let Some(end) = prefix.iter().position(|&b| b == 0) else {
            return Err(if bytes.len() > MAX_SEMANTIC_BYTES {
                ShaderError::unsupported(at, "DXBC semantic name exceeds byte limit")
            } else {
                ShaderError::invalid(at, "unterminated DXBC semantic name")
            });
        };
        let name = &prefix[..end];
        if name.is_empty() || !name.iter().all(|&b| b.is_ascii_alphanumeric() || b == b'_') {
            return Err(ShaderError::invalid(at, "invalid DXBC semantic name"));
        }
        let semantic = std::str::from_utf8(name).unwrap().to_owned();
        let semantic_index = part.word(entry + 4)?;
        let system_value = match part.word(entry + 8)? {
            0 if semantic.eq_ignore_ascii_case("SV_Target") => SystemValue::Target,
            0 => SystemValue::Arbitrary,
            1 => SystemValue::Position,
            6 => SystemValue::VertexId,
            8 => SystemValue::InstanceId,
            64 => SystemValue::Target,
            _ => return Err(ShaderError::unsupported(at + 8, "DXBC system semantic")),
        };
        let component_type = match part.word(entry + 12)? {
            1 => ComponentType::Uint,
            2 => ComponentType::Sint,
            3 => ComponentType::Float,
            _ => {
                return Err(ShaderError::unsupported(
                    at + 12,
                    "DXBC signature component type",
                ));
            }
        };
        let location = part.word(entry + 16)?;
        let mask = part.word(entry + 20)? as u8;
        if location >= 32 || !(1..=15).contains(&mask) {
            return Err(ShaderError::invalid(
                at + 16,
                "invalid DXBC signature register or mask",
            ));
        }
        if result.iter().any(|other| {
            (other.location == location && other.mask & mask != 0)
                || (other.semantic_index == semantic_index
                    && other.semantic.eq_ignore_ascii_case(&semantic))
        }) {
            return Err(ShaderError::invalid(
                at,
                "overlapping or duplicate DXBC semantics",
            ));
        }
        result.push(Input {
            semantic,
            semantic_index,
            location,
            component_type,
            mask,
            system_value,
        });
    }
    Ok(result)
}
