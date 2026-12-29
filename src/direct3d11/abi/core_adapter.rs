//! The guest boundary owns only marshaling and COM lifetime. DXCore owns filters
//! and properties, and reads the same DXGI session as the other graphics APIs.
use super::{
    Error, Host, Interface, NO_INTERFACE, Object, Process, Result,
    memory::{self, Arguments},
};
use crate::dxcore::{Adapter, AdapterList, Factory};

impl Process {
    pub fn dxcore_create_adapter_factory(
        &mut self,
        host: &mut impl Host,
        iid: u64,
        output: u64,
    ) -> Result<u64> {
        let factory = Factory::new(&self.factory);
        self.core_output(host, iid, output, |_| Ok(Object::CoreFactory(factory)))
    }

    fn core_output<H: Host>(
        &mut self,
        host: &mut H,
        iid: u64,
        output: u64,
        object: impl FnOnce(&mut H) -> Result<Object>,
    ) -> Result<u64> {
        memory::validate_output(host, output, memory::pointer_bytes(host))?;
        let iid = memory::iid(host, iid);
        let result = iid.and_then(|iid| {
            let object = object(host)?;
            if !object.primary().derives(iid) {
                return Err(NO_INTERFACE);
            }
            Ok((object, iid))
        });
        match result {
            Ok((object, iid)) => self.output_optional(host, output, Some(object), iid),
            Err(error) => {
                self.output_optional(host, output, None, Interface::Unknown)?;
                Err(error)
            }
        }
    }

    pub(super) fn dxcore_call(
        &mut self,
        host: &mut impl Host,
        object: Object,
        slot: u32,
        args: Arguments<'_>,
    ) -> Result<u64> {
        let signature = object.primary().signature(slot).ok_or(NO_INTERFACE)?;
        args.count(usize::from(signature.args) - 1)?;
        match object {
            Object::CoreFactory(factory) => match slot {
                3 => self.core_output(host, args[2], args[3], |host| {
                    let bytes = array(host, args.u32(0), args[1], 16)?;
                    let list = factory.create_adapter_list(bytes.as_chunks::<16>().0)?;
                    Ok(Object::CoreList(list))
                }),
                4 => self.core_output(host, args[1], args[2], |host| {
                    let luid = u64::from_le_bytes(memory::read(host, args[0])?);
                    Ok(Object::CoreAdapter(factory.adapter_by_luid(luid)?))
                }),
                5 => Ok(u64::from(args.u32(0) <= 2)),
                6 => self.core_register(host, &factory, args),
                7 => {
                    self.core_notifications
                        .remove(&args.u32(0))
                        .ok_or(Error::INVALID_ARGUMENT)?;
                    Ok(0)
                }
                8 => self.core_output(host, args[3], args[4], |_| {
                    let list = factory.create_adapter_list_by_workload(
                        args.u32(0),
                        args.u32(1),
                        args.u32(2),
                    )?;
                    Ok(Object::CoreList(list))
                }),
                _ => Err(NO_INTERFACE),
            },
            Object::CoreList(list) => match slot {
                3 => self.core_output(host, args[1], args[2], |_| {
                    Ok(Object::CoreAdapter(list.adapter(args.u32(0))?))
                }),
                4 => Ok(u64::from(list.adapter_count())),
                5 => Ok(u64::from(list.is_stale())),
                6 => self.core_output(host, args[0], args[1], |_| {
                    Ok(Object::CoreFactory(list.factory().clone()))
                }),
                7 => {
                    let bytes = array(host, args.u32(0), args[1], 4)?;
                    let mut order = [0; 3];
                    let mut len = 0;
                    for word in bytes.as_chunks::<4>().0 {
                        let preference = u32::from_le_bytes(*word);
                        if AdapterList::is_preference_supported(preference)
                            && !order[..len].contains(&preference)
                        {
                            order[len] = preference;
                            len += 1;
                        }
                    }
                    if len != 0 {
                        list.sort(&order[..len])?;
                    }
                    Ok(0)
                }
                8 => Ok(u64::from(AdapterList::is_preference_supported(args.u32(0)))),
                _ => Err(NO_INTERFACE),
            },
            Object::CoreAdapter(adapter) => match slot {
                3 => Ok(u64::from(adapter.is_valid())),
                4 => Ok(u64::from(
                    adapter.is_attribute_supported(&memory::read(host, args[0])?),
                )),
                5 => Ok(u64::from(adapter.property_size(args.u32(0)).is_ok())),
                6 => write_value(host, &mut self.core_value, args[1], args[2], |out| {
                    adapter.property(args.u32(0), out)
                }),
                7 => {
                    let width = memory::pointer_bytes(host);
                    memory::validate_output(host, args[1], width)?;
                    let size = adapter.property_size(args.u32(0))? as u64;
                    memory::bytes(host, args[1], &size.to_le_bytes()[..width])
                }
                8 => Ok(u64::from(Adapter::supports_query(args.u32(0)))),
                9 | 11 | 13 => {
                    let state = args.u32(0);
                    let len = size(args[1])?;
                    if len > 0 {
                        memory::span(host, args[2], len)?;
                        host.validate_read(args[2], len)?;
                    }
                    if slot == 13 {
                        if state == 17 {
                            // DXCoreEngineNamePropertyInput ends in a pointer after three UINTs.
                            let pointer = memory::pointer_bytes(host);
                            if len != 12usize.next_multiple_of(pointer) + pointer || args[3] < 4 {
                                return Err(Error::INVALID_ARGUMENT);
                            }
                            let chars =
                                u32::from_le_bytes(memory::read(host, args[2] + 8)?) as usize;
                            if chars != 0 {
                                let name =
                                    memory::pointer(host, args[2] + len as u64 - pointer as u64)?;
                                memory::validate_output(
                                    host,
                                    name,
                                    chars.checked_mul(2).ok_or(Error::INVALID_ARGUMENT)?,
                                )?;
                            }
                        }
                        return write_value(host, &mut self.core_value, args[3], args[4], |out| {
                            if len > 0 && state != 17 {
                                return Err(crate::dxgi::Error::INVALID_ARGUMENT);
                            }
                            adapter.property(state, out)
                        });
                    }
                    let mut details = [0; 8];
                    let details = details.get_mut(..len).ok_or(Error::INVALID_ARGUMENT)?;
                    if len != 0 {
                        host.read(args[2], details)?;
                    }
                    if slot == 11 {
                        let len = size(args[3])?;
                        memory::span(host, args[4], len)?;
                        let mut bytes = [0; 8];
                        let input = bytes.get_mut(..len).ok_or(Error::INVALID_ARGUMENT)?;
                        host.read(args[4], input)?;
                        adapter.set_state(self.process_id, state, details, input)?;
                        return Ok(0);
                    }
                    write_value(host, &mut self.core_value, args[3], args[4], |out| {
                        adapter.query_state(self.process_id, state, details, out)
                    })
                }
                10 => Ok(u64::from(Adapter::supports_set(args.u32(0)))),
                12 => self.core_output(host, args[0], args[1], |_| {
                    Ok(Object::CoreFactory(adapter.factory()))
                }),
                _ => Err(NO_INTERFACE),
            },
            _ => Err(NO_INTERFACE),
        }
    }
}

