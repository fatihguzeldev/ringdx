use super::{
    ClassLinkage, ComponentType, DownlevelProfile, Input, ShaderError, ShaderStage, SystemValue,
};

const HEADER_BYTES: usize = 32;
const MAX_PARTS: usize = 256;
pub(crate) const MAX_CONTAINER_BYTES: usize = 16 * 1024 * 1024;
const MAX_SEMANTIC_BYTES: usize = 1024;
const AON9_HEADER_BYTES: usize = 36;

pub(super) struct Container<'a> {
    pub program: Chunk<'a>,
    pub aon9: Option<Chunk<'a>>,
    pub input: Vec<Input>,
    pub output: Vec<Input>,
    pub patch: Vec<Input>,
}

#[derive(Clone, Copy)]
pub(super) struct Chunk<'a> {
    pub bytes: &'a [u8],
    pub offset: usize,
}

impl Chunk<'_> {
    pub(super) fn word(self, offset: usize) -> Result<u32, ShaderError> {
        let bytes = self
            .bytes
            .get(offset..offset + 4)
            .ok_or_else(|| ShaderError::invalid(self.offset + offset, "truncated DXBC word"))?;
        Ok(u32::from_le_bytes(bytes.try_into().unwrap()))
    }

    pub(super) fn downlevel_profile(
        self,
        stage: ShaderStage,
    ) -> Result<DownlevelProfile, ShaderError> {
        let legacy_stage = match stage {
            ShaderStage::Vertex => 0xfffe_0200,
            ShaderStage::Pixel => 0xffff_0200,
        };
        let len = self.word(8)? as usize;
        let code = self.word(12)? as usize;
        if self.word(0)? as usize != self.bytes.len()
            || self.word(4)? & !1 != legacy_stage
            || code < AON9_HEADER_BYTES
            || len < 8
            || !code.is_multiple_of(4)
            || !len.is_multiple_of(4)
            || code.checked_add(len) != Some(self.bytes.len())
        {
            return Err(ShaderError::invalid(self.offset, "invalid Aon9 header"));
        }
        // Float, int, bool, sampler and runtime constant remapping tables precede the bytecode.
        let mut ranges = [(0, 0); 5];
        for (index, stride) in [12, 8, 8, 4, 4].into_iter().enumerate() {
            let at = 16 + 4 * index;
            let table = self.word(at)?;
            let count = (table & 0xffff) as usize;
            if count == 0 {
                continue;
            }
            let start = (table >> 16) as usize;
            let end = start + count * stride;
            if start < AON9_HEADER_BYTES || end > code || !start.is_multiple_of(4) {
                return Err(ShaderError::invalid(
                    self.offset + at,
                    "invalid Aon9 mapping table",
                ));
            }
            ranges[index] = (start, end);
        }
        ranges.sort_unstable();
        if ranges.windows(2).any(|pair| pair[0].1 > pair[1].0) {
            return Err(ShaderError::invalid(
                self.offset + 16,
                "overlapping Aon9 mapping tables",
            ));
        }
        let profile = match self.word(code)? ^ legacy_stage {
            0 => DownlevelProfile::Level9_1,
            1 => DownlevelProfile::Level9_3,
            _ => {
                return Err(ShaderError::invalid(
                    self.offset + code,
                    "invalid Aon9 shader version",
                ));
            }
        };
        let mut cursor = code + 4;
        while cursor < self.bytes.len() {
            let token = self.word(cursor)?;
            if token == 0x0000_ffff && cursor + 4 == self.bytes.len() {
                return Ok(profile);
            }
            let payload_words = match token & 0xffff {
                0xffff => break,
                0xfffe => (token >> 16) & 0x7fff,
                _ => (token >> 24) & 15,
            };
            cursor += 4 * (1 + payload_words as usize);
        }
        Err(ShaderError::invalid(
            self.offset + code,
            "invalid Aon9 instruction stream",
        ))
    }
}

type TaggedChunk<'a> = (Chunk<'a>, &'a [u8]);

#[derive(Default)]
pub(super) struct Parts<'a> {
    pub(super) program: Option<TaggedChunk<'a>>,
    pub(super) aon9: Option<TaggedChunk<'a>>,
    input: Option<TaggedChunk<'a>>,
    output: Option<TaggedChunk<'a>>,
    patch: Option<TaggedChunk<'a>>,
    root: Option<TaggedChunk<'a>>,
    interfaces: Option<TaggedChunk<'a>>,
}

pub(crate) fn root_signature(bytes: &[u8]) -> Result<Option<&[u8]>, ShaderError> {
    Ok(Parts::parse(bytes)?.root.map(|(part, _)| part.bytes))
}

