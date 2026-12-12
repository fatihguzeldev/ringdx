//! The RTS0 payload contains little-endian byte offsets relative to the part,
//! independently of the guest pointer width. Normalize it once at creation.
use super::{Error, Result};
use crate::shaders::dxbc;
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Constants(u32),
    Cbv,
    Srv,
    Uav,
}

#[derive(Debug, PartialEq, Eq)]
struct Parameter {
    kind: Kind,
    register: u32,
    flags: u32,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Signature {
    flags: u32,
    parameters: Vec<Parameter>,
}

fn block(part: &[u8], offset: u32, size: usize) -> Result<&[u8]> {
    let start = offset as usize;
    start
        .checked_add(size)
        .filter(|_| start.is_multiple_of(4))
        .and_then(|end| part.get(start..end))
        .ok_or(Error::INVALID_ARGUMENT)
}

fn word(raw: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(raw[offset..offset + 4].try_into().unwrap())
}

impl Signature {
    pub(crate) fn parse(bytes: &[u8]) -> Result<Rc<Self>> {
        let part = dxbc::root_signature(bytes)?.ok_or(Error::INVALID_ARGUMENT)?;
        Self::decode(part).map(Rc::new)
    }

    fn decode(part: &[u8]) -> Result<Self> {
        let header = block(part, 0, 24)?;
        let version = word(header, 0);
        let count = word(header, 4);
        let offset = word(header, 8);
        let flags = word(header, 20);
        if count > 64 || count != 0 && offset < 24 {
            return Err(Error::INVALID_ARGUMENT);
        }
        if !matches!(version, 1 | 2) || word(header, 12) != 0 || flags & !0x37f != 0 {
            return Err(Error::UNSUPPORTED);
        }
        let table = block(part, offset, count as usize * 12)?;
        let mut parameters = Vec::<Parameter>::with_capacity(count as usize);
        let mut cost = 0;
        let mut spans = vec![0..24, offset as usize..offset as usize + table.len()];
        for item in table.chunks_exact(12) {
            let ty = word(item, 0);
            let start = word(item, 8);
            if word(item, 4) != 0 || ty == 0 {
                // Only all-stage parameters can be addressed by compute.
                return Err(Error::UNSUPPORTED);
            }
            let payload = block(part, start, if ty == 1 || version == 2 { 12 } else { 8 })?;
            let span = start as usize..start as usize + payload.len();
            if spans
                .iter()
                .any(|s| span.start < s.end && s.start < span.end)
            {
                return Err(Error::INVALID_ARGUMENT);
            }
            spans.push(span);
            let register = word(payload, 0);
            if word(payload, 4) != 0 {
                return Err(Error::UNSUPPORTED);
            }
            let kind = match ty {
                1 => Kind::Constants(word(payload, 8)),
                2 => Kind::Cbv,
                3 => Kind::Srv,
                4 => Kind::Uav,
                _ => return Err(Error::INVALID_ARGUMENT),
            };
            let flags = if ty == 1 {
                0
            } else if version == 2 {
                word(payload, 8)
            } else {
                2
            };
            let units = match kind {
                Kind::Constants(n) => n,
                _ => 2,
            };
            let namespace = |k| match k {
                Kind::Constants(_) => Kind::Cbv,
                k => k,
            };
            if !matches!(flags, 0 | 2 | 4 | 8)
                || units == 0
                || units > 64 - cost
                || parameters
                    .iter()
                    .any(|p| p.register == register && namespace(p.kind) == namespace(kind))
            {
                return Err(Error::INVALID_ARGUMENT);
            }
            cost += units;
            parameters.push(Parameter {
                kind,
                register,
                flags,
            });
        }
        Ok(Self { flags, parameters })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serialized_roots_bound_offsets_cost_namespaces_and_promises() {
        let mut words = [2u32, 2, 24, 0, 72, 0, 1, 0, 48, 4, 0, 60, 0, 0, 62, 0, 0, 2];
        let decode = |w: &[u32]| {
            Signature::decode(&w.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<_>>())
        };
        assert_eq!(decode(&words).unwrap().parameters.len(), 2);
        for (slot, invalid) in [
            (14, 63),
            (14, 0),
            (9, 2),
            (11, 44),
            (11, u32::MAX - 3),
            (17, 6),
        ] {
            let old = std::mem::replace(&mut words[slot], invalid);
            assert_eq!(decode(&words), Err(Error::INVALID_ARGUMENT));
            words[slot] = old;
        }
        words[7] = 1;
        assert_eq!(decode(&words), Err(Error::UNSUPPORTED));
    }
}
