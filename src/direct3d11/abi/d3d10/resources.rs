use super::super::{
    ContextMethod, DeviceMethod, Error, Host, Interface, InterfaceRef, Object, Process, Result,
    Value, Write,
    invoke::{decode_usage, encode_usage},
    memory::{self, Arguments},
    shaders::{Shader, string},
};
use crate::{
    direct3d11::{BufferBind, BufferDesc, Device, ImmediateContext, StreamOutputElement},
    graphics::Renderer,
};

impl Process {
    pub(super) fn d3d10_device_call(
        &mut self,
        host: &mut impl Host,
        device: Device,
        method: DeviceMethod,
        args: Arguments<'_>,
    ) -> Result<u64> {
        match method {
            DeviceMethod::CheckFormatSupport => {
                args.count(2)?;
                let support = device.check_format_support(args.u32(0))? & 0x1ff_ffff;
                return memory::bytes(host, args[1], &support.to_le_bytes());
            }
            DeviceMethod::CreateShaderResourceView if args[1] != 0 => {
                args.count(3)?;
                if memory::at_u32(&memory::read::<8>(host, args[1])?, 4) > 9 {
                    return Err(Error::INVALID_ARGUMENT);
                }
            }
            DeviceMethod::CreateTexture1D
            | DeviceMethod::CreateTexture2D
            | DeviceMethod::CreateTexture3D => {
                args.count(3)?;
                let (bind, misc) = match method {
                    DeviceMethod::CreateTexture1D => (20, 28),
                    DeviceMethod::CreateTexture2D => (32, 40),
                    DeviceMethod::CreateTexture3D => (24, 32),
                    _ => unreachable!(),
                };
                let desc = memory::read_vec(host, args[0], misc + 4)?;
                if memory::at_u32(&desc, bind) & !0x7f != 0
                    || memory::at_u32(&desc, misc) & !0x37 != 0
                {
                    return Err(Error::INVALID_ARGUMENT);
                }
            }
            _ => {}
        }
        self.device_call(host, device, method, args)
    }

    pub(super) fn d3d10_create_buffer(
        &mut self,
        host: &mut impl Host,
        device: &Device,
        args: Arguments<'_>,
    ) -> Result<u64> {
        args.count(3)?;
        let bytes = memory::read::<20>(host, args[0])?;
        let word = |offset| memory::at_u32(&bytes, offset);
        if word(16) != 0 || word(8) & !0x7f != 0 {
            return Err(Error::INVALID_ARGUMENT);
        }
        if args[2] != 0 {
            memory::validate_output(host, args[2], memory::pointer_bytes(host))?;
        }
        let desc = BufferDesc {
            byte_width: word(0),
            usage: decode_usage(word(4), word(12))?,
            bind: BufferBind(word(8)),
        };
        let data = (args[1] != 0)
            .then(|| {
                let data = memory::pointer(host, args[1])?;
                memory::read_vec(host, data, desc.byte_width as usize)
            })
            .transpose()?;
        let buffer = device.create_buffer(desc, data.as_deref())?;
        if args[2] == 0 {
            return Ok(1);
        }
        self.output(
            host,
            args[2],
            Object::Buffer(buffer),
            Interface::D3d10Buffer,
        )?;
        Ok(0)
    }

    pub(super) fn d3d10_geometry_with_output(
        &mut self,
        host: &mut impl Host,
        device: &Device,
        args: Arguments<'_>,
    ) -> Result<u64> {
        args.count(6)?;
        let count = args.u32(3) as usize;
        if count > 64 {
            return Err(Error::INVALID_ARGUMENT);
        }
        let pointer = memory::pointer_bytes(host);
        let stride = pointer + 8;
        let records = if count == 0 {
            Vec::new()
        } else {
            memory::read_vec(host, args[2], count * stride)?
        };
        let names = records
            .chunks_exact(stride)
            .map(|record| {
                let address = memory::at_pointer(host, record, 0);
                (address != 0).then(|| string(host, address)).transpose()
            })
            .collect::<Result<Vec<_>>>()?;
        let elements: Vec<_> = records
            .chunks_exact(stride)
            .zip(&names)
            .map(|(record, name)| StreamOutputElement {
                semantic: name.as_deref(),
                semantic_index: memory::at_u32(record, pointer),
                first_component: record[pointer + 4],
                components: record[pointer + 5],
                output_slot: record[pointer + 6],
            })
            .collect();
        let mut counts = [0u32; 4];
        let mut registers = 0u32;
        for element in &elements {
            let slot = counts
                .get_mut(usize::from(element.output_slot))
                .ok_or(Error::INVALID_ARGUMENT)?;
            *slot += 1;
            registers += u32::from(element.components);
        }
        if registers > 64 || counts[1..].iter().any(|&v| v > 0) && counts.iter().any(|&v| v > 1) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let stride = [args.u32(4)];
        let strides = if stride[0] != 0 && counts[1..] == [0; 3] {
            &stride[..]
        } else {
            &[]
        };
        let bytecode = memory::read_vec(
            host,
            args[0],
            usize::try_from(args[1]).map_err(|_| Error::INVALID_ARGUMENT)?,
        )?;
        let geometry = device
            .create_geometry_shader_with_stream_output(&bytecode, &elements, strides, true)?;
        self.output_shader(host, args[5], Shader::Geometry(geometry))
    }

