use super::*;
use miniz_oxide::inflate::{
    TINFLStatus,
    core::{
        DecompressorOxide, decompress, inflate_flags::TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF,
    },
};
use std::borrow::Cow;

struct Input<'a>(&'a [u8]);
impl<'a> Input<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (a, b) = self.0.split_at_checked(n).ok_or(Error::BAD_FILE)?;
        self.0 = b;
        Ok(a)
    }
    fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn string(&mut self) -> Result<&'a str> {
        let n = self.u32()? as usize;
        let s = std::str::from_utf8(self.take(n)?)
            .map_err(|_| Error::BAD_FILE)?
            .trim_end_matches('\0');
        if s.contains('\0') {
            return Err(Error::BAD_FILE);
        }
        Ok(s)
    }
    fn expand(&mut self) -> Result<Vec<u8>> {
        let total = (self.u32()? as usize)
            .checked_sub(16)
            .filter(|n| *n <= MAX_BYTES)
            .ok_or(Error::BAD_FILE)?;
        let mut output = Vec::new();
        while !self.0.is_empty() {
            let raw = self.u16()? as usize;
            let n = self.u16()? as usize;
            let chunk = self.take(n)?.strip_prefix(b"CK").ok_or(Error::BAD_FILE)?;
            let start = output.len();
            if raw == 0 || raw > 32768 || start + raw > total {
                return Err(Error::BAD_FILE);
            }
            output.try_reserve(raw)?;
            output.resize(start + raw, 0);
            // MSZIP may reference the previous 32 KiB of the expanded stream.
            let (status, read, written) = decompress(
                &mut DecompressorOxide::new(),
                chunk,
                &mut output,
                start,
                TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF,
            );
            if status != TINFLStatus::Done || read != chunk.len() || written != raw {
                return Err(Error::BAD_FILE);
            }
        }
        if output.len() != total {
            return Err(Error::BAD_FILE);
        }
        Ok(output)
    }
}

