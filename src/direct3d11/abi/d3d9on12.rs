//! Ring3 materializes D3D9 pointers from the legacy object table. D3D12
//! capabilities stay in this process's existing COM and fence tables.
use super::{Host, Result};
use crate::direct3d::programmed::com::ObjectId;

pub trait D3d9Host: Host {
    fn d3d9_reference(&self, address: u64) -> Result<ObjectId>;
    /// A missing address returns a classic export result. An address requests
    /// one atomic pointer write, with None representing a null pointer.
    fn publish_d3d9(&mut self, address: Option<u64>, object: Option<ObjectId>) -> Result<u64>;
}

use super::{
    Completion, Error, Frame, Interface, NO_INTERFACE, Object, Process,
    d3d12::Object as Explicit,
    frame::{ReturnKind, Signature},
    memory,
};
use crate::{
    direct3d::programmed::{
        self as nine,
        com::Objects,
        on12::{Override, Session, Underlying},
    },
    directdraw::DisplaySession,
    graphics::Renderer,
};

const INVALID: Error = Error(nine::Error::INVALID_CALL.0);
fn legacy(status: nine::Error) -> Error {
    Error(status.0)
}

impl Process {
    pub fn invoke_d3d9on12_export(
        &mut self,
        host: &mut impl D3d9Host,
        renderer: &impl Renderer,
        objects: &mut Objects,
        displays: DisplaySession,
        ex: bool,
        frame: Frame,
    ) -> Result<Completion> {
        let sig = if ex {
            Signature::new(4, ReturnKind::HResult)
        } else {
            Signature::new(3, ReturnKind::Pointer)
        };
        let args = frame.args(host, sig, None)?;
        let output = ex.then_some(args[3]);
        if let Some(out) = output
            && memory::validate_output(host, out, memory::pointer_bytes(host)).is_err()
        {
            return sig.complete(frame, Err(INVALID));
        }
        let result = (|| {
            if objects.process_id() != self.process_id {
                return Err(INVALID);
            }
            let context = nine::AdapterContext::for_renderer(displays, renderer);
            let sdk = args[0] as u32;
            let factory = if ex {
                nine::direct3d_create9ex(sdk, context).map_err(legacy)?
            } else {
                nine::direct3d_create9(sdk, context).ok_or(Error(nine::Error::NOT_AVAILABLE.0))?
            };
            let records = self.overrides9(host, args[1], args[2] as u32)?;
            let devices = if records.iter().any(|r| r.enabled && r.device.is_none()) {
                self.explicit
                    .runtime_devices(host)
                    .map_err(|_| Error(nine::Error::NOT_AVAILABLE.0))?
            } else {
                self.explicit.devices.clone()
            };
            let session = Session {
                process: self.process_id,
                adapters: &self.factory,
                devices: &devices,
            };
            let selected = session
                .select(factory, renderer, &records)
                .map_err(legacy)?;
            let id = objects.export_factory(selected).map_err(legacy)?;
            match host.publish_d3d9(output, Some(id)) {
                Ok(address) if ex || address != 0 => Ok(if ex { 0 } else { address }),
                result => {
                    objects.release(id).map_err(legacy)?;
                    result
                }
            }
        })();
        if result.is_err()
            && let Some(out) = output
        {
            host.publish_d3d9(Some(out), None)?;
        }
        sig.complete(frame, if ex { result } else { Ok(result.unwrap_or(0)) })
    }

    fn overrides9(&self, host: &impl Host, address: u64, count: u32) -> Result<Vec<Override>> {
        if count == 0 {
            return Ok(Vec::new());
        }
        let pointer = memory::pointer_bytes(host);
        // BOOL, pointer alignment, device, two queues, count, node mask.
        let stride = 4 * pointer + 8;
        let len = (count as usize).checked_mul(stride).ok_or(INVALID)?;
        memory::span(host, address, len)
            .and_then(|()| host.validate_read(address, len))
            .map_err(|_| INVALID)?;
        let mut records = Vec::new();
        records
            .try_reserve_exact(count as usize)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        let mut raw = [0; 40];
        for i in 0..count as usize {
            host.read(address + (i * stride) as u64, &mut raw[..stride])
                .map_err(|_| INVALID)?;
            let field = |index| memory::at_pointer(host, &raw, pointer * index);
            let n = memory::at_u32(&raw, 4 * pointer);
            if n > 1 || field(3) != 0 || (field(2) == 0) != (n == 0) {
                return Err(INVALID);
            }
            let device = if field(1) == 0 {
                None
            } else {
                let Object::D3d12(Explicit::Device(device)) = self
                    .get(host, field(1), Interface::Unknown)
                    .map_err(|_| INVALID)?
                else {
                    return Err(INVALID);
                };
                Some(device)
            };
            let queue = if n == 0 {
                None
            } else {
                let Object::D3d12(Explicit::Queue(queue)) = self
                    .get(host, field(2), Interface::Unknown)
                    .map_err(|_| INVALID)?
                else {
                    return Err(INVALID);
                };
                Some(queue)
            };
            records.push(Override {
                enabled: memory::at_u32(&raw, 0) != 0,
                device,
                queue,
                node_mask: memory::at_u32(&raw, 4 * pointer + 4),
            });
        }
        Ok(records)
    }

