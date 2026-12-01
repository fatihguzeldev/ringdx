use super::transform::{argb, pack_argb};
use super::{Direct3dError, Result};

pub const FVF_VERTEX: u32 = 0x112;
pub const FVF_LVERTEX: u32 = 0x1e2;
pub const FVF_TLVERTEX: u32 = 0x1c4;
const MAX_VERTICES: usize = u16::MAX as usize;

#[derive(Clone, Debug)]
pub struct Stream {
    pub bytes: Vec<u8>,
    pub stride: usize,
}

impl Stream {
    pub(super) fn span(&self, count: usize, width: usize) -> Result<&[u8]> {
        let last = count.checked_sub(1).ok_or(Direct3dError::INVALID_VERTEX)?;
        self.vertex(last, width)?;
        Ok(&self.bytes[..last * self.stride + width])
    }

    fn vertex(&self, index: usize, width: usize) -> Result<&[u8]> {
        if self.stride < width {
            return Err(Direct3dError::INVALID_VERTEX);
        }
        let start = index
            .checked_mul(self.stride)
            .ok_or(Direct3dError::INVALID_VERTEX)?;
        let end = start
            .checked_add(width)
            .ok_or(Direct3dError::INVALID_VERTEX)?;
        self.bytes
            .get(start..end)
            .ok_or(Direct3dError::INVALID_VERTEX)
    }
}

#[derive(Clone, Debug, Default)]
pub struct StridedVertices {
    pub position: Option<Stream>,
    pub normal: Option<Stream>,
    pub diffuse: Option<Stream>,
    pub specular: Option<Stream>,

    pub texture: Vec<Stream>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VertexFormat {
    position_words: usize,
    transformed: bool,
    normal: bool,
    reserved: bool,
    diffuse: bool,
    specular: bool,
    texture_words: [usize; 8],
}

impl VertexFormat {
    pub(super) fn for_version(fvf: u32, version: super::Version) -> Result<Self> {
        if version < super::Version::V7 && (fvf & 0x0e > 4 || fvf >> 16 != 0) {
            return Err(Direct3dError::INVALID_VERTEX);
        }
        Self::new(fvf)
    }
    pub fn new(fvf: u32) -> Result<Self> {
        let position_words = match fvf & 0x0e {
            2 => 3,
            4 => 4,
            6 => 4,
            8 => 5,
            10 => 6,
            12 => 7,
            14 => 8,
            _ => return Err(Direct3dError::INVALID_VERTEX),
        };
        let texture_count = ((fvf >> 8) & 0x0f) as usize;
        let transformed = fvf & 0x0e == 4;
        let reserved = fvf & 0x20 != 0;
        let normal = fvf & 0x10 != 0;
        if texture_count > 8
            || fvf & 0xf001 != 0
            || transformed && normal
            || reserved && fvf != FVF_LVERTEX
        {
            return Err(Direct3dError::INVALID_VERTEX);
        }
        let mut texture_words = [0; 8];
        for (index, slot) in texture_words.iter_mut().enumerate() {
            let encoding = (fvf >> (16 + 2 * index)) & 3;
            if index < texture_count {
                *slot = [2, 3, 4, 1][encoding as usize];
            } else if encoding != 0 {
                return Err(Direct3dError::INVALID_VERTEX);
            }
        }
        Ok(Self {
            position_words,
            transformed,
            normal,
            reserved,
            diffuse: fvf & 0x40 != 0,
            specular: fvf & 0x80 != 0,
            texture_words,
        })
    }

    pub const fn legacy(vertex_type: u32) -> Result<u32> {
        match vertex_type {
            1 => Ok(FVF_VERTEX),
            2 => Ok(FVF_LVERTEX),
            3 => Ok(FVF_TLVERTEX),
            _ => Err(Direct3dError::INVALID_VERTEX_TYPE),
        }
    }

    pub fn size(self) -> usize {
        4 * (self.position_words
            + usize::from(self.normal) * 3
            + usize::from(self.reserved)
            + usize::from(self.diffuse)
            + usize::from(self.specular)
            + self.texture_words.iter().sum::<usize>())
    }

    pub(super) fn decode(
        self,
        data: &[u8],
        count: usize,
        stride: usize,
    ) -> Result<Vec<InputVertex>> {
        self.vertices(data, count, stride)?.collect()
    }

    pub(super) fn vertices(
        self,
        data: &[u8],
        count: usize,
        stride: usize,
    ) -> Result<impl ExactSizeIterator<Item = Result<InputVertex>> + '_> {
        let size = self.size();
        if count > MAX_VERTICES {
            return Err(Direct3dError::TOO_MANY_VERTICES);
        }
        if stride < size {
            return Err(Direct3dError::INVALID_VERTEX);
        }
        let end = (count.saturating_sub(1))
            .checked_mul(stride)
            .and_then(|at| at.checked_add(size));
        if count != 0 && end.is_none_or(|end| end > data.len()) {
            return Err(Direct3dError::INVALID_VERTEX);
        }
        Ok((0..count).map(move |index| self.decode_one(&data[index * stride..][..size])))
    }

