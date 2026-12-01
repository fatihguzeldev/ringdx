use super::{ShaderError, ShaderVersionPolicy};

/// Values match D3DDECLTYPE. D3D8 accepts the first eight formats.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum AttributeFormat {
    Float1,
    Float2,
    Float3,
    Float4,
    D3dColor,
    Ubyte4,
    Short2,
    Short4,
    Ubyte4N,
    Short2N,
    Short4N,
    Ushort2N,
    Ushort4N,
    Udec3,
    Dec3N,
    Float16Two,
    Float16Four,
}
impl AttributeFormat {
    const ALL: [Self; 17] = {
        use AttributeFormat::*;
        [
            Float1,
            Float2,
            Float3,
            Float4,
            D3dColor,
            Ubyte4,
            Short2,
            Short4,
            Ubyte4N,
            Short2N,
            Short4N,
            Ushort2N,
            Ushort4N,
            Udec3,
            Dec3N,
            Float16Two,
            Float16Four,
        ]
    };
    pub const fn components(self) -> usize {
        use AttributeFormat::*;
        match self {
            Float1 => 1,
            Float2 | Short2 | Short2N | Ushort2N | Float16Two => 2,
            Float3 | Udec3 | Dec3N => 3,
            _ => 4,
        }
    }
    pub const fn bytes(self) -> u16 {
        use AttributeFormat::*;
        match self {
            Float4 => 16,
            Float3 => 12,
            Float2 | Short4 | Short4N | Ushort4N | Float16Four => 8,
            _ => 4,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct VertexField {
    pub stream: u8,
    pub offset: u16,
    pub format: AttributeFormat,
    pub usage: u8,
    pub usage_index: u8,
    /// D3D8 assigns the input register in the declaration.
    pub register: Option<u8>,
    /// D3DDECLMETHOD, including patch derivatives and generated UVs.
    pub method: u8,
}
#[derive(Clone, Debug)]
pub struct VertexLayout {
    fields: Vec<VertexField>,
    bytecode: Box<[u8]>,
    constants: Vec<(u8, [f32; 4])>,
}
impl VertexLayout {
    pub fn attributes(&self) -> &[VertexField] {
        &self.fields
    }
    pub fn bytecode(&self) -> &[u8] {
        &self.bytecode
    }
    pub fn initial_constants(&self) -> &[(u8, [f32; 4])] {
        &self.constants
    }
    pub fn stride(&self, stream: u8) -> u32 {
        self.fields
            .iter()
            .filter(|field| field.stream == stream && field.method == 0)
            .map(|field| u32::from(field.offset) + u32::from(field.format.bytes()))
            .max()
            .unwrap_or_default()
    }

    /// Internal layout consumed by ordinary vertex fetch after patch tessellation.
    pub(crate) fn tessellated(&self) -> Self {
        let mut offset = 0;
        let fields = self
            .fields
            .iter()
            .map(|field| {
                let format = match field.method {
                    1..=3 => AttributeFormat::Float3,
                    4 => AttributeFormat::Float2,
                    _ => field.format,
                };
                let physical = VertexField {
                    stream: 0,
                    offset,
                    format,
                    method: 0,
                    ..*field
                };
                offset += format.bytes();
                physical
            })
            .collect();
        Self {
            fields,
            bytecode: Box::default(),
            constants: Vec::new(),
        }
    }

    pub fn from_d3d9(bytes: &[u8]) -> Result<Self, ShaderError> {
        let invalid = ShaderError::invalid;
        if !bytes.len().is_multiple_of(8) || !(16..=65 * 8).contains(&bytes.len()) {
            return Err(invalid(0, "invalid D3DVERTEXELEMENT9 count"));
        }
        let end = bytes.len() - 8;
        if bytes[end..] != [255, 0, 0, 0, 17, 0, 0, 0] {
            return Err(invalid(end, "missing D3DDECL_END"));
        }
        let mut fields = Vec::with_capacity(end / 8);
        let mut seen = [0u16; 14];
        for (index, item) in bytes[..end].chunks_exact(8).enumerate() {
            let at = index * 8;
            let stream = u16::from_le_bytes([item[0], item[1]]);
            let offset = u16::from_le_bytes([item[2], item[3]]);
            let [code, method, usage, usage_index] = item[4..].try_into().unwrap();
            if stream >= 16 || offset % 4 != 0 || usage > 13 || usage_index > 15 || method > 6 {
                return Err(invalid(at, "invalid declaration element"));
            }
            if (usage == 13) != (method >= 5) || usage == 8 && (code != 0 || usage_index != 0) {
                return Err(invalid(at, "invalid tessellation semantic"));
            }
            let mask = 1u16 << usage_index;
            if seen[usage as usize] & mask != 0 {
                return Err(invalid(at, "duplicate vertex usage"));
            }
            seen[usage as usize] |= mask;
            let format = if method == 4 && code == 17 && stream == 0 && offset == 0 {
                AttributeFormat::Float2
            } else {
                *AttributeFormat::ALL
                    .get(code as usize)
                    .ok_or_else(|| invalid(at, "invalid declaration type"))?
            };
            if method == 4 && (code != 17 || stream != 0 || offset != 0)
                || matches!(method, 1..=3)
                    && !matches!(
                        format,
                        AttributeFormat::Float3
                            | AttributeFormat::Float4
                            | AttributeFormat::D3dColor
                            | AttributeFormat::Short4
                            | AttributeFormat::Ubyte4
                    )
            {
                return Err(invalid(at, "invalid tessellator source"));
            }
            if method >= 5 {
                return Err(ShaderError::unsupported(at, "displacement-map declaration"));
            }
            fields.push(VertexField {
                stream: stream as u8,
                offset,
                format,
                usage,
                usage_index,
                register: None,
                method,
            });
        }
        for (i, f) in fields
            .iter()
            .enumerate()
            .filter(|(_, f)| matches!(f.method, 1..=3))
        {
            if !fields.iter().any(|src| {
                src.method == 0
                    && src.stream == f.stream
                    && src.offset == f.offset
                    && (src.format == f.format
                        || (src.format == AttributeFormat::Float4
                            && f.format == AttributeFormat::Float3))
            }) {
                return Err(invalid(
                    i * 8,
                    "patch derivative lacks a compatible source field",
                ));
            }
        }
        if seen[9] & 1 != 0
            && (seen[0] & 1 != 0
                || fields.iter().any(|f| f.stream != 0 || f.method != 0)
                || fields.windows(2).any(|p| p[0].offset >= p[1].offset))
        {
            return Err(invalid(0, "invalid POSITIONT declaration"));
        }
        Ok(Self {
            fields,
            bytecode: bytes.into(),
            constants: vec![],
        })
    }

    pub fn from_fvf(policy: ShaderVersionPolicy, bits: u32) -> Result<Self, ShaderError> {
        use AttributeFormat::*;
        let invalid = || ShaderError::invalid(0, "invalid flexible vertex format");
        let last = bits & 0x9000;
        let position = bits & 0x400e;
        let sets = (bits >> 8) & 15;
        if bits & 0x2001 != 0
            || sets > 8
            || last == 0x9000
            || policy != ShaderVersionPolicy::D3d9 && bits & 0xc000 != 0
            || position == 4 && bits & 0x10 != 0
            || last != 0 && !matches!(position, 6 | 8 | 10 | 12 | 14)
        {
            return Err(invalid());
        }
        let mut records = Vec::new();
        let mut offset = 0u16;
        let mut append = |usage: u8, idx: u8, format: AttributeFormat| {
            records.extend_from_slice(&[0, 0]);
            records.extend_from_slice(&offset.to_le_bytes());
            records.extend_from_slice(&[format as u8, 0, usage, idx]);
            offset += format.bytes();
        };
        match position {
            2 => append(0, 0, Float3),
            4 => append(9, 0, Float4),
            0x4002 => append(0, 0, Float4),
            6 | 8 | 10 | 12 | 14 => {
                append(0, 0, Float3);
                let beta = (position - 4) / 2;
                let indices = match last {
                    0x1000 => Some(Ubyte4),
                    0x8000 => Some(D3dColor),
                    _ if beta == 5 => Some(Float1),
                    _ => None,
                };
                let weights = beta - u32::from(indices.is_some());
                if weights != 0 {
                    append(1, 0, [Float1, Float2, Float3, Float4][weights as usize - 1])
                }
                if let Some(format) = indices {
                    append(2, 0, format)
                }
            }
            _ => return Err(invalid()),
        }
        for (bit, usage, idx, fmt) in [
            (0x10, 3, 0, Float3),
            (0x20, 4, 0, Float1),
            (0x40, 10, 0, D3dColor),
            (0x80, 10, 1, D3dColor),
        ] {
            if bits & bit != 0 {
                append(usage, idx, fmt)
            }
        }
        for slot in 0..sets {
            let size = (bits >> (16 + slot * 2)) & 3;
            append(
                5,
                slot as u8,
                [Float2, Float3, Float4, Float1][size as usize],
            );
        }
        records.extend_from_slice(&[255, 0, 0, 0, 17, 0, 0, 0]);
        Self::from_d3d9(&records)
    }

    pub fn from_d3d8(bytes: &[u8]) -> Result<Self, ShaderError> {
        let invalid = ShaderError::invalid;
        if !bytes.len().is_multiple_of(4) || bytes.len() > 65536 {
            return Err(invalid(0, "invalid declaration length"));
        }
        let mut tokens = bytes
            .chunks_exact(4)
            .map(|v| u32::from_le_bytes(v.try_into().unwrap()))
            .enumerate();
        let mut fields = vec![];
        let mut next = [0u16; 16];
        let mut constants = Vec::new();
        let mut selected = None;
        let mut tessellating = false;
        let mut registers = 0u32;
        while let Some((i, t)) = tokens.next() {
            let at = i * 4;
            if t == u32::MAX {
                if fields.is_empty() || tokens.len() != 0 {
                    return Err(invalid(at, "invalid declaration terminator"));
                }
                return Ok(Self {
                    fields,
                    bytecode: bytes.into(),
                    constants,
                });
            }
            match t >> 29 {
                0 if t == 0 => (),
                1 if t & 0x1fff_fff0 == 0 || t == 0x3000_0000 => {
                    tessellating = t == 0x3000_0000;
                    selected = (!tessellating).then_some((t & 15) as u8);
                }
                2 | 3 => {
                    let reg = (t & 31) as u8;
                    let (stream, offset, format, method) = if t >> 29 == 3 {
                        if !tessellating {
                            return Err(invalid(at, "patch input before tessellator stream"));
                        }
                        if t & !31 == 0x7001_0000 {
                            (0, 0, AttributeFormat::Float2, 4)
                        } else if t & !0x00f0_001f == 0x6002_0000 {
                            let source = ((t >> 20) & 15) as u8;
                            let prior = fields
                                .iter()
                                .find(|f: &&VertexField| {
                                    f.register == Some(source) && f.method == 0
                                })
                                .ok_or_else(|| invalid(at, "missing patch source"))?;
                            if !matches!(
                                prior.format,
                                AttributeFormat::Float3
                                    | AttributeFormat::Float4
                                    | AttributeFormat::D3dColor
                                    | AttributeFormat::Short4
                                    | AttributeFormat::Ubyte4
                            ) {
                                return Err(invalid(at, "invalid patch normal source"));
                            }
                            (prior.stream, prior.offset, prior.format, 3)
                        } else {
                            return Err(invalid(at, "invalid tessellator token"));
                        }
                    } else {
                        let stream =
                            selected.ok_or_else(|| invalid(at, "vertex data lacks a stream"))?;
                        let cursor = &mut next[stream as usize];
                        let code = (t >> 16) & 15;
                        if t & !0x000f_0000 == 0x5000_0000 {
                            *cursor = cursor
                                .checked_add(4 * code as u16)
                                .ok_or_else(|| invalid(at, "stream skip overflow"))?;
                            continue;
                        }
                        if t & !0x0007_001f != 0x4000_0000 {
                            return Err(invalid(at, "unknown stream data token"));
                        }
                        let fmt = AttributeFormat::ALL[code as usize];
                        let start = *cursor;
                        *cursor = cursor
                            .checked_add(fmt.bytes())
                            .ok_or_else(|| invalid(at, "stream offset overflow"))?;
                        (stream, start, fmt, 0)
                    };
                    if reg > 16 || registers & (1 << reg) != 0 {
                        return Err(invalid(at, "invalid or repeated input register"));
                    }
                    registers |= 1 << reg;
                    let (usage, usage_index) = match reg {
                        0..=4 => (reg, 0),
                        5 | 6 => (10, reg - 5),
                        7..=14 => (5, reg - 7),
                        15 => (0, 1),
                        _ => (3, 1),
                    };
                    fields.push(VertexField {
                        stream,
                        offset,
                        format,
                        usage,
                        usage_index,
                        register: Some(reg),
                        method,
                    });
                }
                4 if t & !0x1e00_007f == 0x8000_0000 => {
                    let start = t & 127;
                    let count = (t >> 25) & 15;
                    if count == 0 || start + count > 96 {
                        return Err(invalid(at, "invalid initial constant span"));
                    }
                    for slot in start..start + count {
                        let mut v = [0.; 4];
                        for lane in &mut v {
                            *lane = f32::from_bits(
                                tokens
                                    .next()
                                    .ok_or_else(|| invalid(at, "truncated initial constant"))?
                                    .1,
                            );
                        }
                        constants.push((slot as u8, v));
                    }
                }
                _ => {
                    return Err(ShaderError::unsupported(
                        at,
                        "unrecognized declaration token",
                    ));
                }
            }
        }
        Err(invalid(bytes.len(), "missing D3DVSD_END"))
    }
}
