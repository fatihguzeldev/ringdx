//! LLVM bitstream framing used by DXIL. Keep both input and expanded records
//! bounded: a run of abbreviated literal fields may consume no bits at all.
use super::ShaderError;
use std::collections::BTreeMap;

type Result<T> = std::result::Result<T, ShaderError>;

pub(super) struct Record {
    // Function constants and SSA IDs are local to their defining body.
    // The LLVM function blocks follow the order of non-external declarations.
    pub function: Option<u32>,
    pub block: u32,
    pub code: u32,
    pub args: Vec<u64>,
    pub offset: usize,
}

#[derive(Clone, Copy)]
enum Field {
    Literal(u64),
    Fixed(u32),
    Vbr(u32),
    Char,
    Array,
    Blob,
}

struct Reader<'a> {
    data: &'a [u8],
    base: usize,
    bit: usize,
    end: usize,
    budget: usize,
}

impl Reader<'_> {
    fn error(&self) -> ShaderError {
        ShaderError::invalid(self.base + self.bit / 8, "invalid DXIL bitstream")
    }

    fn charge(&mut self, n: usize) -> Result<()> {
        self.budget = self.budget.checked_sub(n).ok_or_else(|| {
            ShaderError::unsupported(self.base + self.bit / 8, "DXIL expansion limit")
        })?;
        Ok(())
    }

    fn bits(&mut self, n: u32) -> Result<u32> {
        if n > 32 || self.bit + n as usize > self.end {
            return Err(self.error());
        }
        let start = self.bit / 8;
        let shift = self.bit % 8;
        self.bit += n as usize;
        let bytes = &self.data[start..self.bit.div_ceil(8)];
        let mut word = [0; 8];
        word[..bytes.len()].copy_from_slice(bytes);
        Ok(((u64::from_le_bytes(word) >> shift) & ((1u64 << n) - 1)) as u32)
    }

    fn vbr(&mut self, n: u32) -> Result<u64> {
        if !(2..=32).contains(&n) {
            return Err(self.error());
        }
        let more = 1 << (n - 1);
        let mut value = 0;
        for shift in (0..64).step_by(n as usize - 1) {
            let word = self.bits(n)?;
            let payload = u64::from(word & (more - 1));
            if payload > u64::MAX >> shift {
                break;
            }
            value |= payload << shift;
            if word & more == 0 {
                return Ok(value);
            }
        }
        Err(self.error())
    }

    fn number(&mut self, n: u32) -> Result<u32> {
        self.vbr(n)?.try_into().map_err(|_| self.error())
    }

    fn abbreviation(&mut self) -> Result<Vec<Field>> {
        let n = self.number(5)? as usize;
        if !(1..=128).contains(&n) {
            return Err(self.error());
        }
        self.charge(n + 4)?;
        let mut fields = Vec::with_capacity(n);
        for i in 0..n {
            let field = if self.bits(1)? == 1 {
                Field::Literal(self.vbr(8)?)
            } else {
                match self.bits(3)? {
                    1 => Field::Fixed(self.number(5)?),
                    2 => Field::Vbr(self.number(5)?),
                    3 if i + 2 == n => Field::Array,
                    4 => Field::Char,
                    5 if i + 1 == n => Field::Blob,
                    _ => return Err(self.error()),
                }
            };
            fields.push(field);
        }
        Ok(fields)
    }

    fn scalar(&mut self, field: Field) -> Result<u64> {
        Ok(match field {
            Field::Literal(value) => value,
            Field::Fixed(n) => self.bits(n)?.into(),
            Field::Vbr(n) => self.vbr(n)?,
            Field::Char => b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789._"
                [self.bits(6)? as usize]
                .into(),
            _ => return Err(self.error()),
        })
    }

    fn record(&mut self, fields: &[Field]) -> Result<(u32, Vec<u64>)> {
        let (&first, rest) = fields.split_first().ok_or_else(|| self.error())?;
        let code = self.scalar(first)?.try_into().map_err(|_| self.error())?;
        self.charge(rest.len() + 6)?;
        let mut args = Vec::new();
        let mut fields = rest.iter().copied();
        while let Some(field) = fields.next() {
            match field {
                Field::Array => {
                    let item = fields.next().ok_or_else(|| self.error())?;
                    let count = self.number(6)? as usize;
                    self.charge(count)?;
                    for _ in 0..count {
                        args.push(self.scalar(item)?);
                    }
                }
                Field::Blob => {
                    let n = self.number(6)? as usize;
                    self.charge(n)?;
                    self.bit = self.bit.next_multiple_of(32);
                    for _ in 0..n {
                        args.push(self.bits(8)?.into());
                    }
                    self.bit = self.bit.next_multiple_of(32);
                }
                _ => args.push(self.scalar(field)?),
            }
        }
        Ok((code, args))
    }

    fn block(&mut self, stream: &mut Stream, block: u32, width: u32, depth: u32) -> Result<()> {
        if depth > 12 || !(2..=32).contains(&width) {
            return Err(self.error());
        }
        let mut local = Vec::new();
        let mut target = None;
        while self.bit < self.end {
            let offset = self.base + self.bit / 8;
            let id = self.bits(width)?;
            match id {
                0 if depth > 0 => {
                    self.bit = self.bit.next_multiple_of(32);
                    return if self.bit == self.end {
                        Ok(())
                    } else {
                        Err(self.error())
                    };
                }
                1 => {
                    self.charge(1)?;
                    let child = self.number(8)?;
                    let bits = self.number(4)?;
                    self.bit = self.bit.next_multiple_of(32);
                    let words = self.bits(32)? as usize;
                    let outer = self.end;
                    if words > (outer - self.bit) / 32 {
                        return Err(self.error());
                    }
                    self.end = self.bit + words * 32;
                    if child == 12 {
                        if block != 8 || stream.function.is_some() {
                            return Err(self.error());
                        }
                        stream.function = Some(stream.functions);
                        stream.functions += 1;
                    }
                    self.block(stream, child, bits, depth + 1)?;
                    if child == 12 {
                        stream.function = None;
                    }
                    self.end = outer;
                }
                2 if block == 0 => {
                    let key = target.ok_or_else(|| self.error())?;
                    stream
                        .shared
                        .entry(key)
                        .or_default()
                        .push(self.abbreviation()?);
                }
                2 => local.push(self.abbreviation()?),
                0 => return Err(self.error()),
                _ => {
                    let fields = if id == 3 {
                        &[Field::Vbr(6), Field::Array, Field::Vbr(6)][..]
                    } else {
                        let shared = stream.shared.get(&block).map_or(&[][..], Vec::as_slice);
                        let i = (id - 4) as usize;
                        shared
                            .get(i)
                            .or_else(|| local.get(i - shared.len()))
                            .ok_or_else(|| self.error())?
                    };
                    let (code, args) = self.record(fields)?;
                    if block == 0 && code == 1 {
                        let [key] = args[..] else {
                            return Err(self.error());
                        };
                        target = Some(key.try_into().map_err(|_| self.error())?);
                    } else {
                        stream.records.push(Record {
                            function: stream.function,
                            block,
                            code,
                            args,
                            offset,
                        });
                    }
                }
            }
        }
        if depth == 0 && self.bit == self.end {
            Ok(())
        } else {
            Err(self.error())
        }
    }
}