#[derive(Clone, Copy, Debug)]
enum Token<'a> {
    Word(&'a str),
    String(&'a str),
    Progressive(&'a [u8]),
    Num(f64),
    Open,
    Close,
    Guid(u128),
}
const MAX_TOKENS: usize = 4 * 1024 * 1024;
fn binary(bytes: &[u8], wide: bool) -> Result<Vec<Token<'_>>> {
    let mut input = Input(bytes);
    let mut payloads = vec![];
    let mut out = vec![];
    while !input.0.is_empty() {
        if out.len() >= MAX_TOKENS {
            return Err(Error::BAD_FILE);
        }
        match input.u16()? {
            1 => out.push(Token::Word(input.string()?)),
            2 => out.push(Token::String(input.string()?)),
            3 => out.push(Token::Num(input.u32()? as f64)),
            5 => {
                let mut b: [u8; 16] = input.take(16)?.try_into().unwrap();
                b[..4].reverse();
                b[4..6].reverse();
                b[6..8].reverse();
                out.push(Token::Guid(u128::from_be_bytes(b)));
            }
            op @ (6 | 7) => {
                let n = input.u32()? as usize;
                let width = if op == 7 && wide { 8 } else { 4 };
                if n > MAX_TOKENS - out.len() || n > input.0.len() / width {
                    return Err(Error::BAD_FILE);
                }
                out.try_reserve(n)?;
                for _ in 0..n {
                    let value = if op == 6 {
                        input.u32()? as f64
                    } else if wide {
                        f64::from_le_bytes(input.take(8)?.try_into().unwrap())
                    } else {
                        f32::from_bits(input.u32()?) as f64
                    };
                    if !value.is_finite() {
                        return Err(Error::BAD_FILE);
                    }
                    out.push(Token::Num(value));
                }
            }
            // DirectX 6.1 SDK pm_*.x stores an InlineData BINARY
            // descriptor in the token stream and the actual data after
            // TOKEN_BINARYDATA. Offsets include the 16-byte .x header.
            10 if input.0.starts_with(&54u16.to_le_bytes()) => {
                input.take(2)?;
                if input.u16()? != 1
                    || input.string()? != "pmxtox"
                    || input.u16()? != 11
                    || input.u16()? != 254
                {
                    return Err(Error::BAD_PM_DATA);
                }
                let mut offset = || -> Result<usize> {
                    usize::try_from(u64::from_le_bytes(input.take(8)?.try_into().unwrap()))
                        .map_err(|_| Error::BAD_PM_DATA)
                };
                let start = offset()?.checked_sub(16).ok_or(Error::BAD_PM_DATA)?;
                let len = offset()?;
                let end = start.checked_add(len).ok_or(Error::BAD_PM_DATA)?;
                let mime_len = usize::from(input.u16()?);
                if len == 0
                    || mime_len != 0
                        && !input
                            .take(mime_len)?
                            .eq_ignore_ascii_case(b"X-File/progressive-mesh")
                {
                    return Err(Error::BAD_PM_DATA);
                }
                payloads.push(start..end);
                out.push(Token::Progressive(
                    bytes.get(start..end).ok_or(Error::BAD_PM_DATA)?,
                ));
            }
            55 if !payloads.is_empty() => {
                let mut cursor = bytes.len() - input.0.len();
                payloads.sort_unstable_by_key(|r| r.start);
                for range in payloads.drain(..) {
                    if range.start != cursor {
                        return Err(Error::BAD_PM_DATA);
                    }
                    cursor = range.end;
                }
                if cursor != bytes.len() {
                    return Err(Error::BAD_PM_DATA);
                }
                break;
            }
            10 => out.push(Token::Open),
            11 => out.push(Token::Close),
            12..=20 | 40..=52 => (),
            31 => out.push(Token::Word("template")),
            _ => return Err(Error::BAD_FILE),
        }
    }
    if !payloads.is_empty() {
        return Err(Error::BAD_PM_DATA);
    }
    Ok(out)
}
fn text(bytes: &[u8]) -> Result<Vec<Token<'_>>> {
    let mut input = std::str::from_utf8(bytes).map_err(|_| Error::BAD_FILE)?;
    let mut out = vec![];
    while !input.is_empty() {
        if out.len() >= MAX_TOKENS {
            return Err(Error::BAD_FILE);
        }
        let c = input.as_bytes()[0];
        if c == b'#' || input.starts_with("//") {
            input = input.split_once('\n').map_or("", |x| x.1);
            continue;
        }
        if input.starts_with("/*") {
            input = input.split_once("*/").ok_or(Error::BAD_FILE)?.1;
            continue;
        }
        if c.is_ascii_whitespace() || b";,()[]".contains(&c) {
            input = &input[1..];
            continue;
        }
        match c {
            b'{' => {
                out.push(Token::Open);
                input = &input[1..]
            }
            b'}' => {
                out.push(Token::Close);
                input = &input[1..]
            }
            b'"' => {
                let (value, rest) = input[1..].split_once('"').ok_or(Error::BAD_FILE)?;
                if value.contains('\0') {
                    return Err(Error::BAD_FILE);
                }
                out.push(Token::String(value));
                input = rest
            }
            b'<' => {
                let (id, rest) = input[1..].split_once('>').ok_or(Error::BAD_FILE)?;
                if id.len() != 36 {
                    return Err(Error::BAD_FILE);
                }
                out.push(Token::Guid(
                    u128::from_str_radix(&id.replace('-', ""), 16).map_err(|_| Error::BAD_FILE)?,
                ));
                input = rest;
            }
            _ => {
                let n = input
                    .find(|c: char| c.is_ascii_whitespace() || ";,()[]{}<>\"#/".contains(c))
                    .unwrap_or(input.len());
                if n == 0 || n > 1024 {
                    return Err(Error::BAD_FILE);
                }
                let value = &input[..n];
                input = &input[n..];
                if let Ok(number) = value.parse::<f64>() {
                    if !number.is_finite() {
                        return Err(Error::BAD_FILE);
                    }
                    out.push(Token::Num(number))
                } else if value.contains('\0') {
                    return Err(Error::BAD_FILE);
                } else {
                    out.push(Token::Word(value))
                }
            }
        }
    }
    Ok(out)
}

