//! State-object subobjects point back into the caller's descriptor array.
//! Snapshot them first, resolve named shader/partial exports second and only
//! then link the executable. Collections never borrow guest memory.
use super::*;
use crate::shaders::dxbc;
use api::root::{Pipeline, Signature};
use memory::at_u32 as word;
use std::collections::{BTreeMap, BTreeSet};

mod decode;
mod link;

const INVALID: Error = Error::INVALID_ARGUMENT;

struct Shader {
    code: Vec<u8>,
    export: dxbc::Export,
}
#[derive(Clone)]
struct Stage {
    shader: Rc<Shader>,
    root: Rc<Signature>,
}

type Linkage = BTreeMap<(String, u32), u8>;

enum Field {
    Fixed(usize, Vec<u8>),
    Layout(Vec<api::Element>),
    Linkage(Linkage),
    Fields(Vec<u8>),
}

type Fields = BTreeMap<u32, Rc<Field>>;

struct Part {
    kind: u32,
    stages: Vec<Stage>,
    fields: Fields,
}

#[derive(Clone)]
enum Export {
    Shader(Stage),
    Part(Rc<Part>),
}

#[derive(Default)]
pub(in crate::direct3d11::abi) struct Programs {
    collection: bool,
    exports: BTreeMap<String, Export>,
    pipelines: BTreeMap<String, usize>,
    pub(super) by_index: Vec<cache::Linked>,
}

impl Programs {
    fn add(&mut self, name: String, export: Export) -> Result<()> {
        if self.exports.len() >= 4096 || self.exports.insert(name, export).is_some() {
            return Err(INVALID);
        }
        Ok(())
    }
}

fn name(h: &impl Host, address: u64) -> Result<String> {
    let mut units = Vec::new();
    for offset in 0..=4096 {
        let p = address
            .checked_add(offset * 2)
            .ok_or(super::super::POINTER)?;
        let ch = u16::from_le_bytes(memory::read(h, p)?);
        if ch == 0 {
            if units.is_empty() {
                return Err(INVALID);
            }
            return String::from_utf16(&units).map_err(|_| INVALID);
        }
        units.push(ch);
    }
    Err(INVALID)
}

impl Process {
    pub(super) fn create_state12(
        &mut self,
        h: &mut impl Host,
        device: api::Device,
        a: Arguments<'_>,
    ) -> Result<u64> {
        device.check_live()?;
        let state = decode::read(self, h, &device, a[0])?;
        self.publish12(h, a[1], a[2], Object::State(Child::new(device, state)))
    }

    pub(in crate::direct3d11::abi) fn state_properties12(
        &mut self,
        h: &mut impl Host,
        id: u64,
        state: &Child<Programs>,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        let signature = Interface::StateObjectProperties12_2
            .signature(slot)
            .ok_or(NO_INTERFACE)?;
        a.count(usize::from(signature.args) - 1)?;
        match slot {
            7 => {
                let key = name(h, a[1])?;
                let mut data = [0; 32];
                if let Some(index) = state.value.pipelines.get(&key) {
                    data[..8].copy_from_slice(b"RDXPROG1");
                    data[8..16].copy_from_slice(&self.process_id.to_le_bytes());
                    data[16..24].copy_from_slice(&id.to_le_bytes());
                    data[24..].copy_from_slice(&(*index as u64).to_le_bytes());
                }
                memory::bytes(h, a[0], &data)?;
                Ok(a[0])
            }
            8 | 9 => {
                if a[2] == 0 {
                    return Err(super::super::POINTER);
                }
                let key = name(h, a[0])?;
                let root = if slot == 8 {
                    state
                        .value
                        .pipelines
                        .get(&key)
                        .map(|&index| state.value.by_index[index].root.clone())
                } else {
                    match state.value.exports.get(&key) {
                        Some(Export::Shader(stage)) => Some(stage.root.clone()),
                        _ => None,
                    }
                }
                .ok_or(INVALID)?;
                self.publish12(
                    h,
                    a[1],
                    a[2],
                    Object::Root(Child::new(state.device.clone(), root)),
                )
            }
            _ => Err(Error::UNSUPPORTED), // DXR shader identifiers and stack sizes
        }
    }

    pub(super) fn program12(
        &self,
        h: &impl Host,
        device: &api::Device,
        p: u64,
    ) -> Result<Rc<Pipeline>> {
        if u32::from_le_bytes(memory::read(h, p)?) != 1 {
            return Err(Error::UNSUPPORTED);
        }
        let data = memory::read::<32>(h, p.checked_add(8).ok_or(INVALID)?)?;
        let field = |at| u64::from_le_bytes(data[at..at + 8].try_into().unwrap());
        if &data[..8] != b"RDXPROG1" || field(8) != self.process_id {
            return Err(INVALID);
        }
        let entry = self.entries.get(&field(16)).ok_or(INVALID)?;
        let Public::D3d12(Object::State(state)) = &entry.object else {
            return Err(INVALID);
        };
        if !device.same_object(&state.device) {
            return Err(INVALID);
        }
        let index = usize::try_from(field(24)).map_err(|_| INVALID)?;
        state
            .value
            .by_index
            .get(index)
            .map(cache::Linked::pipeline)
            .ok_or(INVALID)
    }
}