fn array(host: &impl Host, count: u32, address: u64, stride: usize) -> Result<Vec<u8>> {
    if count == 0 || address == 0 {
        return Err(Error::INVALID_ARGUMENT);
    }
    let len = (count as usize)
        .checked_mul(stride)
        .ok_or(Error::INVALID_ARGUMENT)?;
    memory::read_vec(host, address, len)
}

fn size(word: u64) -> Result<usize> {
    usize::try_from(word).map_err(|_| Error::INVALID_ARGUMENT)
}

fn write_value(
    host: &mut impl Host,
    oversized: &mut Vec<u8>,
    len: u64,
    address: u64,
    fill: impl FnOnce(&mut [u8]) -> crate::dxgi::Result<()>,
) -> Result<u64> {
    let len = size(len)?;
    memory::validate_output(host, address, len)?;
    // All first-class properties, including 127 UTF-16 units plus NUL, fit here.
    let mut scratch = [0; 384];
    // The process owns the staging bytes until the single atomic publish.
    // Both property and state readers initialize their entire output, padding included.
    let bytes = if let Some(out) = scratch.get_mut(..len) {
        out
    } else {
        oversized
            .try_reserve_exact(len.saturating_sub(oversized.len()))
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        oversized.resize(len, 0);
        &mut oversized[..]
    };
    fill(bytes)?;
    memory::bytes(host, address, bytes)
}

impl Process {
    fn core_register(
        &mut self,
        host: &mut impl Host,
        factory: &Factory,
        args: Arguments<'_>,
    ) -> Result<u64> {
        use crate::dxcore::Notification;
        use std::sync::atomic::{AtomicU32, Ordering};

        static NEXT: AtomicU32 = AtomicU32::new(1);
        memory::validate_output(host, args[4], 4)?;
        let registration = (|| {
            if args[2] == 0 {
                return Err(super::POINTER);
            }
            let subject = host
                .interface(args[0])
                .map_err(|_| Error::INVALID_ARGUMENT)?;
            let object = self
                .object(subject)
                .map_err(|_| Error::INVALID_ARGUMENT)?
                .clone();
            let kind = args.u32(1);
            if kind == 3 {
                return Err(Error::INVALID_CALL);
            }
            self.core_notifications
                .try_reserve(1)
                .map_err(|_| Error::OUT_OF_MEMORY)?;
            let mut retain = || host.dxcore_notification(subject, kind, args[2], args[3]);
            let notification = match (&object, kind) {
                (Object::CoreList(list), 0) if factory.same_object(list.factory()) => {
                    Notification::stale(list.clone(), retain()?)?
                }
                (Object::CoreAdapter(adapter), 1) if factory.same_object(&adapter.factory()) => {
                    Notification::removed(adapter.clone(), retain()?)?
                }
                (Object::CoreAdapter(adapter), 2) if factory.same_object(&adapter.factory()) => {
                    Notification::budget(adapter, retain()?)?
                }
                _ => return Err(Error::INVALID_ARGUMENT),
            };
            let cookie = NEXT
                .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
                .map_err(|_| Error::OUT_OF_MEMORY)?;
            Ok((cookie, subject.id, notification))
        })();
        let (cookie, id, notification) = match registration {
            Ok(result) => result,
            Err(error) => {
                memory::bytes(host, args[4], &0u32.to_le_bytes())?;
                return Err(error);
            }
        };
        memory::bytes(host, args[4], &cookie.to_le_bytes())?;
        self.core_notifications.insert(cookie, (id, notification));
        self.core_notifications[&cookie].1.activate();
        Ok(0)
    }
}