    pub(super) fn d3d10_stream_output(
        &mut self,
        host: &mut impl Host,
        context: &ImmediateContext,
        args: Arguments<'_>,
    ) -> Result<u64> {
        args.count(3)?;
        let count = args.u32(0) as usize;
        if count > 4 {
            return Err(Error::INVALID_ARGUMENT);
        }
        let profile = context.device();
        let mut offsets = profile
            .2
            .d3d10
            .as_ref()
            .unwrap()
            .stream_output_offsets
            .get();
        let targets = context.stream_output_targets();
        for (offset, target) in offsets.iter_mut().zip(&targets) {
            if target.is_none() {
                *offset = 0;
            }
        }
        let out = offsets.map(u32::to_le_bytes).concat();
        let offset_write = (args[2] != 0 && count != 0).then_some(Write {
            address: args[2],
            value: Value::Bytes(&out[..count * 4]),
        });
        if offset_write.is_some() {
            memory::validate_output(host, args[2], count * 4)?;
        }
        let pointer = memory::pointer_bytes(host);
        let buffers = targets
            .into_iter()
            .take(if args[1] == 0 { 0 } else { count })
            .enumerate()
            .map(|(index, buffer)| {
                (
                    args[1].wrapping_add((index * pointer) as u64),
                    buffer.map(Object::Buffer),
                    Interface::D3d10Buffer,
                )
            });
        if args[1] != 0 && count != 0 {
            memory::validate_output(host, args[1], count * pointer)?;
        }
        self.output_array_with(host, buffers, offset_write)
    }

    pub(super) fn d3d10_child_call(
        &mut self,
        host: &mut impl Host,
        renderer: &mut impl Renderer,
        reference: InterfaceRef,
        object: Object,
        slot: u32,
        args: Arguments<'_>,
    ) -> Result<u64> {
        let interface = reference.interface;
        if interface == Interface::D3d10Multithread {
            let Object::Device(device) = object else {
                return Err(super::super::NO_INTERFACE);
            };
            let profile = device.2.d3d10.as_ref().unwrap();
            let thread = host.guest_thread_id();
            return match slot {
                3 => {
                    args.count(0)?;
                    let depth = match profile.thread_owner.get() {
                        None => 1,
                        Some((owner, depth)) if owner == thread => {
                            depth.checked_add(1).ok_or(Error::OUT_OF_MEMORY)?
                        }
                        _ => return Err(Error::INVALID_CALL),
                    };
                    profile.thread_owner.set(Some((thread, depth)));
                    Ok(0)
                }
                4 => {
                    args.count(0)?;
                    let Some((owner, depth)) = profile.thread_owner.get() else {
                        return Err(Error::INVALID_CALL);
                    };
                    if owner != thread {
                        return Err(Error::INVALID_CALL);
                    }
                    profile
                        .thread_owner
                        .set((depth > 1).then_some((owner, depth - 1)));
                    Ok(0)
                }
                5 => {
                    args.count(1)?;
                    Ok(u64::from(profile.multithread.replace(args.u32(0) != 0)))
                }
                6 => {
                    args.count(0)?;
                    Ok(u64::from(profile.multithread.get()))
                }
                _ => Err(super::super::NO_INTERFACE),
            };
        }
        if interface.derives(Interface::D3d10Resource) {
            match slot {
                8 | 9 => return self.resource_priority(reference, slot, args),
                11 => return self.d3d10_unmap(host, reference, args),
                _ => {}
            }
        }
        match object {
            Object::Buffer(buffer) => match slot {
                3 => self.child_device(host, args, buffer.device()),
                7 => {
                    args.count(1)?;
                    memory::bytes(host, args[0], &1u32.to_le_bytes())
                }
                12 => {
                    args.count(1)?;
                    let desc = buffer.desc();
                    let (usage, access) = encode_usage(desc.usage);
                    let words = [desc.byte_width, usage, desc.bind.0, access, 0];
                    memory::bytes(host, args[0], &words.map(u32::to_le_bytes).concat())
                }
                _ => Err(super::super::NO_INTERFACE),
            },
            Object::Texture2D(_) | Object::Texture3D(_) => {
                self.texture_call(host, object, if slot == 12 { 10 } else { slot }, args)
            }
            Object::TextureSrv(_) | Object::RenderTarget(_) | Object::DepthStencil(_) => {
                self.texture_call(host, object, if slot == 9 { 8 } else { slot }, args)
            }
            Object::BufferSrv(_) => {
                self.buffer_view_call(host, object, if slot == 9 { 8 } else { slot }, args)
            }
            Object::Blend(state) if matches!(slot, 7 | 8) => {
                self.d3d10_blend_desc(host, &state, args, slot == 8)
            }
            Object::Blend(_)
            | Object::Sampler(_)
            | Object::Rasterizer(_)
            | Object::DepthState(_) => self.output_state_call(host, object, slot, args),
            Object::Shader(shader) if slot == 3 => self.child_device(host, args, shader.device()),
            Object::InputLayout(layout) if slot == 3 => {
                self.child_device(host, args, layout.device())
            }
            Object::Query(query) => match slot {
                3 => self.child_device(host, args, query.device()),
                7..=9 => {
                    let context = Object::Immediate(query.device().immediate_context());
                    let method = match slot {
                        7 => ContextMethod::Begin,
                        8 => ContextMethod::End,
                        _ => ContextMethod::GetData,
                    };
                    // Use the COM identity already validated by this child call.
                    self.d3d10_query_method(host, renderer, &context, query, method, args)
                }
                10 => {
                    args.count(0)?;
                    Ok(query.d3d10_size().into())
                }
                11 => {
                    args.count(1)?;
                    memory::bytes(host, args[0], &query.desc())
                }
                _ => Err(super::super::NO_INTERFACE),
            },
            _ => Err(super::super::NO_INTERFACE),
        }
    }
}