#[derive(Default)]
struct Stream {
    function: Option<u32>,
    functions: u32,
    shared: BTreeMap<u32, Vec<Vec<Field>>>,
    records: Vec<Record>,
}

pub(super) fn parse(bytes: &[u8], base: usize) -> Result<Vec<Record>> {
    if bytes.len() > crate::shaders::dxbc::MAX_CONTAINER_BYTES
        || !bytes.starts_with(b"BC\xc0\xde")
        || !bytes.len().is_multiple_of(4)
    {
        return Err(ShaderError::invalid(base, "invalid DXIL bitcode header"));
    }
    let mut reader = Reader {
        data: bytes,
        base,
        bit: 32,
        end: bytes.len() * 8,
        budget: 1 << 20,
    };
    let mut stream = Stream::default();
    reader.block(&mut stream, u32::MAX, 2, 0)?;
    Ok(stream.records)
}

#[cfg(test)]
#[test]
fn rejects_excessive_abbreviation_before_expansion() {
    // DEFINE_ABBREV then an operand count of 0xffff_ffff encoded in VBR5.
    let word = 2 | ((1u64 << 39) - 1) << 2;
    let mut bytes = b"BC\xc0\xde".to_vec();
    bytes.extend(word.to_le_bytes());
    assert!(parse(&bytes, 0).is_err());
}
