use super::{
    Device, Error, Host, Interface, InterfaceRef, NOT_IMPLEMENTED, Object, Process, Result,
    memory::{self, Arguments},
};
use crate::graphics::{CommandAnnotation, Renderer};
use std::rc::Rc;

impl Process {
    pub(super) fn device2_call(
        &mut self,
        host: &mut impl Host,
        device: Device,
        slot: u32,
        args: Arguments<'_>,
    ) -> Result<u64> {
        match slot {
            50 | 51 => {
                self.versioned_context(host, &device, Interface::DeviceContext2, slot == 51, args)
            }
            52 => self.resource_tiling(host, &device, args),
            53 => {
                args.count(4)?;
                let flags = args.u32(2);
                if flags & !1 != 0 {
                    return Err(Error::INVALID_ARGUMENT);
                }
                let levels = if flags == 0 {
                    device.check_multisample_quality_levels(args.u32(0), args.u32(1))?
                } else {
                    device.check_tiled_multisample_quality_levels(args.u32(0), args.u32(1))?
                };
                memory::bytes(host, args[3], &levels.to_le_bytes())
            }
            _ => Err(NOT_IMPLEMENTED),
        }
    }

    pub(super) fn context2_call(
        &mut self,
        host: &mut impl Host,
        renderer: &mut impl Renderer,
        context: Object,
        reference: InterfaceRef,
        slot: u32,
        args: Arguments<'_>,
    ) -> Result<u64> {
        match slot {
            134..=139 => return self.tile_call(host, renderer, context, slot, args),
            140 | 143 => args.count(0),
            141 | 142 => args.count(2),
            _ => return Err(NOT_IMPLEMENTED),
        }?;
        let enabled = host.d3d11_annotations_enabled(InterfaceRef {
            interface: Interface::DeviceContext,
            ..reference
        });
        if slot == 140 {
            return Ok(u64::from(enabled));
        }
        if !enabled {
            return Ok(0);
        }
        let annotation = if slot == 143 {
            CommandAnnotation::End
        } else {
            let label = annotation_label(host, args[0])?;
            let value = args.u32(1) as i32;
            if slot == 142 {
                CommandAnnotation::Begin { label, value }
            } else {
                CommandAnnotation::Marker { label, value }
            }
        };
        match context {
            Object::Immediate(context) => context.annotate(renderer, &annotation)?,
            Object::Deferred(context) => context.borrow_mut().record_annotation(annotation)?,
            _ => unreachable!(),
        }
        Ok(0)
    }
}

fn annotation_label(host: &impl Host, mut address: u64) -> Result<Rc<str>> {
    if address == 0 {
        return Ok(Rc::from(""));
    }
    let mut units = Vec::new();
    loop {
        let unit = u16::from_le_bytes(memory::read(host, address)?);
        if unit == 0 {
            return Ok(Rc::from(String::from_utf16_lossy(&units)));
        }
        units.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
        units.push(unit);
        address = address.checked_add(2).ok_or(super::POINTER)?;
    }
}
