use super::{
    ContextMethod, DeviceMethod, Error, Host, Interface, NOT_IMPLEMENTED, Object, Process, Result,
    bindings::immediate_view,
    memory::{self, Arguments},
};
use crate::{
    direct3d11::{
        Buffer, BufferLayout, Device, UavCounter,
        compute::{UavClear, decode_typed_buffer_format},
    },
    graphics::Renderer,
};

const UNKNOWN_FORMAT: u32 = 0;
const R32_TYPELESS: u32 = 39;
const BUFFER: u32 = 1;
const BUFFEREX: u32 = 11;
const RAW: u32 = 1;
const APPEND: u32 = 2;
const COUNTER: u32 = 4;

impl Process {
    pub(super) fn create_buffer_view(
        &self,
        host: &impl Host,
        device: &Device,
        method: DeviceMethod,
        buffer: &Buffer,
        address: u64,
    ) -> Result<Object> {
        let uav = method == DeviceMethod::CreateUnorderedAccessView;
        let mut bytes = [0; 24];
        if address != 0 {
            if uav {
                bytes[..20].copy_from_slice(&memory::read::<20>(host, address)?);
            } else {
                bytes = memory::read::<24>(host, address)?;
            }
        }
        let word = |index: usize| memory::at_u32(&bytes, index * 4);
        let explicit_elements = || -> Result<_> {
            let first = word(2);
            let end = first.checked_add(word(3)).ok_or(Error::INVALID_ARGUMENT)?;
            Ok(first..end)
        };
        if address != 0 && !matches!(word(0), UNKNOWN_FORMAT | R32_TYPELESS) {
            if word(1) != BUFFER || uav && word(4) != 0 {
                return Err(Error::INVALID_ARGUMENT);
            }
            let format = decode_typed_buffer_format(word(0)).ok_or(Error::UNSUPPORTED)?;
            let elements = explicit_elements()?;
            return if uav {
                device
                    .create_typed_buffer_unordered_access_view(buffer, format, elements)
                    .map(Object::BufferUav)
            } else {
                device
                    .create_typed_buffer_shader_resource_view(buffer, format, elements)
                    .map(Object::BufferSrv)
            };
        }
        let layout = buffer.layout().ok_or(Error::INVALID_ARGUMENT)?;
        let raw = layout == BufferLayout::Raw;
        let format = if raw { R32_TYPELESS } else { UNKNOWN_FORMAT };
        let dimension = if raw && !uav { BUFFEREX } else { BUFFER };
        let flags = if raw { RAW } else { 0 };
        let mut counter = None;
        let elements = if address == 0 {
            0..buffer.desc().byte_width / layout.stride()
        } else {
            let actual_flags = if uav || raw { word(4) } else { 0 };
            if word(0) != format || word(1) != dimension {
                return Err(Error::INVALID_ARGUMENT);
            }
            counter = match actual_flags {
                value if value == flags => None,
                APPEND if uav && !raw => Some(UavCounter::Append),
                COUNTER if uav && !raw => Some(UavCounter::Counter),
                _ => return Err(Error::INVALID_ARGUMENT),
            };
            explicit_elements()?
        };
        if !uav {
            return Ok(Object::BufferSrv(
                device.create_buffer_shader_resource_view(buffer, elements)?,
            ));
        }
        let view = if let Some(counter) = counter {
            device.create_buffer_unordered_access_view_with_counter(buffer, elements, counter)?
        } else {
            device.create_buffer_unordered_access_view(buffer, elements)?
        };
        Ok(Object::BufferUav(view))
    }

    pub(super) fn buffer_view_call(
        &mut self,
        host: &mut impl Host,
        object: Object,
        slot: u32,
        args: Arguments<'_>,
    ) -> Result<u64> {
        let (device, resource, elements, format, uav, counter) = match object {
            Object::BufferSrv(view) => (
                view.device(),
                view.resource(),
                view.elements(),
                view.typed_format(),
                false,
                None,
            ),
            Object::BufferUav(view) => (
                view.device(),
                view.resource(),
                view.elements(),
                view.typed_format(),
                true,
                view.counter_mode(),
            ),
            _ => unreachable!(),
        };
        match slot {
            3 => self.child_device(host, args, device),
            7 => {
                args.count(1)?;
                self.output(host, args[0], Object::Buffer(resource), Interface::Resource)?;
                Ok(0)
            }
            8 | 9 => {
                args.count(1)?;
                let raw = format.is_none() && resource.layout() == Some(BufferLayout::Raw);
                let format = format
                    .map_or(if raw { R32_TYPELESS } else { UNKNOWN_FORMAT }, |value| {
                        value as u32
                    });
                let dimension = if raw && !uav { BUFFEREX } else { BUFFER };
                let flags = match (raw, counter) {
                    (true, _) => RAW,
                    (_, Some(UavCounter::Append)) => APPEND,
                    (_, Some(UavCounter::Counter)) => COUNTER,
                    _ => 0,
                };
                let words = [
                    format,
                    dimension,
                    elements.start,
                    elements.end - elements.start,
                    flags,
                    0,
                ];
                let mut bytes = [0; 28];
                for (slot, word) in bytes.chunks_exact_mut(4).zip(words) {
                    slot.copy_from_slice(&word.to_le_bytes());
                }
                let size = if uav { 20 } else { 24 } + if slot == 9 { 4 } else { 0 };
                memory::bytes(host, args[0], &bytes[..size])
            }
            _ => Err(NOT_IMPLEMENTED),
        }
    }