    /// Borrow the legacy object table only for a call. IUnknown delegates to
    /// the original D3D9 identity, including on the 9On12 interface.
    pub fn invoke_d3d9on12_frame(
        &mut self,
        host: &mut impl D3d9Host,
        renderer: &mut impl Renderer,
        objects: &mut Objects,
        slot: u32,
        frame: Frame,
    ) -> Result<Completion> {
        let sig = match slot {
            0 | 3 => Signature::new(3, ReturnKind::HResult),
            1 | 2 => Signature::new(1, ReturnKind::Unsigned),
            4 | 5 => Signature::new(5, ReturnKind::HResult),
            _ => return Err(NO_INTERFACE),
        };
        let args = frame.args(host, sig, None)?;
        let result = (|| {
            if objects.process_id() != self.process_id {
                return Err(INVALID);
            }
            let id = host.d3d9_reference(args[0])?;
            let device = objects.device9_on12(id).map_err(legacy)?;
            match slot {
                0 => {
                    memory::validate_output(host, args[2], memory::pointer_bytes(host))?;
                    let iid = memory::read(host, args[1])?;
                    match objects.query_interface(id, &iid) {
                        Ok(next) => {
                            if let Err(error) = host.publish_d3d9(Some(args[2]), Some(next)) {
                                objects.release(next).map_err(legacy)?;
                                return Err(error);
                            }
                        }
                        Err(status) => {
                            host.publish_d3d9(Some(args[2]), None)?;
                            return Err(legacy(status));
                        }
                    }
                }
                1 => return objects.add_ref(id).map(u64::from).map_err(legacy),
                2 => return objects.release(id).map(u64::from).map_err(legacy),
                3 => {
                    let iid = self.interop_iid(host, args[1], args[2], Interface::Device12_16)?;
                    let underlying = device.get_d3d12_device().map_err(legacy)?;
                    self.output(
                        host,
                        args[2],
                        Object::D3d12(Explicit::Device(underlying)),
                        iid,
                    )?;
                }
                4 => {
                    let iid = self.interop_iid(host, args[3], args[4], Interface::Resource12_2)?;
                    let resource = objects
                        .resource9(host.d3d9_reference(args[1]).map_err(|_| INVALID)?)
                        .map_err(legacy)?;
                    let Object::D3d12(Explicit::Queue(queue)) = self
                        .get(host, args[2], Interface::CommandQueue12)
                        .map_err(|_| INVALID)?
                    else {
                        return Err(INVALID);
                    };
                    let view = match device
                        .unwrap_underlying_resource(renderer, resource, &queue)
                        .map_err(legacy)?
                    {
                        Underlying::Texture(t) => Explicit::Texture(t),
                        Underlying::Buffer(b) => Explicit::Buffer(b),
                    };
                    if let Err(status) = self.output(host, args[4], Object::D3d12(view), iid) {
                        device.cancel_9on12(resource);
                        return Err(status);
                    }
                }
                5 => {
                    let resource = objects
                        .resource9(host.d3d9_reference(args[1]).map_err(|_| INVALID)?)
                        .map_err(legacy)?;
                    let count = args[2] as u32 as usize;
                    let size = memory::pointer_bytes(host);
                    if count != 0 {
                        for (address, width) in [(args[3], 8), (args[4], size)] {
                            let len = count.checked_mul(width).ok_or(INVALID)?;
                            memory::span(host, address, len)
                                .and_then(|()| host.validate_read(address, len))
                                .map_err(|_| INVALID)?;
                        }
                    }
                    let mut waits = Vec::new();
                    waits
                        .try_reserve_exact(count)
                        .map_err(|_| Error::OUT_OF_MEMORY)?;
                    for i in 0..count {
                        let value =
                            u64::from_le_bytes(memory::read(host, args[3] + (i * 8) as u64)?);
                        let fence = memory::pointer(host, args[4] + (i * size) as u64)?;
                        let reference = host.interface(fence).map_err(|_| INVALID)?;
                        let Object::D3d12(Explicit::Fence(fence)) =
                            self.object(reference).map_err(|_| INVALID)?
                        else {
                            return Err(INVALID);
                        };
                        waits.push((fence.as_ref(), value));
                    }
                    device
                        .return_underlying_resource(renderer, resource, &waits)
                        .map_err(legacy)?;
                }
                _ => unreachable!(),
            }
            Ok(0)
        })();
        sig.complete(frame, result)
    }

    fn interop_iid(
        &mut self,
        host: &mut impl Host,
        requested: u64,
        output: u64,
        actual: Interface,
    ) -> Result<Interface> {
        memory::validate_output(host, output, memory::pointer_bytes(host))?;
        if let Some(iid) =
            Interface::from_iid(&memory::read(host, requested)?).filter(|&iid| actual.derives(iid))
        {
            return Ok(iid);
        }
        self.output_optional(host, output, None, Interface::Unknown)?;
        Err(NO_INTERFACE)
    }
}