impl<'a> Container<'a> {
    pub(super) fn parse(bytes: &'a [u8]) -> Result<Self, ShaderError> {
        let parts = Parts::parse(bytes)?;
        let (program, _) = parts
            .program
            .filter(|(_, tag)| *tag != b"DXIL")
            .ok_or_else(|| ShaderError::unsupported(0, "no tokenized DXBC program"))?;
        Ok(Self {
            program,
            aon9: parts.aon9.map(|(part, _)| part),
            input: parts.input_signature()?,
            output: parts.output_signature()?,
            patch: parts.patch_signature()?,
        })
    }
}

impl<'a> Parts<'a> {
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
        let mut parsed = Self::default();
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
                b"SHDR" | b"SHEX" | b"DXIL" => &mut parsed.program,
                b"Aon9" => &mut parsed.aon9,
                b"ISGN" | b"ISG1" => &mut parsed.input,
                b"OSGN" | b"OSG5" | b"OSG1" => &mut parsed.output,
                b"PCSG" | b"PSG1" => &mut parsed.patch,
                b"IFCE" => &mut parsed.interfaces,
                b"RTS0" => &mut parsed.root,
                _ => continue,
            };
            if entry.replace((part, tag)).is_some() {
                return Err(ShaderError::invalid(offset, "duplicate DXBC shader part"));
            }
        }
        Ok(parsed)
    }

    pub(super) fn class_linkage(&self) -> Result<Option<ClassLinkage>, ShaderError> {
        self.interfaces
            .map(|(part, _)| ClassLinkage::parse(part))
            .transpose()
    }

    pub(super) fn with_specialized_program(
        &self,
        bytes: &[u8],
        program: &[u32],
    ) -> Result<Vec<u8>, ShaderError> {
        self.with_program_and_sample(bytes, program, None)
    }

    pub(super) fn with_program_and_sample(
        &self,
        bytes: &[u8],
        program: &[u32],
        sample: Option<(usize, u32)>,
    ) -> Result<Vec<u8>, ShaderError> {
        let count = self.interfaces.is_some() as usize;
        let container = Chunk { bytes, offset: 0 };
        let parts = container.word(28)? as usize;
        let mut output = vec![0; HEADER_BYTES + 4 * (parts - count)];
        output[..4].copy_from_slice(b"DXBC");
        output[20..24].copy_from_slice(&1u32.to_le_bytes());
        output[28..32].copy_from_slice(&((parts - count) as u32).to_le_bytes());
        let mut slot = HEADER_BYTES;
        for index in 0..parts {
            let start = container.word(HEADER_BYTES + index * 4)? as usize;
            let tag = &bytes[start..start + 4];
            if tag == b"IFCE" {
                continue;
            }
            let offset = output.len().next_multiple_of(4);
            output.resize(offset, 0);
            output[slot..slot + 4].copy_from_slice(&(offset as u32).to_le_bytes());
            slot += 4;
            output.extend_from_slice(if tag == b"DXIL" { b"SHEX" } else { tag });
            if matches!(tag, b"SHEX" | b"SHDR" | b"DXIL") {
                output.extend_from_slice(&((program.len() * 4) as u32).to_le_bytes());
                output.extend(program.iter().flat_map(|word| word.to_le_bytes()));
            } else {
                let end = start + 8 + container.word(start + 4)? as usize;
                output.extend_from_slice(&bytes[start + 4..end]);
                // DXIL addresses SV_SampleIndex by intrinsic. The lowered SHEX
                // input declaration and its ISG1 row must agree on a register.
                if tag == b"ISG1"
                    && let Some((row, register)) = sample
                {
                    let entries = container.word(start + 12)? as usize;
                    let field = offset + 8 + entries + row * 32 + 20;
                    output
                        .get_mut(field..field + 4)
                        .ok_or_else(|| ShaderError::invalid(start, "DXIL sample index row"))?
                        .copy_from_slice(&register.to_le_bytes());
                }
            }
        }
        if output.len() > MAX_CONTAINER_BYTES {
            return Err(ShaderError::unsupported(
                0,
                "specialized DXBC container exceeds byte limit",
            ));
        }
        let length = output.len() as u32;
        output[24..28].copy_from_slice(&length.to_le_bytes());
        Ok(output)
    }

    pub(super) fn patch_signature(&self) -> Result<Vec<Input>, ShaderError> {
        self.patch
            .map_or_else(|| Ok(Vec::new()), |(part, tag)| signature(part, tag))
    }

    pub(super) fn mesh_primitives(&self) -> Result<Vec<Input>, ShaderError> {
        let Some((part, b"PSG1")) = self.patch else {
            return self.patch_signature();
        };
        let [attributes, ..] = signatures(part, b"PSG1", SignatureKind::MeshPrimitives)?;
        Ok(attributes)
    }

    pub(super) fn input_signature(&self) -> Result<Vec<Input>, ShaderError> {
        let (input, tag) = self
            .input
            .ok_or_else(|| ShaderError::invalid(0, "missing DXBC input signature"))?;
        if tag == b"ISG1"
            && let Some((program, b"DXIL")) = self.program
            && program.word(0)? >> 16 == 0
        {
            let [entries, ..] = signatures(input, tag, SignatureKind::DxilPixel)?;
            return Ok(entries);
        }
        signature(input, tag)
    }

    pub(super) fn output_signature(&self) -> Result<Vec<Input>, ShaderError> {
        let [signature, ..] = self.outputs(false)?;
        Ok(signature)
    }

    pub(super) fn outputs(&self, geometry: bool) -> Result<[Vec<Input>; 4], ShaderError> {
        let (output, tag) = self
            .output
            .ok_or_else(|| ShaderError::invalid(0, "missing DXBC output signature"))?;
        signatures(
            output,
            tag,
            if geometry {
                SignatureKind::Geometry
            } else {
                SignatureKind::Stage
            },
        )
    }
}

