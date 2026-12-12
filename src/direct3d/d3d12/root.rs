//! The RTS0 payload contains little-endian byte offsets relative to the part,
//! independently of the guest pointer width. Normalize it once at creation.
use super::{Buffer, CommandList, ComputePipeline, Device, Error, HeapType, Result};
use crate::shaders::dxbc::{self, StorageAccess, StorageKind};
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

/// Shader reflection is matched against the signature once, at PSO creation.
/// The recorder then only walks registers actually consumed by this shader.
pub(crate) struct Pipeline {
    compute: ComputePipeline,
    root: Rc<Signature>,
    inputs: Vec<(usize, u32)>,
}

impl Pipeline {
    pub(crate) fn new(device: &Device, root: Rc<Signature>, code: &[u8]) -> Result<Rc<Self>> {
        let compute = device.create_compute_pipeline(code)?;
        let shader = &compute.shader;
        if !shader.textures().is_empty()
            || !shader.storage_textures().is_empty()
            || !shader.samplers().is_empty()
        {
            return Err(Error::UNSUPPORTED);
        }
        let mut inputs = Vec::new();
        for c in shader.constant_buffers() {
            let index = root
                .parameters
                .iter()
                .position(|p| {
                    p.register == c.slot
                        && match p.kind {
                            Kind::Cbv => true,
                            Kind::Constants(n) => n.div_ceil(4) >= c.registers,
                            _ => false,
                        }
                })
                .ok_or(Error::INVALID_ARGUMENT)?;
            inputs.push((index, c.registers * 16));
        }
        for b in shader.storage_buffers() {
            let kind = match b.access {
                StorageAccess::ReadOnly => Kind::Srv,
                StorageAccess::ReadWrite => Kind::Uav,
            };
            let stride = match b.kind {
                StorageKind::Raw => 4,
                StorageKind::Structured { stride } if stride != 0 => stride,
                _ => return Err(Error::UNSUPPORTED),
            };
            let index = root
                .parameters
                .iter()
                .position(|p| p.register == b.slot && p.kind == kind)
                .ok_or(Error::INVALID_ARGUMENT)?;
            inputs.push((index, stride));
        }
        Ok(Rc::new(Self {
            compute,
            root,
            inputs,
        }))
    }
}

#[derive(Default)]
enum Value {
    #[default]
    Empty,
    View(Buffer, u32),
    Constants(Vec<u8>),
}

/// Arguments are list state until dispatch. Each changed set is frozen into
/// its own table before recording a command which consumes it.
#[derive(Default)]
pub(crate) struct Arguments {
    root: Option<Rc<Signature>>,
    pipeline: Option<Rc<Pipeline>>,
    values: Vec<Value>,
    bound: bool,
}

impl Arguments {
    pub(crate) fn pipeline(&mut self, pipeline: Rc<Pipeline>) {
        self.pipeline = Some(pipeline);
        self.bound = false;
    }

    pub(crate) fn signature(&mut self, root: Option<Rc<Signature>>) {
        if let (Some(old), Some(new)) = (&self.root, &root)
            && Rc::ptr_eq(old, new)
        {
            return;
        }
        self.bound = false;
        self.values.clear();
        self.values.resize_with(
            root.as_ref().map_or(0, |r| r.parameters.len()),
            Value::default,
        );
        self.root = root;
    }

    fn kind(&self, index: u32) -> Result<Kind> {
        self.root
            .as_ref()
            .and_then(|r| r.parameters.get(index as usize))
            .map(|p| p.kind)
            .ok_or(Error::INVALID_ARGUMENT)
    }

    pub(crate) fn descriptor(
        &mut self,
        device: &Device,
        index: u32,
        kind: Kind,
        address: u64,
    ) -> Result<()> {
        if self.kind(index)? != kind
            || !address.is_multiple_of(if kind == Kind::Cbv { 256 } else { 4 })
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let (buffer, offset) = device.buffer_address(address)?;
        if buffer.heap_type() == HeapType::Readback || kind == Kind::Uav && !buffer.allows_uav() {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.values[index as usize] = Value::View(buffer, offset);
        self.bound = false;
        Ok(())
    }

    pub(crate) fn constants(&mut self, index: u32, first: u32, words: &[u8]) -> Result<()> {
        let Kind::Constants(n) = self.kind(index)? else {
            return Err(Error::INVALID_ARGUMENT);
        };
        if first > n || words.len() > ((n - first) * 4) as usize || !words.len().is_multiple_of(4) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let value = &mut self.values[index as usize];
        if matches!(value, Value::Empty) {
            *value = Value::Constants(vec![0; n.div_ceil(4) as usize * 16]);
        }
        let Value::Constants(bytes) = value else {
            return Err(Error::INVALID_ARGUMENT);
        };
        bytes[first as usize * 4..][..words.len()].copy_from_slice(words);
        self.bound = false;
        Ok(())
    }

    pub(crate) fn bind(&mut self, list: &mut CommandList) -> Result<()> {
        if self.bound {
            return Ok(());
        }
        let pipeline = self.pipeline.as_ref().ok_or(Error::INVALID_ARGUMENT)?;
        let root = self.root.as_ref().ok_or(Error::INVALID_ARGUMENT)?;
        if !Rc::ptr_eq(root, &pipeline.root) && root != &pipeline.root {
            return Err(Error::INVALID_ARGUMENT);
        }
        let table = pipeline.compute.create_table()?;
        for &(index, size) in &pipeline.inputs {
            let parameter = &root.parameters[index];
            let slot = parameter.register;
            match (parameter.kind, &self.values[index]) {
                (Kind::Constants(_), Value::Constants(bytes)) => {
                    table.write_constants(slot, &bytes[..size as usize])?
                }
                (Kind::Cbv, Value::View(buffer, offset)) => {
                    let end = offset.checked_add(size).ok_or(Error::INVALID_ARGUMENT)?;
                    table.bind_constant_buffer(slot, Some((buffer, *offset..end)))?;
                }
                (kind @ (Kind::Srv | Kind::Uav), Value::View(buffer, offset)) => {
                    let end = buffer.size() - (buffer.size() - *offset) % size;
                    let view = Some((buffer, *offset..end));
                    if kind == Kind::Srv {
                        table.write_srv(slot, view)?;
                    } else {
                        table.write_uav(slot, view)?;
                    }
                }
                _ => return Err(Error::INVALID_ARGUMENT),
            }
        }
        list.set_compute_table(&table);
        self.bound = true;
        Ok(())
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