    pub(super) fn decode_one(self, data: &[u8]) -> Result<InputVertex> {
        let mut input = InputVertex::new(self.transformed, self.position_words);
        input.texcoord_sizes = self.texture_words.map(|n| n as u8);
        input.position(&data[..self.position_words * 4])?;
        let mut at = self.position_words * 4 + usize::from(self.reserved) * 4;
        if self.normal {
            input.normal = Some(read_vector(&data[at..at + 12])?);
            at += 12;
        }
        if self.diffuse {
            input.diffuse = Some(argb(read_u32(&data[at..])));
            at += 4;
        }
        if self.specular {
            input.specular = Some(argb(read_u32(&data[at..])));
            at += 4;
        }
        for (slot, words) in self.texture_words.into_iter().enumerate() {
            for coord in input.texcoords[slot].iter_mut().take(words) {
                *coord = read_float(&data[at..])?;
                at += 4;
            }
        }
        Ok(input)
    }

    pub(super) fn decode_strided(
        self,
        streams: &StridedVertices,
        count: usize,
    ) -> Result<Vec<InputVertex>> {
        if count > MAX_VERTICES {
            return Err(Direct3dError::TOO_MANY_VERTICES);
        }
        let position = streams
            .position
            .as_ref()
            .ok_or(Direct3dError::INVALID_VERTEX)?;
        let invalid = Direct3dError::INVALID_VERTEX;
        (0..count)
            .map(|index| {
                let mut input = InputVertex::new(self.transformed, self.position_words);
                input.texcoord_sizes = self.texture_words.map(|n| n as u8);
                input.position(position.vertex(index, self.position_words * 4)?)?;
                if self.normal {
                    input.normal = Some(read_vector(
                        streams.normal.as_ref().ok_or(invalid)?.vertex(index, 12)?,
                    )?);
                }
                if self.diffuse {
                    input.diffuse = Some(argb(read_u32(
                        streams.diffuse.as_ref().ok_or(invalid)?.vertex(index, 4)?,
                    )));
                }
                if self.specular {
                    input.specular = Some(argb(read_u32(
                        streams.specular.as_ref().ok_or(invalid)?.vertex(index, 4)?,
                    )));
                }
                for (slot, words) in self
                    .texture_words
                    .into_iter()
                    .enumerate()
                    .take_while(|(_, words)| *words != 0)
                {
                    let texcoords = streams
                        .texture
                        .get(slot)
                        .ok_or(invalid)?
                        .vertex(index, words * 4)?;
                    for (coord, bytes) in input.texcoords[slot]
                        .iter_mut()
                        .zip(texcoords.chunks_exact(4))
                    {
                        *coord = read_float(bytes)?;
                    }
                }
                Ok(input)
            })
            .collect()
    }

    pub(super) fn encode(self, vertex: &InputVertex, output: &mut Vec<u8>) {
        write_vector(&vertex.position[..3], output);
        if self.transformed {
            write_vector(&vertex.position[3..], output);
        } else {
            write_vector(&vertex.weights[..self.position_words - 3], output);
        }
        if self.reserved {
            output.extend_from_slice(&[0; 4]);
        }
        if self.normal {
            write_vector(&vertex.normal.unwrap_or([0.0; 3]), output);
        }
        if self.diffuse {
            output.extend_from_slice(&pack_argb(vertex.diffuse.unwrap_or([1.0; 4])).to_le_bytes());
        }
        if self.specular {
            output.extend_from_slice(&pack_argb(vertex.specular.unwrap_or([0.0; 4])).to_le_bytes());
        }
        for (coords, count) in vertex.texcoords.iter().zip(self.texture_words) {
            write_vector(&coords[..count], output);
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct InputVertex {
    pub position: [f32; 4],
    pub transformed: bool,
    pub normal: Option<[f32; 3]>,
    pub diffuse: Option<[f32; 4]>,
    pub specular: Option<[f32; 4]>,
    pub texcoords: [[f32; 4]; 8],
    pub texcoord_sizes: [u8; 8],
    pub weights: [f32; 5],
    pub weight_count: usize,
}

impl InputVertex {
    pub(super) fn new(transformed: bool, position_words: usize) -> Self {
        Self {
            position: [0.0, 0.0, 0.0, 1.0],
            transformed,
            normal: None,
            diffuse: None,
            specular: None,
            texcoords: [[0.0, 0.0, 0.0, 1.0]; 8],
            texcoord_sizes: [0; 8],
            weights: [0.0; 5],
            weight_count: if transformed { 0 } else { position_words - 3 },
        }
    }

    fn position(&mut self, bytes: &[u8]) -> Result<()> {
        self.position[..3].copy_from_slice(&read_vector::<3>(&bytes[..12])?);
        if self.transformed {
            self.position[3] = read_float(&bytes[12..])?;
            if self.position[3] == 0.0 {
                return Err(Direct3dError::INVALID_VERTEX);
            }
        } else {
            for (slot, word) in self.weights.iter_mut().zip(bytes[12..].chunks_exact(4)) {
                *slot = read_float(word)?;
            }
        }
        Ok(())
    }
}

fn read_u32(bytes: &[u8]) -> u32 {
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

fn read_float(bytes: &[u8]) -> Result<f32> {
    let value = f32::from_bits(read_u32(bytes));
    if value.is_finite() {
        Ok(value)
    } else {
        Err(Direct3dError::INVALID_VERTEX)
    }
}

fn read_vector<const N: usize>(data: &[u8]) -> Result<[f32; N]> {
    let mut value = [0.0; N];
    for (slot, bytes) in value.iter_mut().zip(data.chunks_exact(4)) {
        *slot = read_float(bytes)?;
    }
    Ok(value)
}

fn write_vector(value: &[f32], output: &mut Vec<u8>) {
    for value in value {
        output.extend_from_slice(&value.to_le_bytes());
    }
}
