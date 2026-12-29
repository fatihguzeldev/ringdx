//! SDK selection belongs to the process or a factory, never the device key.
//! The loader owns path resolution. A query's version is local to that call.
use super::*;
use std::cell::Cell;

const SDK_CONFIG: [u8; 16] = [
    202, 106, 218, 124, 62, 160, 200, 73, 148, 88, 3, 52, 210, 14, 7, 206,
];
const DEVICE_FACTORY: [u8; 16] = [
    191, 99, 72, 17, 134, 195, 238, 74, 179, 157, 143, 11, 187, 6, 41, 85,
];
const CURRENT: u32 = api::Devices::CURRENT_SDK;

// Highest revisions declared in each retail DirectX-Headers d3d12.idl.
// The caller version passed to CheckFeatureSupport1 never changes these.
pub(super) fn device_interface(sdk: u32) -> Interface {
    match sdk {
        ..=605 => Interface::Device12_10,
        606..=609 => Interface::Device12_11,
        610 => Interface::Device12_12,
        611..=612 => Interface::Device12_13,
        613..=618 => Interface::Device12_14,
        619 => Interface::Device12_15,
        _ => Interface::Device12_16,
    }
}

pub(super) fn list_interface(sdk: u32) -> Interface {
    match sdk {
        ..=605 => Interface::GraphicsCommandList12_7,
        606..=607 => Interface::GraphicsCommandList12_8,
        608..=612 => Interface::GraphicsCommandList12_9,
        613..=619 => Interface::GraphicsCommandList12_10,
        _ => Interface::GraphicsCommandList12_12,
    }
}

impl Object {
    pub(in crate::direct3d11::abi) fn state_properties(&self) -> Option<Interface> {
        let Object::State(state) = self else {
            return None;
        };
        Some(match state.device.sdk() {
            ..=612 => Interface::StateObjectProperties12,
            613..=617 => Interface::StateObjectProperties12_1,
            _ => Interface::StateObjectProperties12_2,
        })
    }
}

#[derive(Default)]
pub(super) struct Configuration {
    token: Rc<()>,
    selected: Option<u32>,
    pub(super) created: bool,
}

pub(in crate::direct3d11::abi) struct Factory {
    version: u32,
    flags: Cell<u32>,
}

fn retail(version: u32) -> Result<u32> {
    match version {
        600 | 602 | 606 | 608 | 610 | 611 | 613..=616 | 618..=620 => Ok(version),
        _ => Err(Error::UNSUPPORTED),
    }
}

pub(super) fn caller(version: u32) -> Result<u32> {
    // The matching preview headers are accepted for queries only.
    match version {
        722 => Ok(CURRENT),
        0..=CURRENT => Ok(version),
        _ => Err(Error::INVALID_ARGUMENT),
    }
}

impl Configuration {
    pub(super) fn runtime(&self, host: &impl Host) -> Result<u32> {
        retail(
            self.selected
                .or_else(|| host.d3d12_sdk_version())
                .unwrap_or(CURRENT),
        )
    }
    fn select(&mut self, version: u32) -> Result<u64> {
        if self.created {
            return Err(Error::INVALID_CALL);
        }
        self.selected = Some(version);
        Ok(0)
    }
}

impl Process {
    pub(in crate::direct3d11::abi) fn agility_interface(
        &mut self,
        host: &mut impl Host,
        class: u64,
        iid: u64,
        out: u64,
    ) -> Result<u64> {
        memory::validate_output(host, out, memory::pointer_bytes(host))?;
        let object = match memory::read::<16>(host, class)? {
            SDK_CONFIG => Object::Configuration(self.explicit.agility.token.clone()),
            DEVICE_FACTORY => Object::Factory(Rc::new(Factory {
                version: self.explicit.agility.runtime(host)?,
                flags: Cell::new(0),
            })),
            _ => return Err(NO_INTERFACE),
        };
        self.publish12(host, iid, out, object)
    }

    pub(super) fn agility_call(
        &mut self,
        host: &mut impl Host,
        renderer: &impl Renderer,
        object: Object,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        match object {
            Object::Configuration(_) => match slot {
                3 | 4 => {
                    let version = retail(a.u32(0))?;
                    if slot == 4 {
                        memory::validate_output(host, a[3], memory::pointer_bytes(host))?;
                        if !Interface::DeviceFactory12.derives(memory::iid(host, a[2])?) {
                            return Err(NO_INTERFACE);
                        }
                    }
                    if a[1] == 0 {
                        return Err(Error::INVALID_ARGUMENT);
                    }
                    host.d3d12_resolve_sdk(version, a[1])?;
                    if slot == 3 {
                        return self.explicit.agility.select(version);
                    }
                    self.publish12(
                        host,
                        a[2],
                        a[3],
                        Object::Factory(Rc::new(Factory {
                            version,
                            flags: Cell::new(0),
                        })),
                    )
                }
                5 => Ok(0),
                _ => Err(NO_INTERFACE),
            },
            Object::Factory(f) => match slot {
                3 if f.version == self.explicit.agility.runtime(host)? => Ok(0),
                4 => self.explicit.agility.select(f.version),
                5 if a.u32(0) & !7 != 0 => Err(Error::INVALID_ARGUMENT),
                5 if a.u32(0) & 4 == 0 => {
                    f.flags.set(a.u32(0));
                    Ok(0)
                }
                6 => Ok(f.flags.get().into()),
                7 => self.agility_interface(host, a[0], a[1], a[2]),
                9 => self.create_with_sdk(host, renderer, [a[0], a[1], a[2], a[3]], f.version),
                _ => Err(Error::UNSUPPORTED),
            },
            _ => Err(NO_INTERFACE),
        }
    }
}
