//! Device-independent D3D12 root signature utilities. Each COM owner publishes
//! exactly one guest allocation, including both requested structure versions.
mod layout;
use super::*;
use crate::shaders::dxbc;
use layout::Image;

pub(super) struct RootData {
    pub interface: Interface,
    base: u64,
    bytes: usize,
    versions: [u64; 2],
    original: usize,
}

impl RootData {
    pub(super) fn invoke(
        &self,
        h: &mut impl Host,
        slot: u32,
        a: memory::Arguments<'_>,
    ) -> Result<u64> {
        match (self.interface, slot) {
            (Interface::Blob, 3) | (Interface::RootDeserializer12, 3) => Ok(self.base),
            (Interface::Blob, 4) => Ok(self.bytes as u64),
            (Interface::VersionedRootDeserializer12, 4) => Ok(self.versions[self.original]),
            (Interface::VersionedRootDeserializer12, 3) => {
                let index = match a.u32(0) {
                    1 => 0,
                    2 => 1,
                    _ => return Err(Error::INVALID_ARGUMENT),
                };
                memory::bytes(
                    h,
                    a[1],
                    &self.versions[index].to_le_bytes()[..memory::pointer_bytes(h)],
                )
            }
            _ => Err(NO_INTERFACE),
        }
    }
}

impl Process {
    pub(super) fn cached_blob12(
        &mut self,
        h: &mut impl Host,
        output: u64,
        bytes: &[u8],
    ) -> Result<u64> {
        memory::validate_output(h, output, memory::pointer_bytes(h))?;
        self.root_output(
            h,
            Image::blob(bytes.to_vec()),
            Interface::Blob,
            Interface::Blob,
            output,
            0,
        )
    }

    fn root_output(
        &mut self,
        h: &mut impl Host,
        mut image: Image,
        interface: Interface,
        requested: Interface,
        output: u64,
        clear: u64,
    ) -> Result<u64> {
        let width = memory::pointer_bytes(h);
        self.borrowed_mappings
            .try_reserve(1)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        let base = h.allocate_mapping(&image.bytes, true)?;
        let result = (|| {
            memory::span(h, base, image.bytes.len())?;
            let mut publication = Vec::with_capacity(3);
            if !image.pointers.is_empty() {
                for (at, offset) in image.pointers {
                    let pointer = base + offset as u64;
                    image.bytes[at..at + width].copy_from_slice(&pointer.to_le_bytes()[..width]);
                }
                publication.push(Write {
                    address: base,
                    value: Value::Bytes(&image.bytes),
                });
            }
            let value = RootData {
                interface,
                base,
                bytes: image.bytes.len(),
                versions: image.versions.map(|v| base + v as u64),
                original: image.original,
            };
            let reference = self.export(Object::RootData(Rc::new(value)), requested)?;
            publication.push(Write {
                address: output,
                value: Value::Interface(Some(reference)),
            });
            if clear != 0 {
                publication.push(Write {
                    address: clear,
                    value: Value::Interface(None),
                });
            }
            self.publish(h, &publication)?;
            self.borrowed_mappings.insert(reference.id, base);
            Ok(0)
        })();
        if result.is_err() {
            h.release_mapping(base);
        }
        result
    }

    pub(super) fn root_export(
        &mut self,
        h: &mut impl Host,
        export: Export,
        a: [u64; 4],
    ) -> Result<u64> {
        let p = memory::pointer_bytes(h);
        match export {
            Export::D3D12SerializeRootSignature | Export::D3D12SerializeVersionedRootSignature => {
                let versioned = matches!(export, Export::D3D12SerializeVersionedRootSignature);
                let (out, err) = if versioned {
                    (a[1], a[2])
                } else {
                    (a[2], a[3])
                };
                if err != 0 {
                    memory::validate_output_pair(h, (out, p), (err, p))?;
                } else {
                    memory::validate_output(h, out, p)?;
                }
                let bytes = if !versioned && a[1] as u32 != 1 {
                    Err(Error::INVALID_ARGUMENT)
                } else {
                    layout::serialize(h, a[0], versioned)
                };
                let bytes = match bytes {
                    Ok(bytes) => bytes,
                    Err(e) => {
                        if err != 0 && e != POINTER {
                            let note =
                                format!("D3D12 root signature validation failed (0x{:08X})\0", e.0);
                            self.root_output(
                                h,
                                Image::blob(note.into_bytes()),
                                Interface::Blob,
                                Interface::Blob,
                                err,
                                out,
                            )?;
                        }
                        return Err(e);
                    }
                };
                self.root_output(
                    h,
                    Image::blob(bytes),
                    Interface::Blob,
                    Interface::Blob,
                    out,
                    err,
                )
            }
            Export::D3D12CreateRootSignatureDeserializer
            | Export::D3D12CreateVersionedRootSignatureDeserializer => {
                let versioned = matches!(
                    export,
                    Export::D3D12CreateVersionedRootSignatureDeserializer
                );
                let primary = if versioned {
                    Interface::VersionedRootDeserializer12
                } else {
                    Interface::RootDeserializer12
                };
                let requested = memory::iid(h, a[2])?;
                if !primary.derives(requested) {
                    return Err(NO_INTERFACE);
                }
                memory::validate_output(h, a[3], p)?;
                if a[1] > dxbc::MAX_CONTAINER_BYTES as u64 {
                    return Err(Error::INVALID_ARGUMENT);
                }
                let code = memory::read_vec(h, a[0], a[1] as usize)?;
                let image = Image::deserialize(h, &code, versioned)?;
                self.root_output(h, image, primary, requested, a[3], 0)
            }
            _ => Err(Error::INVALID_ARGUMENT),
        }
    }
}
