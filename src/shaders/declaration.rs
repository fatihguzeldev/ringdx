use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use super::{ShaderError, words};

const MAX_ELEMENTS: usize = 16;

#[repr(u8)]
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SemanticUsage {
    Position = 0,
    BlendWeight = 1,
    BlendIndices = 2,
    Normal = 3,
    PointSize = 4,
    TexCoord = 5,
    Tangent = 6,
    Binormal = 7,
    TessFactor = 8,
    PositionT = 9,
    Color = 10,
    Fog = 11,
    Depth = 12,
    Sample = 13,
}

impl SemanticUsage {
    fn parse(value: u8, offset: usize) -> Result<Self, ShaderError> {
        use SemanticUsage::*;
        const USAGES: [SemanticUsage; 14] = [
            Position,
            BlendWeight,
            BlendIndices,
            Normal,
            PointSize,
            TexCoord,
            Tangent,
            Binormal,
            TessFactor,
            PositionT,
            Color,
            Fog,
            Depth,
            Sample,
        ];
        USAGES
            .get(value as usize)
            .copied()
            .ok_or_else(|| ShaderError::invalid(offset, "unknown vertex semantic usage"))
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
pub struct Semantic {
    pub usage: SemanticUsage,
    pub index: u8,
}

impl Semantic {
    pub(super) const fn new(usage: SemanticUsage, index: u8) -> Self {
        Self { usage, index }
    }

    pub(super) fn parse(usage: u8, index: u8, offset: usize) -> Result<Self, ShaderError> {
        if index > 15 {
            return Err(ShaderError::invalid(offset, "semantic index exceeds 15"));
        }
        Ok(Self::new(SemanticUsage::parse(usage, offset)?, index))
    }
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VertexFormat {
    Float1 = 0,
    Float2 = 1,
    Float3 = 2,
    Float4 = 3,
    Color = 4,
    UByte4 = 5,
    Short2 = 6,
    Short4 = 7,
    UByte4N = 8,
    Short2N = 9,
    Short4N = 10,
    UShort2N = 11,
    UShort4N = 12,
    UDec3 = 13,
    Dec3N = 14,
    Float16x2 = 15,
    Float16x4 = 16,
}

impl VertexFormat {
    const FORMATS: [Self; 17] = [
        Self::Float1,
        Self::Float2,
        Self::Float3,
        Self::Float4,
        Self::Color,
        Self::UByte4,
        Self::Short2,
        Self::Short4,
        Self::UByte4N,
        Self::Short2N,
        Self::Short4N,
        Self::UShort2N,
        Self::UShort4N,
        Self::UDec3,
        Self::Dec3N,
        Self::Float16x2,
        Self::Float16x4,
    ];

    fn parse(value: u8, offset: usize) -> Result<Self, ShaderError> {
        Self::FORMATS
            .get(value as usize)
            .copied()
            .ok_or_else(|| ShaderError::invalid(offset, "unknown vertex element format"))
    }

    pub(crate) const fn components(self) -> u8 {
        match self {
            Self::Float1 => 1,
            Self::Float2 | Self::Short2 | Self::Short2N | Self::UShort2N | Self::Float16x2 => 2,
            Self::Float3 | Self::UDec3 | Self::Dec3N => 3,
            _ => 4,
        }
    }
    pub const fn size(self) -> u32 {
        match self {
            Self::Float2 | Self::Short4 | Self::Short4N | Self::UShort4N | Self::Float16x4 => 8,
            Self::Float3 => 12,
            Self::Float4 => 16,
            _ => 4,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
pub struct VertexElement {
    pub stream: u32,
    pub offset: u32,
    pub format: VertexFormat,
    pub semantic: Semantic,
    pub register: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum PatchMethod {
    Interpolate,
    Uv,
    PartialU,
    PartialV,
    CrossUv,
}

#[derive(Clone, Debug, PartialEq)]
pub struct VertexDeclaration {
    elements: Vec<VertexElement>,
    generated: Vec<(Semantic, PatchMethod, Option<VertexElement>)>,
    constants: Vec<(u32, [f32; 4])>,
    bytes: Vec<u8>,
}

impl VertexDeclaration {
    pub fn from_elements(elements: Vec<VertexElement>) -> Result<Self, ShaderError> {
        Self::validate_elements(&elements)?;
        let mut bytes = Vec::with_capacity(8 * (elements.len() + 1));
        for element in &elements {
            bytes.extend_from_slice(&(element.stream as u16).to_le_bytes());
            bytes.extend_from_slice(&(element.offset as u16).to_le_bytes());
            bytes.extend_from_slice(&[
                element.format as u8,
                0,
                element.semantic.usage as u8,
                element.semantic.index,
            ]);
        }
        bytes.extend_from_slice(&[255, 0, 0, 0, 17, 0, 0, 0]);
        Ok(Self {
            elements,
            generated: Vec::new(),
            constants: Vec::new(),
            bytes,
        })
    }

    pub fn decode_d3d8(bytes: &[u8]) -> Result<Self, ShaderError> {
        let data = words(bytes, 1024)?;
        let mut elements = Vec::new();
        let mut generated = Vec::new();
        let mut tessellator = false;
        let mut constants = Vec::new();
        let mut constant_indices = BTreeSet::new();
        let mut offsets = [0u32; 16];
        let mut stream = None;
        let mut cursor = 0;
        while let Some(&token) = data.get(cursor) {
            let offset = cursor * 4;
            cursor += 1;
            match token >> 29 {
                0 if token == 0 => {}
                1 if token == 0x3000_0000 => {
                    tessellator = true;
                    stream = None;
                }
                1 if token & !0xe000_000f == 0 => {
                    tessellator = false;
                    stream = Some(token & 15);
                }
                2 => {
                    let stream = stream.ok_or_else(|| {
                        ShaderError::invalid(offset, "vertex data before stream selection")
                    })?;
                    let stream_offset = &mut offsets[stream as usize];
                    if token & 0x1000_0000 != 0 {
                        let count = (token >> 16) & 15;
                        if token & !0xf00f_0000 != 0 || count == 0 {
                            return Err(ShaderError::invalid(offset, "invalid vertex skip token"));
                        }
                        *stream_offset += count * 4;
                        continue;
                    }
                    let format_code = ((token >> 16) & 15) as u8;
                    if token & !0xe00f_001f != 0 || format_code > 7 {
                        return Err(ShaderError::invalid(
                            offset,
                            "invalid Direct3D 8 vertex element",
                        ));
                    }
                    let register = token & 31;
                    let semantic = legacy_semantic(register, offset)?;
                    let format = VertexFormat::parse(format_code, offset)?;
                    elements.push(VertexElement {
                        stream,
                        offset: *stream_offset,
                        format,
                        semantic,
                        register: Some(register),
                    });
                    *stream_offset += format.size();
                }
                3 if tessellator => {
                    let target = token & 31;
                    let semantic = legacy_semantic(target, offset)?;
                    let (method, source, format) = if token & !31 == 0x7001_0000 {
                        (PatchMethod::Uv, None, VertexFormat::Float2)
                    } else if token & !0x00f0_001f == 0x6002_0000 {
                        let input = (token >> 20) & 15;
                        let source = elements
                            .iter()
                            .find(|e| e.register == Some(input))
                            .copied()
                            .filter(|e| e.format == VertexFormat::Float3)
                            .ok_or_else(|| {
                                ShaderError::invalid(
                                    offset,
                                    "tessellated normal needs a three-component source",
                                )
                            })?;
                        (PatchMethod::CrossUv, Some(source), VertexFormat::Float3)
                    } else {
                        return Err(ShaderError::invalid(offset, "invalid tessellator token"));
                    };
                    generated.push((
                        VertexElement {
                            stream: 0,
                            offset: 0,
                            semantic,
                            format,
                            register: Some(target),
                        },
                        method,
                        source,
                    ));
                }
                4 => {
                    let count = (token >> 25) & 15;
                    let start = token & 127;
                    if token & !0xfe00_007f != 0 || count == 0 || start + count > 96 {
                        return Err(ShaderError::invalid(
                            offset,
                            "invalid declaration constant range",
                        ));
                    }
                    let end = cursor + count as usize * 4;
                    let values = data.get(cursor..end).ok_or_else(|| {
                        ShaderError::invalid(offset, "truncated declaration constants")
                    })?;
                    for (index, value) in values.chunks_exact(4).enumerate() {
                        let register = start + index as u32;
                        if !constant_indices.insert(register) {
                            return Err(ShaderError::invalid(
                                offset,
                                "overlapping declaration constants",
                            ));
                        }
                        constants.push((
                            register,
                            std::array::from_fn(|channel| f32::from_bits(value[channel])),
                        ));
                    }
                    cursor = end;
                }
                5 => {
                    return Err(ShaderError::unsupported(
                        offset,
                        "driver-specific declaration extension",
                    ));
                }
                7 if token == u32::MAX && cursor == data.len() => {
                    let generated = append_generated(&mut elements, generated)?;
                    Self::validate_elements(&elements)?;
                    return Ok(Self {
                        elements,
                        generated,
                        constants,
                        bytes: bytes.to_vec(),
                    });
                }
                _ => {
                    return Err(ShaderError::invalid(
                        offset,
                        "reserved or misplaced declaration token",
                    ));
                }
            }
        }
        Err(ShaderError::invalid(
            bytes.len(),
            "missing declaration terminator",
        ))
    }

    pub fn decode_d3d9(bytes: &[u8]) -> Result<Self, ShaderError> {
        if !bytes.len().is_multiple_of(8) || bytes.len() / 8 > MAX_ELEMENTS + 1 {
            return Err(ShaderError::invalid(0, "invalid vertex declaration size"));
        }
        let mut generated = Vec::new();
        let mut elements = Vec::new();
        for (index, entry) in bytes.chunks_exact(8).enumerate() {
            let offset = index * 8;
            if entry == [255, 0, 0, 0, 17, 0, 0, 0] && offset + 8 == bytes.len() {
                let generated = append_generated(&mut elements, generated)?;
                Self::validate_elements(&elements)?;
                return Ok(Self {
                    elements,
                    generated,
                    constants: Vec::new(),
                    bytes: bytes.to_vec(),
                });
            }
            let method = match entry[5] {
                0 => PatchMethod::Interpolate,
                1 => PatchMethod::PartialU,
                2 => PatchMethod::PartialV,
                3 => PatchMethod::CrossUv,
                4 => PatchMethod::Uv,
                _ => {
                    return Err(ShaderError::unsupported(
                        offset,
                        "vertex displacement map method",
                    ));
                }
            };
            let stream = u32::from(u16::from_le_bytes([entry[0], entry[1]]));
            let start = u32::from(u16::from_le_bytes([entry[2], entry[3]]));
            let semantic = Semantic::parse(entry[6], entry[7], offset)?;
            let format = if method == PatchMethod::Uv {
                if entry[4] != 17 || stream != 0 || start != 0 {
                    return Err(ShaderError::invalid(
                        offset,
                        "generated patch coordinates require an unused input",
                    ));
                }
                VertexFormat::Float2
            } else {
                VertexFormat::parse(entry[4], offset)?
            };
            let elem = VertexElement {
                stream,
                offset: start,
                format,
                semantic,
                register: None,
            };
            match method {
                PatchMethod::Interpolate => elements.push(elem),
                PatchMethod::Uv => generated.push((elem, method, None)),
                _ => {
                    if format != VertexFormat::Float3
                        || !matches!(
                            semantic.usage,
                            SemanticUsage::Position
                                | SemanticUsage::Normal
                                | SemanticUsage::BlendWeight
                                | SemanticUsage::TexCoord
                        )
                    {
                        return Err(ShaderError::invalid(
                            offset,
                            "patch derivative requires a supported three-component input",
                        ));
                    }
                    generated.push((elem, method, Some(elem)));
                }
            }
        }
        Err(ShaderError::invalid(
            bytes.len(),
            "missing declaration terminator",
        ))
    }

    fn validate_elements(elements: &[VertexElement]) -> Result<(), ShaderError> {
        if elements.is_empty() || elements.len() > MAX_ELEMENTS {
            return Err(ShaderError::invalid(
                0,
                "vertex declaration needs 1 to 16 elements",
            ));
        }
        let mut semantic_set = BTreeSet::new();
        let mut register_set = BTreeSet::new();
        for (index, element) in elements.iter().enumerate() {
            let offset = index * 8;
            if element.stream >= 16
                || element.offset > u32::from(u16::MAX)
                || !element.offset.is_multiple_of(4)
                || element.semantic.index > 15
            {
                return Err(ShaderError::invalid(
                    offset,
                    "invalid stream, offset, or semantic index",
                ));
            }
            if !semantic_set.insert(element.semantic) {
                return Err(ShaderError::invalid(offset, "duplicate vertex semantic"));
            }
            if let Some(register) = element.register
                && (register >= 16 || !register_set.insert(register))
            {
                return Err(ShaderError::invalid(
                    offset,
                    "duplicate or unavailable vertex register",
                ));
            }
        }
        Ok(())
    }

    pub(crate) fn patch_method(&self, elem: VertexElement) -> (PatchMethod, Option<VertexElement>) {
        self.generated
            .iter()
            .find(|(semantic, _, _)| *semantic == elem.semantic)
            .map_or(
                (PatchMethod::Interpolate, Some(elem)),
                |(_, method, source)| (*method, *source),
            )
    }
    pub(crate) fn needs_tessellation(&self) -> bool {
        !self.generated.is_empty()
    }

    pub fn elements(&self) -> &[VertexElement] {
        &self.elements
    }

    pub fn constants(&self) -> &[(u32, [f32; 4])] {
        &self.constants
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

// Generated fields are appended to the physical layout for tessellated GPU streams.
fn append_generated(
    elements: &mut Vec<VertexElement>,
    generated: Vec<(VertexElement, PatchMethod, Option<VertexElement>)>,
) -> Result<Vec<(Semantic, PatchMethod, Option<VertexElement>)>, ShaderError> {
    let mut methods = Vec::new();
    let mut offset = elements
        .iter()
        .filter(|e| e.stream == 0)
        .map(|e| e.offset + e.format.size())
        .max()
        .unwrap_or(0);
    for (mut output, method, source) in generated {
        output.stream = 0;
        output.offset = offset;
        offset += output.format.size();
        if offset > 2048 {
            return Err(ShaderError::unsupported(
                0,
                "generated patch stream exceeds the vertex stride limit",
            ));
        }
        methods.push((output.semantic, method, source));
        elements.push(output);
    }
    Ok(methods)
}
fn legacy_semantic(register: u32, offset: usize) -> Result<Semantic, ShaderError> {
    use SemanticUsage::*;
    Ok(match register {
        0 => Semantic::new(Position, 0),
        1 => Semantic::new(BlendWeight, 0),
        2 => Semantic::new(BlendIndices, 0),
        3 => Semantic::new(Normal, 0),
        4 => Semantic::new(PointSize, 0),
        5 => Semantic::new(Color, 0),
        6 => Semantic::new(Color, 1),
        7..=14 => Semantic::new(TexCoord, (register - 7) as u8),
        15 => Semantic::new(Position, 1),
        _ => {
            return Err(ShaderError::unsupported(
                offset,
                "vertex declaration register beyond v15",
            ));
        }
    })
}