    pub(super) fn compute_views(
        &mut self,
        host: &mut impl Host,
        context: &Object,
        method: ContextMethod,
        args: Arguments<'_>,
    ) -> Result<u64> {
        use ContextMethod::*;
        let (set, uav) = match method {
            CSSetShaderResources => (true, false),
            CSGetShaderResources => (false, false),
            CSSetUnorderedAccessViews => (true, true),
            CSGetUnorderedAccessViews => (false, true),
            _ => unreachable!(),
        };
        args.count(if set && uav { 4 } else { 3 })?;
        let start = args.u32(0);
        let count = args.u32(1);
        let end = start.checked_add(count).ok_or(Error::INVALID_ARGUMENT)?;
        if end
            > if uav {
                immediate_view(context).uav_slots() as u32
            } else {
                128
            }
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        if count == 0 {
            return Ok(0);
        }
        let interface = if uav {
            Interface::UnorderedAccessView
        } else {
            Interface::ShaderResourceView
        };
        let pointer = memory::pointer_bytes(host);
        let slot_address = |base: u64, index: u32| base + (pointer * index as usize) as u64;
        if !set {
            memory::span(host, args[2], pointer * count as usize)?;
            let view = immediate_view(context);
            let entries = (start..end).map(|slot| {
                let object = if uav {
                    view.compute_unordered_access_view(slot)
                        .map(Object::BufferUav)
                        .or_else(|| {
                            view.compute_texture_unordered_access_view(slot)
                                .map(Object::TextureUav)
                        })
                } else {
                    view.compute_shader_resource(slot)
                        .map(Object::BufferSrv)
                        .or_else(|| view.compute_texture_resource(slot).map(Object::TextureSrv))
                };
                (slot_address(args[2], slot - start), object, interface)
            });
            return self.output_array(host, entries);
        }
        if args[2] != 0 {
            memory::span(host, args[2], pointer * count as usize)?;
        }
        let init = if uav { args[3] } else { 0 };
        if init != 0 {
            memory::span(host, init, count as usize * 4)?;
        }
        let device = immediate_view(context).device();
        let mut views = Vec::new();
        views
            .try_reserve_exact(count as usize)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        for index in 0..count {
            let address = if args[2] == 0 {
                0
            } else {
                memory::pointer(host, slot_address(args[2], index))?
            };
            let view = if address == 0 {
                None
            } else {
                let object = self.get(host, address, interface)?;
                let owner = match &object {
                    Object::BufferSrv(view) => view.device(),
                    Object::TextureSrv(view) => view.device(),
                    Object::BufferUav(view) => view.device(),
                    Object::TextureUav(view) => view.device(),
                    _ => return Err(Error::UNSUPPORTED),
                };
                if !device.same_object(&owner) {
                    return Err(Error::INVALID_ARGUMENT);
                }
                Some(object)
            };
            let initial_count = if init == 0 {
                u32::MAX
            } else {
                u32::from_le_bytes(memory::read(host, init + u64::from(index) * 4)?)
            };
            views.push((view, initial_count));
        }
        if uav
            && views.iter().enumerate().any(|(index, (view, _))| {
                view.as_ref().is_some_and(|view| {
                    views[..index]
                        .iter()
                        .filter_map(|(earlier, _)| earlier.as_ref())
                        .any(|earlier| match (earlier, view) {
                            (Object::BufferUav(a), Object::BufferUav(b)) => {
                                a.resource().same_object(&b.resource())
                            }
                            (Object::TextureUav(a), Object::TextureUav(b)) => a.overlaps(b),
                            _ => false,
                        })
                })
            })
        {
            // The native void setter ignores a batch writing the same subresource twice.
            return Ok(0);
        }
        for (slot, (view, initial_count)) in (start..end).zip(views) {
            match (context, view) {
                (Object::Immediate(ctx), Some(Object::BufferSrv(view))) if !uav => {
                    ctx.set_compute_shader_resource(slot, Some(&view))?
                }
                (Object::Deferred(ctx), Some(Object::BufferSrv(view))) if !uav => ctx
                    .borrow_mut()
                    .set_compute_shader_resource(slot, Some(&view))?,
                (Object::Immediate(ctx), Some(Object::TextureSrv(view))) if !uav => {
                    ctx.set_compute_texture_resource(slot, Some(&view))?
                }
                (Object::Deferred(ctx), Some(Object::TextureSrv(view))) if !uav => ctx
                    .borrow_mut()
                    .set_compute_texture_resource(slot, Some(&view))?,
                (Object::Immediate(ctx), None) if !uav => {
                    ctx.set_compute_shader_resource(slot, None)?
                }
                (Object::Deferred(ctx), None) if !uav => {
                    ctx.borrow_mut().set_compute_shader_resource(slot, None)?
                }
                (Object::Immediate(ctx), Some(Object::BufferUav(view))) => ctx
                    .set_compute_unordered_access_view_with_initial_count(
                        slot,
                        Some(&view),
                        initial_count,
                    )?,
                (Object::Deferred(ctx), Some(Object::BufferUav(view))) => ctx
                    .borrow_mut()
                    .set_compute_unordered_access_view_with_initial_count(
                        slot,
                        Some(&view),
                        initial_count,
                    )?,
                (Object::Immediate(ctx), Some(Object::TextureUav(view))) => {
                    ctx.set_compute_texture_unordered_access_view(slot, Some(&view))?
                }
                (Object::Deferred(ctx), Some(Object::TextureUav(view))) => ctx
                    .borrow_mut()
                    .set_compute_texture_unordered_access_view(slot, Some(&view))?,
                (Object::Immediate(ctx), None) => {
                    ctx.set_compute_unordered_access_view(slot, None)?
                }
                (Object::Deferred(ctx), None) => ctx
                    .borrow_mut()
                    .set_compute_unordered_access_view(slot, None)?,
                _ => unreachable!(),
            }
        }
        Ok(0)
    }

