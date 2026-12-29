use super::{
    Error, Host, Interface, InterfaceRef, POINTER, Process, Result, Value, Write,
    memory::{self, Arguments},
};
use std::rc::Rc;

#[derive(Clone)]
pub(super) enum Data {
    Bytes(Rc<[u8]>),
    Interface(InterfaceRef),
}

#[derive(Clone, Copy)]
pub(super) enum Operation {
    Get,
    Set,
    SetInterface,
}

impl Operation {
    pub(super) fn slot(interface: Interface, slot: u32) -> Option<Self> {
        let interface = if interface.derives(Interface::Device) {
            Interface::Device
        } else {
            interface
        };
        match (interface, slot) {
            (interface, slot) if interface.derives(Interface::Object12) => match slot {
                3 => Some(Self::Get),
                4 => Some(Self::Set),
                5 => Some(Self::SetInterface),
                _ => None,
            },
            (i, 18) if i.derives(Interface::VideoDevice) => Some(Self::Set),
            (i, 19) if i.derives(Interface::VideoDevice) => Some(Self::SetInterface),
            (Interface::Device, 34) => Some(Self::Get),
            (Interface::Device, 35) => Some(Self::Set),
            (Interface::Device, 36) => Some(Self::SetInterface),
            (interface, slot)
                if interface.derives(Interface::DeviceChild)
                    || interface.derives(Interface::D3d10DeviceChild) =>
            {
                match slot {
                    4 => Some(Self::Get),
                    5 => Some(Self::Set),
                    6 => Some(Self::SetInterface),
                    _ => None,
                }
            }
            (interface, slot) if interface.derives(Interface::DxgiObject) => match slot {
                3 => Some(Self::Set),
                4 => Some(Self::SetInterface),
                5 => Some(Self::Get),
                _ => None,
            },
            _ => None,
        }
    }
}

impl Process {
    pub(super) fn private_data(
        &mut self,
        host: &mut impl Host,
        reference: InterfaceRef,
        operation: Operation,
        args: Arguments<'_>,
    ) -> Result<u64> {
        args.count(if matches!(operation, Operation::SetInterface) {
            2
        } else {
            3
        })?;
        let key = memory::read::<16>(host, args[0])?;
        let owner = self.entries[&reference.id].identity;
        if matches!(operation, Operation::Get) {
            let data = self.identities[&owner].data.get(&key).cloned();
            let pointer = memory::pointer_bytes(host);
            let size = match &data {
                Some(Data::Bytes(bytes)) => bytes.len(),
                Some(Data::Interface(_)) => pointer,
                None => 0,
            } as u32;
            let required = size.to_le_bytes();
            let result_size = Write {
                address: args[1],
                value: Value::Bytes(&required),
            };
            memory::span(host, args[1], 4)?;
            let original = if args[2] != 0 {
                u32::from_le_bytes(memory::read(host, args[1])?)
            } else {
                0
            };
            let Some(data) = data else {
                host.publish(&[result_size])?;
                return Err(Error(0x887a0002));
            };
            if args[2] == 0 || original < size {
                host.publish(&[result_size])?;
                if args[2] == 0 {
                    return Ok(0);
                }
                return Err(Error(0x887a0003));
            }
            memory::span(host, args[2], size as usize)?;
            let value = match &data {
                Data::Bytes(bytes) => Value::Bytes(bytes),
                Data::Interface(reference) => {
                    self.retain_reference(*reference)?;
                    Value::Interface(Some(*reference))
                }
            };
            self.publish(
                host,
                &[
                    result_size,
                    Write {
                        address: args[2],
                        value,
                    },
                ],
            )?;
            return Ok(0);
        }

        let data = match operation {
            Operation::Set if args[2] != 0 && args.u32(1) != 0 => Some(Data::Bytes(
                memory::read_vec(host, args[2], args.u32(1) as usize)?.into(),
            )),
            Operation::Set if args.u32(1) != 0 => return Err(Error::INVALID_ARGUMENT),
            Operation::Set => None,
            Operation::SetInterface if args[1] != 0 => {
                memory::span(host, args[1], memory::pointer_bytes(host))?;
                let reference = host.interface(args[1])?;
                self.object(reference)?;
                Some(Data::Interface(reference))
            }
            Operation::SetInterface => None,
            Operation::Get => unreachable!(),
        };
        let record = self.identities.get_mut(&owner).ok_or(POINTER)?;
        let old = match data {
            Some(data) => {
                record
                    .data
                    .try_reserve(1)
                    .map_err(|_| Error::OUT_OF_MEMORY)?;
                if let Data::Interface(target) = data {
                    self.retain_reference(target)?;
                }
                self.identities
                    .get_mut(&owner)
                    .ok_or(POINTER)?
                    .data
                    .insert(key, data)
            }
            None => record.data.remove(&key),
        };
        if let Some(Data::Interface(old)) = old {
            self.release(old)?;
            self.release_orphaned_mappings(host);
        }
        Ok(0)
    }
}