fn signature(part: Chunk<'_>, tag: &[u8]) -> Result<Vec<Input>, ShaderError> {
    let [signature, ..] = signatures(part, tag, SignatureKind::Stage)?;
    Ok(signature)
}

enum SignatureKind {
    DxilPixel,
    Stage,
    Geometry,
    MeshPrimitives,
}

fn signatures(
    part: Chunk<'_>,
    tag: &[u8],
    kind: SignatureKind,
) -> Result<[Vec<Input>; 4], ShaderError> {
    let geometry = matches!(kind, SignatureKind::Geometry);
    let count = part.word(0)? as usize;
    let offset = part.word(4)? as usize;
    if offset < 8 || !offset.is_multiple_of(4) || count > if geometry { 512 } else { 128 } {
        return Err(ShaderError::invalid(
            part.offset,
            "invalid DXBC signature header",
        ));
    }
    let extra = usize::from(matches!(tag, b"OSG5" | b"ISG1" | b"OSG1" | b"PSG1")) * 4;
    let precision = usize::from(matches!(tag, b"ISG1" | b"OSG1" | b"PSG1")) * 4;
    let stride = 24 + extra + precision;
    let names = offset
        .checked_add(count * stride)
        .filter(|&end| end <= part.bytes.len())
        .ok_or_else(|| ShaderError::invalid(part.offset, "truncated DXBC signature entries"))?;
    let mut streams: [Vec<Input>; 4] = Default::default();
    for index in 0..count {
        let entry = offset + index * stride + extra;
        let at = part.offset + entry;
        let stream = if extra != 0 {
            part.word(entry - 4)? as usize
        } else {
            0
        };
        if stream >= 4 || !geometry && stream != 0 {
            return Err(ShaderError::unsupported(at, "DXBC signature stream"));
        }
        let result = &mut streams[stream];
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
        // SV_CullPrimitive has no user register. Only the mesh primitive
        // signature can carry this special scalar, consumed before linking.
        let cull = matches!(kind, SignatureKind::MeshPrimitives)
            && part.word(entry + 8)? == 25
            && semantic.eq_ignore_ascii_case("SV_CullPrimitive")
            && semantic_index == 0;
        let system_value = match part.word(entry + 8)? {
            25 if cull => SystemValue::Arbitrary,
            0 if semantic.eq_ignore_ascii_case("SV_Target") => SystemValue::Target,
            0 if semantic.eq_ignore_ascii_case("SV_Depth") => SystemValue::Depth,
            0 if semantic.eq_ignore_ascii_case("SV_DepthGreaterEqual") => {
                SystemValue::DepthGreaterEqual
            }
            0 if semantic.eq_ignore_ascii_case("SV_DepthLessEqual") => SystemValue::DepthLessEqual,
            0 if semantic.eq_ignore_ascii_case("SV_StencilRef") => SystemValue::StencilRef,
            0 if semantic.eq_ignore_ascii_case("SV_Coverage") => SystemValue::Coverage,
            0 if semantic.eq_ignore_ascii_case("SV_InnerCoverage") => SystemValue::InnerCoverage,
            0 if semantic.eq_ignore_ascii_case("SV_PrimitiveID") => SystemValue::PrimitiveId,
            0 if semantic.eq_ignore_ascii_case("SV_GSInstanceID") => {
                SystemValue::GeometryInstanceId
            }
            0 => SystemValue::Arbitrary,
            1 => SystemValue::Position,
            2 => SystemValue::ClipDistance,
            3 => SystemValue::CullDistance,
            4 => SystemValue::RenderTargetArrayIndex,
            5 => SystemValue::ViewportArrayIndex,
            6 => SystemValue::VertexId,
            8 => SystemValue::InstanceId,
            7 => SystemValue::PrimitiveId,
            9 => SystemValue::FrontFace,
            10 => SystemValue::SampleIndex,
            11 | 13 | 15 | 16 if matches!(tag, b"PCSG" | b"PSG1") => SystemValue::TessFactor,
            12 | 14 if matches!(tag, b"PCSG" | b"PSG1") => SystemValue::InsideTessFactor,
            64 => SystemValue::Target,
            65 => SystemValue::Depth,
            66 => SystemValue::Coverage,
            67 => SystemValue::DepthGreaterEqual,
            68 => SystemValue::DepthLessEqual,
            69 => SystemValue::StencilRef,
            70 => SystemValue::InnerCoverage,
            _ => return Err(ShaderError::unsupported(at + 8, "DXBC system semantic")),
        };
        // DXC marks a minimum-precision slot with both its 16-bit
        // component type and the matching precision. Signature registers
        // and the WGSL stage interface still carry full words.
        let minimum = if precision == 0 {
            0
        } else {
            part.word(entry + 24)?
        };
        let component_type = match (part.word(entry + 12)?, minimum) {
            (1, 0) | (4, 5) => ComponentType::Uint,
            (2, 0) | (5, 4) => ComponentType::Sint,
            (3, 0) | (6, 1 | 2) => ComponentType::Float,
            _ => {
                return Err(ShaderError::unsupported(
                    at + 12,
                    "DXBC signature component type",
                ));
            }
        };
        let location = part.word(entry + 16)?;
        let mask = part.word(entry + 20)? as u8;
        let valid_location = match system_value {
            _ if matches!(kind, SignatureKind::MeshPrimitives) && !cull && location == u32::MAX => {
                false
            }
            _ if cull => location == u32::MAX && mask == 1 && component_type == ComponentType::Uint,
            SystemValue::Depth
            | SystemValue::DepthGreaterEqual
            | SystemValue::DepthLessEqual
            | SystemValue::StencilRef => tag.starts_with(b"OS") && location == u32::MAX,
            SystemValue::SampleIndex if matches!(kind, SignatureKind::DxilPixel) => {
                location == u32::MAX
                    && mask == 1
                    && component_type == ComponentType::Uint
                    && semantic_index == 0
                    && semantic.eq_ignore_ascii_case("SV_SampleIndex")
            }
            SystemValue::Coverage => location == u32::MAX,
            SystemValue::InnerCoverage => tag.starts_with(b"IS") && location == u32::MAX,
            SystemValue::PrimitiveId | SystemValue::GeometryInstanceId => {
                location < 32 || tag.starts_with(b"IS") && location == u32::MAX
            }
            _ => location < 32,
        };
        if !valid_location || !(1..=15).contains(&mask) {
            return Err(ShaderError::invalid(
                at + 16,
                "invalid DXBC signature register or mask",
            ));
        }
        if system_value.is_clip_or_cull()
            && (component_type != ComponentType::Float
                || !semantic.eq_ignore_ascii_case(match system_value {
                    SystemValue::ClipDistance => "SV_ClipDistance",
                    _ => "SV_CullDistance",
                }))
        {
            return Err(ShaderError::invalid(
                at,
                "invalid DXBC clip/cull distance signature",
            ));
        }
        if result.iter().any(|other| {
            // Depth, coverage and stencil use separate scalar registers even
            // though all three signature entries carry the same sentinel.
            let overlaps = if location == u32::MAX && tag.starts_with(b"OS") {
                let register = |system| match system {
                    SystemValue::DepthGreaterEqual | SystemValue::DepthLessEqual => {
                        SystemValue::Depth
                    }
                    _ => system,
                };
                register(other.system_value) == register(system_value)
            } else {
                other.mask & mask != 0
            };
            (other.location == location && overlaps)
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
    for signature in &streams {
        let registers = signature
            .iter()
            .filter(|entry| entry.system_value.is_clip_or_cull())
            .fold(0u32, |registers, entry| {
                registers | (1u32 << entry.location)
            });
        if registers.count_ones() > 2 {
            return Err(ShaderError::invalid(
                part.offset,
                "DXBC clip/cull distances exceed two registers",
            ));
        }
    }
    Ok(streams)
}
