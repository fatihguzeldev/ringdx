//! Translate between the guest union layouts and the width-independent RTS0
//! payload. Validation is shared with CreateRootSignature and happens before
//! dereferencing any deserialized offset.
use super::*;
use crate::direct3d::d3d12::root::Signature;
use memory::at_u32 as word;

fn put(out: &mut [u8], at: usize, value: u32) {
    out[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn append(out: &mut Vec<u8>, size: usize) -> Result<usize> {
    if size > dxbc::MAX_CONTAINER_BYTES - out.len() {
        return Err(Error::OUT_OF_MEMORY);
    }
    extend(out, size)
}

// Native projections can exceed the input limit. Signature::decode validates
// non-overlapping records, so each 20-byte range costs at most 20 + 24 bytes
// across both projections, plus two bounded headers and parameter arrays.
fn extend(out: &mut Vec<u8>, size: usize) -> Result<usize> {
    let start = out.len();
    let end = start.checked_add(size).ok_or(Error::OUT_OF_MEMORY)?;
    out.try_reserve(size).map_err(|_| Error::OUT_OF_MEMORY)?;
    out.resize(end, 0);
    Ok(start)
}

fn parameter_layout(p: usize) -> (usize, usize) {
    if p == 4 { (20, 16) } else { (32, 24) }
}

fn argument_size(kind: u32, version: u32) -> Result<usize> {
    match kind {
        0 => Ok(8),
        1 => Ok(12),
        2..=4 => Ok(if version == 1 { 8 } else { 12 }),
        _ => Err(Error::INVALID_ARGUMENT),
    }
}

fn range_size(version: u32) -> usize {
    if version == 1 { 20 } else { 24 }
}

fn count(n: u32, stride: usize) -> Result<usize> {
    (n as usize)
        .checked_mul(stride)
        .ok_or(Error::INVALID_ARGUMENT)
}

pub(super) fn serialize(h: &impl Host, address: u64, versioned: bool) -> Result<Vec<u8>> {
    let p = memory::pointer_bytes(h);
    let (version, address) = if versioned {
        let version = u32::from_le_bytes(memory::read(h, address)?);
        (version, address.checked_add(p as u64).ok_or(POINTER)?)
    } else {
        (1, address)
    };
    if !matches!(version, 1 | 2) {
        return Err(Error::INVALID_ARGUMENT);
    }
    let desc = memory::read_vec(h, address, 5 * p)?;
    let n = word(&desc, 0);
    let fixed = word(&desc, 2 * p);
    if n > 64 || fixed > 2032 {
        return Err(Error::INVALID_ARGUMENT);
    }
    let (stride, visibility) = parameter_layout(p);
    let mut out = vec![0; 24 + 12 * n as usize];
    put(&mut out, 0, version);
    put(&mut out, 4, n);
    put(&mut out, 8, 24);
    put(&mut out, 12, fixed);
    put(&mut out, 20, word(&desc, 4 * p));
    if n != 0 {
        let params = memory::read_vec(h, memory::at_pointer(h, &desc, p), count(n, stride)?)?;
        for (i, param) in params.chunks_exact(stride).enumerate() {
            let at = 24 + i * 12;
            let kind = word(param, 0);
            let len = argument_size(kind, version)?;
            let offset = append(&mut out, len)?;
            put(&mut out, at, kind);
            put(&mut out, at + 4, word(param, visibility));
            put(&mut out, at + 8, offset as u32);
            if kind == 0 {
                let n = word(param, p);
                if n == 0 {
                    return Err(Error::INVALID_ARGUMENT);
                }
                let begin = append(&mut out, count(n, range_size(version))?)?;
                put(&mut out, offset, n);
                put(&mut out, offset + 4, begin as u32);
                let addr = memory::at_pointer(h, param, 2 * p);
                memory::span(h, addr, out.len() - begin)?;
                h.read(addr, &mut out[begin..])?;
            } else {
                out[offset..].copy_from_slice(&param[p..p + len]);
            }
        }
    }
    let offset = append(&mut out, count(fixed, 52)?)?;
    put(&mut out, 16, offset as u32);
    if fixed != 0 {
        let addr = memory::at_pointer(h, &desc, 3 * p);
        memory::span(h, addr, out.len() - offset)?;
        h.read(addr, &mut out[offset..])?;
    }
    Signature::decode(&out)?;
    dxbc::root_container(&out).map_err(|_| Error::INVALID_ARGUMENT)
}

/// A deserializer owns its projections together so asking for one version does
/// not invalidate any pointer previously borrowed through another interface.
#[derive(Default)]
pub(super) struct Image {
    pub bytes: Vec<u8>,
    pub pointers: Vec<(usize, usize)>,
    pub versions: [usize; 2],
    pub original: usize,
}

impl Image {
    pub(super) fn blob(bytes: Vec<u8>) -> Self {
        Self {
            bytes,
            ..Default::default()
        }
    }
    pub(super) fn deserialize(h: &impl Host, code: &[u8], versioned: bool) -> Result<Self> {
        let raw = dxbc::root_signature(code)
            .map_err(|_| Error::INVALID_ARGUMENT)?
            .ok_or(Error::INVALID_ARGUMENT)?;
        Signature::decode(raw)?;
        let p = memory::pointer_bytes(h);
        let mut image = Self {
            original: if versioned {
                (word(raw, 0) - 1) as usize
            } else {
                0
            },
            ..Default::default()
        };
        for version in 1..=if versioned { 2 } else { 1 } {
            image.project(raw, p, versioned, version)?;
        }
        Ok(image)
    }
    fn project(&mut self, raw: &[u8], p: usize, versioned: bool, version: u32) -> Result<()> {
        let out = &mut self.bytes;
        let pad = out.len().next_multiple_of(p) - out.len();
        extend(out, pad)?;
        let base = extend(out, p * (5 + usize::from(versioned)))?;
        self.versions[version as usize - 1] = base;
        let desc = if versioned {
            put(out, base, version);
            base + p
        } else {
            base
        };
        let n = word(raw, 4);
        let fixed = word(raw, 12);
        put(out, desc, n);
        put(out, desc + 2 * p, fixed);
        put(out, desc + 4 * p, word(raw, 20));
        let (stride, visibility) = parameter_layout(p);
        let params = extend(out, count(n, stride)?)?;
        if n != 0 {
            self.pointers.push((desc + p, params));
        }
        for i in 0..n as usize {
            let from = word(raw, 8) as usize + i * 12;
            let kind = word(raw, from);
            let payload = word(raw, from + 8) as usize;
            let to = params + i * stride;
            put(out, to, kind);
            put(out, to + visibility, word(raw, from + 4));
            if kind == 0 {
                let count_ranges = word(raw, payload);
                put(out, to + p, count_ranges);
                let size = range_size(version);
                let old = range_size(word(raw, 0));
                let start = extend(out, count(count_ranges, size)?)?;
                self.pointers.push((to + 2 * p, start));
                for j in 0..count_ranges as usize {
                    let from = word(raw, payload + 4) as usize + j * old;
                    let at = start + j * size;
                    out[at..at + 16].copy_from_slice(&raw[from..from + 16]);
                    if version == 2 {
                        let flags = if old == 24 {
                            word(raw, from + 16)
                        } else if word(raw, from) == 3 {
                            1
                        } else {
                            3
                        };
                        put(out, at + 16, flags);
                    }
                    put(out, at + size - 4, word(raw, from + old - 4));
                }
            } else {
                let old = argument_size(kind, word(raw, 0))?;
                let size = argument_size(kind, version)?;
                let n = old.min(size);
                out[to + p..to + p + n].copy_from_slice(&raw[payload..payload + n]);
                if old < size {
                    put(out, to + p + 8, 2);
                }
            }
        }
        if fixed != 0 {
            let start = extend(out, count(fixed, 52)?)?;
            let from = word(raw, 16) as usize;
            self.pointers.push((desc + 3 * p, start));
            out[start..].copy_from_slice(&raw[from..from + fixed as usize * 52]);
        }
        Ok(())
    }
}