    pub(super) fn clear_guest_uav(
        &self,
        host: &impl Host,
        renderer: &mut impl Renderer,
        context: &Object,
        method: ContextMethod,
        args: Arguments<'_>,
    ) -> Result<u64> {
        args.count(2)?;
        let view = self.get(host, args[0], Interface::UnorderedAccessView)?;
        let bytes = memory::read::<16>(host, args[1])?;
        let values = std::array::from_fn(|i| memory::at_u32(&bytes, i * 4));
        let clear = if method == ContextMethod::ClearUnorderedAccessViewFloat {
            UavClear::Float(values.map(f32::from_bits))
        } else {
            UavClear::Uint(values)
        };
        match (context, view) {
            (Object::Immediate(ctx), Object::BufferUav(view)) => {
                ctx.clear_buffer_uav(renderer, &view, clear)
            }
            (Object::Deferred(ctx), Object::BufferUav(view)) => {
                ctx.borrow_mut().clear_buffer_uav(&view, clear)
            }
            (Object::Immediate(ctx), Object::TextureUav(view)) => {
                ctx.clear_texture_uav(renderer, &view, clear)
            }
            (Object::Deferred(ctx), Object::TextureUav(view)) => {
                ctx.borrow_mut().clear_texture_uav(&view, clear)
            }
            _ => return Err(Error::INVALID_ARGUMENT),
        }?;
        Ok(0)
    }

    pub(super) fn copy_guest_structure_count(
        &self,
        host: &impl Host,
        renderer: &mut impl Renderer,
        context: &Object,
        args: Arguments<'_>,
    ) -> Result<u64> {
        args.count(3)?;
        let destination = self.buffer(host, args[0])?.ok_or(Error::INVALID_ARGUMENT)?;
        let Object::BufferUav(view) = self.get(host, args[2], Interface::UnorderedAccessView)?
        else {
            return Err(Error::INVALID_ARGUMENT);
        };
        match context {
            Object::Immediate(ctx) => {
                ctx.copy_structure_count(renderer, &destination, args.u32(1), &view)
            }
            Object::Deferred(ctx) => {
                ctx.borrow_mut()
                    .copy_structure_count(&destination, args.u32(1), &view)
            }
            _ => unreachable!(),
        }?;
        Ok(0)
    }
}