#[derive(Default, Debug)]
pub(super) struct Record {
    pub kind: String,
    pub name: String,
    pub guid: Option<u128>,
    pub values: Vec<f64>,
    pub progressive: Option<Vec<u8>>,
    pub strings: Vec<String>,
    pub children: Vec<usize>,
    pub parent: Option<usize>,
    pub reference: Option<usize>,
}
pub(super) fn parse(bytes: &[u8]) -> Result<Vec<Record>> {
    if bytes.len() > MAX_BYTES {
        return Err(Error::BAD_FILE);
    }
    let mut stream = Input(bytes);
    if !matches!(stream.take(8)?, b"xof 0302" | b"xof 0303") {
        return Err(Error::BAD_FILE);
    }
    let format = stream.take(4)?;
    let wide = match stream.take(4)? {
        b"0032" => false,
        b"0064" => true,
        _ => return Err(Error::BAD_FILE),
    };
    let data = match format {
        b"tzip" | b"bzip" => Cow::Owned(stream.expand()?),
        b"txt " | b"bin " => Cow::Borrowed(stream.0),
        _ => return Err(Error::BAD_FILE),
    };
    let tokens = if format[0] == b't' {
        text(&data)?
    } else {
        binary(&data, wide)?
    };
    let mut records = vec![Record::default()];
    let mut stack = vec![0usize];
    let mut names = BTreeMap::new();
    let mut guids = BTreeMap::new();
    let mut i = 0;
    while i < tokens.len() {
        let parent = *stack.last().ok_or(Error::BAD_FILE)?;
        let record = &mut records[parent];
        match tokens[i] {
            Token::Close => {
                if parent == 0 {
                    return Err(Error::BAD_FILE);
                }
                stack.pop();
                i += 1;
            }
            Token::Num(n) if parent != 0 => {
                record.values.push(n);
                i += 1;
            }
            Token::String(s) if parent != 0 => {
                record.strings.push(s.to_owned());
                i += 1;
            }
            Token::Progressive(data) if record.kind == "InlineData" => {
                if record.progressive.is_some() {
                    return Err(Error::BAD_PM_DATA);
                }
                record.progressive = Some(data.to_vec());
                i += 1;
            }
            Token::Guid(g) if parent != 0 => {
                if record.guid.replace(g).is_some() || guids.insert(g, parent).is_some() {
                    return Err(Error::BAD_FILE);
                }
                i += 1;
            }
            Token::Word(_) if record.kind == "template" => {
                i += 1;
            }
            Token::Word(kind) => {
                i += 1;
                let name = match tokens.get(i) {
                    Some(Token::Word(name)) => {
                        i += 1;
                        *name
                    }
                    _ => "",
                };
                if !matches!(tokens.get(i), Some(Token::Open)) || stack.len() > 256 {
                    return Err(Error::BAD_FILE);
                }
                i += 1;
                let id = records.len();
                if kind != "template" && !name.is_empty() && names.insert(name, id).is_some() {
                    return Err(Error::BAD_FILE);
                }
                records[parent].children.push(id);
                stack.push(id);
                records.push(Record {
                    kind: kind.to_owned(),
                    name: name.to_owned(),
                    parent: Some(parent),
                    ..Default::default()
                });
            }
            Token::Open if parent != 0 => {
                let mut r = Record {
                    kind: "reference".into(),
                    parent: Some(parent),
                    ..Default::default()
                };
                match tokens.get(i + 1) {
                    Some(Token::Word(name)) => r.name = name.to_string(),
                    Some(Token::Guid(g)) => r.guid = Some(*g),
                    _ => return Err(Error::BAD_FILE),
                }
                if !matches!(tokens.get(i + 2), Some(Token::Close)) {
                    return Err(Error::BAD_FILE);
                }
                i += 3;
                let id = records.len();
                records[parent].children.push(id);
                records.push(r);
            }
            _ => return Err(Error::BAD_FILE),
        }
    }
    if stack.len() != 1 || records.len() == 1 {
        return Err(Error::BAD_FILE);
    }
    for r in &mut records {
        if r.kind == "reference" {
            r.reference = Some(
                *if let Some(g) = r.guid {
                    guids.get(&g)
                } else {
                    names.get(r.name.as_str())
                }
                .ok_or(Error::BAD_FILE)?,
            );
        }
    }
    Ok(records)
}
