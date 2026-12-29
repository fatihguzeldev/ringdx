use super::{
    ContextMethod, DeviceMethod, Error, Host, Interface, InterfaceRef, NOT_IMPLEMENTED, Object,
    Process, Result, SwapChainMethod, creation,
    memory::{self, Arguments},
};
use crate::{
    direct3d11::{Adjacency, BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device},
    dxgi,
    graphics::{
        Renderer,
        modern::InputTopology,
        programmable::{Assembly, IndexWidth},
    },
};
use std::{cell::RefCell, rc::Rc};

impl Process {
    pub(super) async fn invoke_method(
        &mut self,
        host: &mut impl Host,
        renderer: &mut impl Renderer,
        reference: InterfaceRef,
        object: Object,
        slot: u32,
        args: Arguments<'_>,
    ) -> Result<u64> {
        if super::dxgi_13::handles(reference.interface, slot) {
            return self
                .dxgi_13_call(host, renderer, reference.interface, object, slot, args)
                .await;
        }
        if reference.interface == Interface::D2dGdiInteropRenderTarget {
            let Object::Canvas(target) = object else {
                return Err(super::NO_INTERFACE);
            };
            return target.interop(host, renderer, slot, args).await;
        }
        if reference.interface == Interface::D2dMultithread {
            let Object::Canvas(factory) = object else {
                return Err(super::NO_INTERFACE);
            };
            args.count(0)?;
            return factory.multithread(host.guest_thread_id(), slot);
        }
        // ID3D10Multithread and ID3D11Multithread use the same IID and vtable.
        if reference.interface == Interface::D3d10Multithread {
            let state = match &object {
                Object::Device(device) => &device.2.thread_state,
                Object::Immediate(context) => &context.0.2.thread_state,
                _ => return Err(super::NO_INTERFACE),
            };
            args.count(usize::from(slot == 5))?;
            return match slot {
                3 => state.enter(host.guest_thread_id()).map(|()| 0),
                4 => state.leave(host.guest_thread_id()).map(|()| 0),
                5 => Ok(u64::from(state.set_protected(args.u32(0) != 0))),
                6 => Ok(u64::from(state.protected())),
                _ => Err(super::NO_INTERFACE),
            };
        }
        if super::d3d10::handles(reference.interface) {
            return self
                .d3d10_method(host, renderer, reference, object, slot, args)
                .await;
        }
        match object {
            Object::Video(_) => {
                self.video_call(host, renderer, reference.interface, object, slot, args)
            }
            _ if reference.interface.derives(Interface::VideoDevice)
                || reference.interface.derives(Interface::VideoContext) =>
            {
                self.video_call(host, renderer, reference.interface, object, slot, args)
            }
            Object::Device(device) if reference.interface.derives(Interface::On12) => {
                self.on12_call(host, &device, slot, args)
            }
            Object::RootData(value) => value.invoke(host, slot, args),
            Object::Canvas(value) => {
                self.canvas_method(host, renderer, reference.id, value, slot, args)
                    .await
            }
            Object::D3d12(super::d3d12::Object::Device(d))
                if reference.interface == Interface::VideoDevice12 =>
            {
                self.video_device12(host, d, slot, args)
            }
            Object::D3d12(super::d3d12::Object::State(state))
                if reference
                    .interface
                    .derives(Interface::StateObjectProperties12) =>
            {
                self.state_properties12(host, reference.id, &state, slot, args)
            }
            Object::D3d12(value) => {
                self.explicit_call(host, renderer, reference.id, value, slot, args)
                    .await
            }
            _ if reference.interface == Interface::DxgiResource1 && slot >= 12 => {
                self.dxgi_resource1_call(host, object, slot, args)
            }
            _ if reference.interface.derives(Interface::DxgiResource) => {
                self.dxgi_resource_call(host, reference, object, slot, args)
            }
            Object::Texture2D(texture) if reference.interface == Interface::DxgiKeyedMutex => {
                self.dxgi_keyed_call(host, renderer, reference, texture, slot, args)
                    .await
            }
            Object::Texture2D(texture) if reference.interface.derives(Interface::DxgiSurface) => {
                self.dxgi_surface_call(host, renderer, reference, (&texture, 0), slot, args)
                    .await
            }
            Object::SubresourceSurface(view) => {
                self.dxgi_surface_call(
                    host,
                    renderer,
                    reference,
                    (&view.texture, view.index),
                    slot,
                    args,
                )
                .await
            }
            _ if reference.interface.derives(Interface::Resource) && matches!(slot, 8 | 9) => {
                self.resource_priority(reference, slot, args)
            }
            Object::Device(device)
                if reference.interface.derives(Interface::Device1) && matches!(slot, 48 | 49) =>
            {
                self.open_shared_resource1(host, &device, args, slot == 49)
            }
            Object::Device(device) if reference.interface.derives(Interface::Device) => {
                if let Some(method) = DeviceMethod::from_slot(slot) {
                    self.device_call(host, device, method, args)
                } else if slot >= Interface::Device3.slots() {
                    self.device4_call(host, device, slot, args)
                } else if slot >= Interface::Device2.slots() {
                    self.device3_call(host, device, slot, args)
                } else if slot >= Interface::Device1.slots() {
                    self.device2_call(host, device, slot, args)
                } else {
                    self.device1_call(host, renderer, device, slot, args)
                }
            }
            Object::Device(device) if matches!(slot, 6 | 7 | 10..=13) => {
                self.dxgi_device_call(host, &device, slot, args)
            }
            Object::Device(device) if matches!(slot, 14..=16) => {
                self.dxgi_device2_call(host, renderer, &device, slot, args)
                    .await
            }
            Object::Device(device) if slot == 8 => {
                self.dxgi_create_surface(host, renderer, &device, args)
                    .await
            }
            Object::Device(device) if slot == 9 => {
                self.dxgi_resource_residency(host, renderer, &device, args)
            }
            Object::CoreFactory(_) | Object::CoreAdapter(_) | Object::CoreList(_) => {
                self.dxcore_call(host, object, slot, args)
            }
            Object::Factory(factory) if slot == 10 => {
                self.factory_create_swap_chain(host, renderer, &factory, args)
                    .await
            }
            Object::Factory(factory) if reference.interface == Interface::DxgiDisplayControl => {
                match slot {
                    3 => {
                        args.count(0)?;
                        Ok(0)
                    }
                    4 => {
                        args.count(1)?;
                        factory.set_stereo_request(args.u32(0) != 0);
                        Ok(0)
                    }
                    _ => Err(NOT_IMPLEMENTED),
                }
            }
            Object::Factory(factory) if slot == 17 => {
                self.dxgi_shared_resource_luid(host, &factory, args)
            }
            Object::Factory(factory) if matches!(slot, 14..=16 | 18..=24 | 32..=34) => {
                self.dxgi_factory2_present_call(host, renderer, &factory, slot, args)
                    .await
            }
            Object::Factory(factory) => self.dxgi_factory_call(host, &factory, slot, args),
            Object::Adapter(adapter) if slot == 7 => {
                args.count(2)?;
                self.enum_monitor_output(host, &adapter, args.u32(0), args[1])
            }
            Object::Adapter(adapter) => self.dxgi_adapter_call(host, &adapter, slot, args),
            Object::Monitor(monitor) if slot == 22 => {
                self.duplicate_dxgi_output(host, renderer, monitor, args)
            }
            Object::Monitor(monitor) => {
                self.dxgi_output_call(host, renderer, &monitor, slot, args)
                    .await
            }
            Object::Duplication(duplication) => {
                self.dxgi_duplication_call(host, reference, &duplication, slot, args)
                    .await
            }
            Object::Fence(fence) => self.fence_call(host, fence, slot, args).await,
            Object::Immediate(_) | Object::Deferred(_) => {
                if slot >= Interface::DeviceContext3.slots() {
                    return self.context4_call(host, renderer, object, slot, args);
                }
                let Some(method) = ContextMethod::from_slot(slot) else {
                    if slot >= Interface::DeviceContext2.slots() {
                        return self.context3_call(host, renderer, object, slot, args);
                    }
                    if slot >= Interface::DeviceContext1.slots() {
                        return self.context2_call(host, renderer, object, reference, slot, args);
                    }
                    return self.context1_call(host, renderer, object, slot, args);
                };
                match method {
                    ContextMethod::Map => {
                        self.map(host, renderer, object, reference.id, args).await
                    }
                    ContextMethod::Unmap => self.unmap(host, reference.id, args),
                    _ => self.context_call(host, renderer, object, method, args),
                }
            }
            Object::SwapChain(chain) if slot == 22 => {
                drop(chain);
                self.dxgi_present1(host, renderer, reference, args).await
            }
            Object::SwapChain(chain) if matches!(slot, 39 | 43) => {
                drop(chain);
                self.swap_chain_mut(host, renderer, reference, slot, args)
                    .await
            }
            Object::SwapChain(chain) if matches!(slot, 18..=21 | 23..=28 | 41) => {
                self.dxgi_swap_chain1_call(host, &chain, slot, args)
            }
            Object::SwapChain(chain) => {
                match SwapChainMethod::from_slot(slot).ok_or(NOT_IMPLEMENTED)? {
                    SwapChainMethod::Present
                    | SwapChainMethod::ResizeBuffers
                    | SwapChainMethod::ResizeTarget => {
                        drop(chain);
                        self.swap_chain_mut(host, renderer, reference, slot, args)
                            .await
                    }
                    SwapChainMethod::GetDevice => {
                        args.count(2)?;
                        let iid = memory::iid(host, args[0])?;
                        self.output(host, args[1], chain.borrow().device_object(), iid)?;
                        Ok(0)
                    }
                    SwapChainMethod::GetParent => {
                        args.count(2)?;
                        let iid = memory::iid(host, args[0])?;
                        let factory = chain.borrow().dxgi().factory().clone();
                        self.output(host, args[1], Object::Factory(factory), iid)?;
                        Ok(0)
                    }
                    SwapChainMethod::GetBuffer => {
                        args.count(3)?;
                        let iid = memory::iid(host, args[1])?;
                        let buffer = chain.borrow().buffer(args.u32(0))?;
                        self.output(host, args[2], buffer, iid)?;
                        Ok(0)
                    }
                    SwapChainMethod::GetDesc => {
                        args.count(1)?;
                        super::swap_chain::get_desc(host, args[0], chain.borrow().dxgi())
                    }
                    SwapChainMethod::GetContainingOutput => {
                        args.count(1)?;
                        let chain = chain.borrow();
                        if let Some(state) = chain.dxgi().active_fullscreen() {
                            if args[0] == 0 {
                                return Err(Error::INVALID_CALL);
                            }
                            self.output(
                                host,
                                args[0],
                                Object::Monitor(state.monitor.clone()),
                                Interface::DxgiOutput,
                            )?;
                            return Ok(0);
                        }
                        let dxgi::Output::Window { handle, .. } = chain.dxgi().desc().output else {
                            return Err(Error::UNSUPPORTED);
                        };
                        self.monitor_output(
                            host,
                            chain.dxgi().device().adapter().parent(),
                            dxgi::MonitorTarget::Window(handle),
                            args[0],
                        )
                    }
                    SwapChainMethod::GetFrameStatistics => {
                        args.count(1)?;
                        super::fullscreen::frame_statistics(host, chain.borrow().dxgi(), args[0])
                    }
                    SwapChainMethod::GetLastPresentCount => {
                        args.count(1)?;
                        memory::bytes(
                            host,
                            args[0],
                            &chain.borrow().dxgi().present_count().to_le_bytes(),
                        )
                    }
                    SwapChainMethod::SetFullscreenState => {
                        args.count(2)?;
                        self.set_fullscreen(
                            host,
                            chain.borrow_mut().dxgi_mut(),
                            args.u32(0) != 0,
                            args[1],
                        )
                    }
                    SwapChainMethod::GetFullscreenState => {
                        args.count(2)?;
                        self.get_fullscreen(host, chain.borrow().dxgi(), args[0], args[1])
                    }
                    _ => Err(NOT_IMPLEMENTED),
                }
            }
            Object::Buffer(buffer) => match slot {
                3 => self.child_device(host, args, buffer.device()),
                7 => {
                    args.count(1)?;
                    memory::bytes(host, args[0], &1u32.to_le_bytes())
                }
                10 => {
                    args.count(1)?;
                    let desc = buffer.desc();
                    let (usage, mut access) = encode_usage(desc.usage);
                    if let Some(default_access) = buffer.1.default_cpu_access {
                        access = encode_cpu_access(default_access);
                    }
                    let (misc, structure) = match buffer.layout() {
                        Some(BufferLayout::Raw) => (0x20, 0),
                        Some(BufferLayout::Structured { stride }) => (0x40, stride),
                        None => (0, 0),
                    };
                    let misc = misc
                        | (u32::from(buffer.1.indirect) * 0x10)
                        | (u32::from(buffer.1.memory.tiled_resource().is_some())
                            * super::revision2_tiles::TILED)
                        | (u32::from(buffer.1.memory.tile_pool().is_some())
                            * super::revision2_tiles::TILE_POOL);
                    let bytes = [desc.byte_width, usage, desc.bind.0, access, misc, structure]
                        .map(u32::to_le_bytes)
                        .concat();
                    memory::bytes(host, args[0], &bytes)
                }
                _ => Err(NOT_IMPLEMENTED),
            },
            Object::Texture2D(_)
            | Object::Texture3D(_)
            | Object::RenderTarget(_)
            | Object::DepthStencil(_)
            | Object::TextureSrv(_)
            | Object::TextureUav(_) => self.texture_call(host, object, slot, args),
            Object::Blend(_)
            | Object::DepthState(_)
            | Object::Rasterizer(_)
            | Object::Sampler(_) => self.output_state_call(host, object, slot, args),
            Object::BufferSrv(_) | Object::BufferUav(_) => {
                self.buffer_view_call(host, object, slot, args)
            }
            Object::DeviceContextState(state) if slot == 3 => {
                self.child_device(host, args, state.device())
            }
            Object::CommandList(list) if slot == 3 => self.child_device(host, args, list.device()),
            Object::CommandList(_) if slot == 7 => Ok(0),
            Object::Shader(shader) if slot == 3 => self.child_device(host, args, shader.device()),
            Object::ClassLinkage(linkage) => self.class_linkage_call(host, linkage, slot, args),
            Object::ClassInstance(instance) => self.class_instance_call(host, instance, slot, args),
            Object::InputLayout(layout) if slot == 3 => {
                self.child_device(host, args, layout.device())
            }
            Object::Query(query, context_type) => match slot {
                3 => self.child_device(host, args, query.device()),
                7 => {
                    args.count(0)?;
                    Ok(query.size().into())
                }
                8 => {
                    args.count(1)?;
                    memory::bytes(host, args[0], &query.desc())
                }
                9 => {
                    args.count(1)?;
                    let mut bytes = [0; 12];
                    bytes[..8].copy_from_slice(&query.desc());
                    bytes[8..].copy_from_slice(&context_type.to_le_bytes());
                    memory::bytes(host, args[0], &bytes)
                }
                _ => Err(NOT_IMPLEMENTED),
            },
            _ => Err(NOT_IMPLEMENTED),
        }
    }

    async fn swap_chain_mut(
        &mut self,
        host: &mut impl Host,
        renderer: &mut impl Renderer,
        reference: InterfaceRef,
        slot: u32,
        args: Arguments<'_>,
    ) -> Result<u64> {
        let bindings = if matches!(slot, 39 | 43) {
            self.resize_bindings(host, reference, slot, args)?
        } else {
            super::swap_chain::Bindings::default()
        };
        let Object::SwapChain(chain) = &mut self
            .entries
            .get_mut(&reference.id)
            .ok_or(super::POINTER)?
            .object
        else {
            return Err(super::NO_INTERFACE);
        };
        let chain = Rc::get_mut(chain).ok_or(Error::INVALID_CALL)?.get_mut();
        if slot == SwapChainMethod::ResizeTarget as u32 {
            args.count(1)?;
            chain.dxgi().device().check_renderer(renderer)?;
            return super::swap_chain::resize_target(host, args[0], chain.dxgi_mut());
        }
        super::dxgi_12_present::update_window_extent(host, chain.dxgi_mut())?;
        if slot == SwapChainMethod::Present as u32 {
            args.count(2)?;
            let status = chain
                .present(renderer, args.u32(0), args.u32(1), None)
                .await?;
            return Ok(super::dxgi_12_present::present_status(status));
        }
        if slot == SwapChainMethod::ResizeBuffers as u32 {
            args.count(5)?;
        }
        let flags = args.u32(4);
        if chain.dxgi().details().versioned {
            super::dxgi_12_present::validate_flags(host, flags)?;
        } else {
            creation::validate_swap_chain_flags(host, flags)?;
        }
        let format = if args.u32(3) == 0 {
            None
        } else {
            Some(creation::format(args.u32(3))?)
        };
        let request = dxgi::ResizeBuffers {
            buffer_count: args.u32(0),
            width: args.u32(1),
            height: args.u32(2),
            format,
        };
        let chain = chain.dxgi_mut();
        let masks = bindings.masks.as_deref();
        let queues = bindings.queues.as_deref();
        match slot {
            39 => {
                chain
                    .resize_buffers1_with_flags(renderer, request, flags, masks, queues)
                    .await?
            }
            43 => {
                chain
                    .resize_buffers2(renderer, request, flags, masks, queues, args.u32(7))
                    .await?
            }
            _ => {
                chain
                    .resize_buffers_with_flags(renderer, request, flags)
                    .await?
            }
        }
        Ok(0)
    }

    pub(super) fn child_device(
        &mut self,
        host: &mut impl Host,
        args: Arguments<'_>,
        device: Device,
    ) -> Result<u64> {
        args.count(1)?;
        self.output(host, args[0], Object::Device(device), Interface::Device)?;
        Ok(0)
    }

    pub(super) fn device_call(
        &mut self,
        host: &mut impl Host,
        device: Device,
        method: DeviceMethod,
        args: Arguments<'_>,
    ) -> Result<u64> {
        match method {
            DeviceMethod::GetFeatureLevel => {
                args.count(0)?;
                Ok(device.feature_level().map_or(0, |level| level as u64))
            }
            DeviceMethod::GetCreationFlags => {
                args.count(0)?;
                Ok(device.creation_flags().into())
            }
            DeviceMethod::SetExceptionMode => {
                args.count(1)?;
                device.set_exception_mode(args.u32(0))?;
                Ok(0)
            }
            DeviceMethod::GetExceptionMode => {
                args.count(0)?;
                Ok(device.exception_mode().into())
            }
            DeviceMethod::CreateClassLinkage => {
                args.count(1)?;
                memory::validate_output(host, args[0], memory::pointer_bytes(host))?;
                self.output(
                    host,
                    args[0],
                    Object::ClassLinkage(device.create_class_linkage()?),
                    Interface::ClassLinkage,
                )?;
                Ok(0)
            }
            DeviceMethod::GetDeviceRemovedReason => {
                args.count(0)?;
                Ok(device
                    .dxgi_device()
                    .removal_reason()
                    .err()
                    .map_or(0, |error| u64::from(error.0)))
            }
            DeviceMethod::GetImmediateContext => {
                args.count(1)?;
                self.output(
                    host,
                    args[0],
                    Object::Immediate(device.immediate_context()),
                    Interface::DeviceContext,
                )?;
                Ok(0)
            }
            DeviceMethod::CreateDeferredContext => {
                args.count(2)?;
                if args.u32(0) != 0 {
                    return Err(Error::INVALID_ARGUMENT);
                }
                let context = device.create_deferred_context()?;
                self.output(
                    host,
                    args[1],
                    Object::Deferred(Rc::new(RefCell::new(context))),
                    Interface::DeviceContext,
                )?;
                Ok(0)
            }
            DeviceMethod::CheckFormatSupport => {
                args.count(2)?;
                memory::bytes(
                    host,
                    args[1],
                    &device.check_format_support(args.u32(0))?.to_le_bytes(),
                )
            }
            DeviceMethod::CheckMultisampleQualityLevels => {
                args.count(3)?;
                memory::bytes(
                    host,
                    args[2],
                    &device
                        .check_multisample_quality_levels(args.u32(0), args.u32(1))?
                        .to_le_bytes(),
                )
            }
            DeviceMethod::CheckFeatureSupport => {
                args.count(3)?;
                let mut data = memory::read_vec(host, args[1], args.u32(2) as usize)?;
                device.check_feature_support(args.u32(0), &mut data)?;
                memory::bytes(host, args[1], &data)
            }
            DeviceMethod::CreateBlendState
            | DeviceMethod::CreateDepthStencilState
            | DeviceMethod::CreateRasterizerState
            | DeviceMethod::CreateSamplerState => self.create_state(host, &device, method, args),
            DeviceMethod::CreateBuffer => self.create_buffer(host, &device, args),
            DeviceMethod::CreateTexture1D
            | DeviceMethod::CreateTexture2D
            | DeviceMethod::CreateTexture3D => self.create_texture(host, &device, method, args),
            DeviceMethod::CreateShaderResourceView
            | DeviceMethod::CreateUnorderedAccessView
            | DeviceMethod::CreateRenderTargetView
            | DeviceMethod::CreateDepthStencilView => {
                self.create_texture_view(host, &device, method, args, true)
            }
            DeviceMethod::CreateVertexShader
            | DeviceMethod::CreatePixelShader
            | DeviceMethod::CreateGeometryShader
            | DeviceMethod::CreateHullShader
            | DeviceMethod::CreateDomainShader
            | DeviceMethod::CreateComputeShader => self.create_shader(host, &device, method, args),
            DeviceMethod::CreateInputLayout => self.create_input_layout(host, &device, args),
            DeviceMethod::CreateGeometryShaderWithStreamOutput => {
                self.create_geometry_with_output(host, &device, args)
            }
            DeviceMethod::CreateQuery | DeviceMethod::CreatePredicate => {
                self.create_query(host, &device, method, args)
            }
            DeviceMethod::OpenSharedResource => self.open_shared_resource(host, &device, args),
            DeviceMethod::CheckCounterInfo => {
                args.count(1)?;
                memory::bytes(host, args[0], &[0; 12])
            }
            DeviceMethod::CreateCounter | DeviceMethod::CheckCounter => {
                Err(Error::INVALID_ARGUMENT)
            }
            _ => Err(NOT_IMPLEMENTED),
        }
    }

    fn create_buffer(
        &mut self,
        host: &mut impl Host,
        device: &Device,
        args: Arguments<'_>,
    ) -> Result<u64> {
        args.count(3)?;
        let bytes = memory::read::<24>(host, args[0])?;
        let word = |index| memory::at_u32(&bytes, index);
        let misc = word(16);
        let pool = misc & super::revision2_tiles::TILE_POOL != 0;
        let tiled = misc & super::revision2_tiles::TILED != 0;
        if pool && misc != super::revision2_tiles::TILE_POOL || (pool || tiled) && args[1] != 0 {
            return Err(Error::INVALID_ARGUMENT);
        }
        let default_access = if word(4) == 0 && word(12) != 0 {
            if misc != 0 {
                return Err(Error::INVALID_ARGUMENT);
            }
            Some(decode_cpu_access(word(12))?)
        } else {
            None
        };
        let desc = BufferDesc {
            byte_width: word(0),
            usage: if default_access.is_some() {
                BufferUsage::Default
            } else {
                decode_usage(word(4), word(12))?
            },
            bind: BufferBind(word(8)),
        };
        let layout = match misc
            & !(0x10 | super::revision2_tiles::TILED | super::revision2_tiles::TILE_POOL)
        {
            0 => None,
            0x20 => Some(BufferLayout::Raw),
            0x40 => Some(BufferLayout::Structured { stride: word(20) }),
            _ => return Err(Error::INVALID_ARGUMENT),
        };
        let initial = if args[1] == 0 {
            None
        } else {
            let address = memory::pointer(host, args[1])?;
            Some(memory::read_vec(host, address, desc.byte_width as usize)?)
        };
        let initial = initial.as_deref();
        let indirect = misc & 0x10 != 0;
        let buffer = if pool {
            device.create_tile_pool(desc)?
        } else if tiled {
            device.create_tiled_buffer(desc, layout, indirect)?
        } else if let Some(access) = default_access {
            device.create_mappable_default_buffer(desc, access, initial)?
        } else if indirect {
            device.create_indirect_buffer(desc, layout, initial)?
        } else if let Some(layout) = layout {
            device.create_storage_buffer(desc, layout, initial)?
        } else {
            device.create_buffer(desc, initial)?
        };
        if args[2] == 0 {
            return Ok(1);
        }
        self.output(host, args[2], Object::Buffer(buffer), Interface::Buffer)?;
        Ok(0)
    }

    pub(super) fn context_call(
        &mut self,
        host: &mut impl Host,
        renderer: &mut impl Renderer,
        context: Object,
        method: ContextMethod,
        args: Arguments<'_>,
    ) -> Result<u64> {
        macro_rules! call {
            ($method:ident($($arg:expr),*)) => {
                match &context {
                    Object::Immediate(ctx) => ctx.$method($($arg),*),
                    Object::Deferred(ctx) => ctx.borrow_mut().$method($($arg),*),
                    _ => unreachable!(),
                }
            };
            (submit $method:ident($($arg:expr),*)) => {
                match &context {
                    Object::Immediate(ctx) => ctx.$method(renderer $(, $arg)*),
                    Object::Deferred(ctx) => ctx.borrow_mut().$method($($arg),*),
                    _ => unreachable!(),
                }
            };
        }
        match method {
            ContextMethod::VSSetShader
            | ContextMethod::PSSetShader
            | ContextMethod::GSSetShader
            | ContextMethod::HSSetShader
            | ContextMethod::DSSetShader
            | ContextMethod::CSSetShader => {
                return self.bind_shader(host, &context, method, args);
            }
            ContextMethod::VSGetShader
            | ContextMethod::PSGetShader
            | ContextMethod::GSGetShader
            | ContextMethod::HSGetShader
            | ContextMethod::DSGetShader
            | ContextMethod::CSGetShader => {
                return self.get_shader(host, &context, method, args);
            }
            ContextMethod::IASetInputLayout => {
                args.count(1)?;
                let layout = self.input_layout(host, args[0])?;
                call!(set_input_layout(layout.as_ref()))?;
            }
            ContextMethod::SetResourceMinLOD | ContextMethod::GetResourceMinLOD => {
                use crate::direct3d11::TextureResource;
                let set = method == ContextMethod::SetResourceMinLOD;
                args.count(if set { 2 } else { 1 })?;
                let texture = match self.get(host, args[0], Interface::Resource)? {
                    Object::Texture2D(texture) if texture.is_one_dimensional() => {
                        TextureResource::Texture1D(texture)
                    }
                    Object::Texture2D(texture) => TextureResource::Texture2D(texture),
                    Object::Texture3D(texture) => TextureResource::Texture3D(texture),
                    _ => return Err(Error::INVALID_ARGUMENT),
                };
                if set {
                    if !texture.allows_guest_min_lod() {
                        return Err(Error::INVALID_ARGUMENT);
                    }
                    call!(set_resource_min_lod(&texture, f32::from_bits(args.u32(1))))?;
                } else {
                    return Ok(call!(resource_min_lod(&texture))?.to_bits().into());
                }
            }
            ContextMethod::IAGetInputLayout => {
                args.count(1)?;
                let layout = match &context {
                    Object::Immediate(ctx) => ctx.input_layout(),
                    Object::Deferred(ctx) => ctx.borrow().state_context().input_layout(),
                    _ => unreachable!(),
                };
                return self.output_optional(
                    host,
                    args[0],
                    layout.map(Object::InputLayout),
                    Interface::InputLayout,
                );
            }
            ContextMethod::VSSetConstantBuffers
            | ContextMethod::PSSetConstantBuffers
            | ContextMethod::GSSetConstantBuffers
            | ContextMethod::HSSetConstantBuffers
            | ContextMethod::DSSetConstantBuffers
            | ContextMethod::CSSetConstantBuffers
            | ContextMethod::VSGetConstantBuffers
            | ContextMethod::PSGetConstantBuffers
            | ContextMethod::GSGetConstantBuffers
            | ContextMethod::HSGetConstantBuffers
            | ContextMethod::DSGetConstantBuffers
            | ContextMethod::CSGetConstantBuffers => {
                return self.constant_buffers(host, &context, method, args);
            }
            ContextMethod::CSSetShaderResources
            | ContextMethod::CSGetShaderResources
            | ContextMethod::CSSetUnorderedAccessViews
            | ContextMethod::CSGetUnorderedAccessViews => {
                return self.compute_views(host, &context, method, args);
            }
            ContextMethod::ClearUnorderedAccessViewUint
            | ContextMethod::ClearUnorderedAccessViewFloat => {
                return self.clear_guest_uav(host, renderer, &context, method, args);
            }
            ContextMethod::CopyStructureCount => {
                return self.copy_guest_structure_count(host, renderer, &context, args);
            }
            ContextMethod::IAGetIndexBuffer => {
                return self.ia_get_index_buffer(host, &context, args);
            }
            ContextMethod::IAGetVertexBuffers => {
                return self.ia_get_vertex_buffers(host, &context, args);
            }
            ContextMethod::RSSetViewports
            | ContextMethod::RSGetViewports
            | ContextMethod::RSSetScissorRects
            | ContextMethod::RSGetScissorRects => {
                return self.viewport_state(host, &context, method, args);
            }
            ContextMethod::SOSetTargets => return self.set_stream_output(host, &context, args),
            ContextMethod::SOGetTargets => return self.get_stream_output(host, &context, args),
            ContextMethod::VSSetShaderResources
            | ContextMethod::PSSetShaderResources
            | ContextMethod::VSGetShaderResources
            | ContextMethod::PSGetShaderResources
            | ContextMethod::VSSetSamplers
            | ContextMethod::PSSetSamplers
            | ContextMethod::VSGetSamplers
            | ContextMethod::PSGetSamplers
            | ContextMethod::CSSetSamplers
            | ContextMethod::CSGetSamplers
            | ContextMethod::GSSetShaderResources
            | ContextMethod::GSGetShaderResources
            | ContextMethod::GSSetSamplers
            | ContextMethod::GSGetSamplers
            | ContextMethod::HSSetShaderResources
            | ContextMethod::HSGetShaderResources
            | ContextMethod::HSSetSamplers
            | ContextMethod::HSGetSamplers
            | ContextMethod::DSSetShaderResources
            | ContextMethod::DSGetShaderResources
            | ContextMethod::DSSetSamplers
            | ContextMethod::DSGetSamplers => {
                return self.bind_sample_states(host, &context, method, args);
            }
            ContextMethod::OMSetBlendState
            | ContextMethod::OMGetBlendState
            | ContextMethod::OMSetDepthStencilState
            | ContextMethod::OMGetDepthStencilState
            | ContextMethod::RSSetState
            | ContextMethod::RSGetState => {
                return self.bind_output_state(host, &context, method, args);
            }
            ContextMethod::OMSetRenderTargets
            | ContextMethod::OMSetRenderTargetsAndUnorderedAccessViews => {
                return self.set_output_resources(host, &context, method, args);
            }
            ContextMethod::OMGetRenderTargets
            | ContextMethod::OMGetRenderTargetsAndUnorderedAccessViews => {
                return self.get_output_resources(host, &context, method, args);
            }
            ContextMethod::ClearRenderTargetView => {
                args.count(2)?;
                let Object::RenderTarget(view) =
                    self.get(host, args[0], Interface::RenderTargetView)?
                else {
                    return Err(Error::INVALID_ARGUMENT);
                };
                let bytes = memory::read::<16>(host, args[1])?;
                let color =
                    std::array::from_fn(|index| f32::from_bits(memory::at_u32(&bytes, index * 4)));
                call!(submit clear_render_target_view(&view, color))?;
            }
            ContextMethod::ClearDepthStencilView
            | ContextMethod::CopyResource
            | ContextMethod::CopySubresourceRegion
            | ContextMethod::UpdateSubresource
            | ContextMethod::GenerateMips
            | ContextMethod::ResolveSubresource => {
                return self.transfer(host, renderer, &context, method, args);
            }
            ContextMethod::GetDevice => {
                let device = match &context {
                    Object::Immediate(ctx) => ctx.device(),
                    Object::Deferred(ctx) => ctx.borrow().device(),
                    _ => unreachable!(),
                };
                return self.child_device(host, args, device);
            }
            ContextMethod::GetType => {
                args.count(0)?;
                return Ok(u64::from(matches!(context, Object::Deferred(_))));
            }
            ContextMethod::GetContextFlags => {
                args.count(0)?;
            }
            ContextMethod::ClearState => {
                args.count(0)?;
                call!(clear_state())?;
            }
            ContextMethod::Flush => {
                args.count(0)?;
                if let Object::Immediate(ctx) = &context {
                    ctx.flush(renderer)?;
                }
            }
            ContextMethod::IASetPrimitiveTopology => {
                args.count(1)?;
                let topology = args.u32(0);
                if (33..=64).contains(&topology) {
                    call!(set_patch_topology(Some((topology - 32) as u8)))?;
                } else if let Some(adjacency) = decode_adjacency(topology) {
                    call!(set_adjacency_topology(Some(adjacency)))?;
                } else {
                    call!(set_topology(decode_topology(topology)?))?;
                }
            }
            ContextMethod::IAGetPrimitiveTopology => {
                args.count(1)?;
                let topology = match &context {
                    Object::Immediate(ctx) => ctx.input_topology(),
                    Object::Deferred(ctx) => ctx.borrow().input_topology(),
                    _ => unreachable!(),
                };
                let value = encode_topology(topology);
                return memory::bytes(host, args[0], &value.to_le_bytes());
            }
            ContextMethod::IASetIndexBuffer => {
                args.count(3)?;
                let buffer = self.buffer(host, args[0])?;
                let format = match (args.u32(1), buffer.is_none()) {
                    (57, _) | (0, true) => IndexWidth::U16,
                    (42, _) => IndexWidth::U32,
                    _ => return Err(Error::INVALID_ARGUMENT),
                };
                call!(set_index_buffer(buffer.as_ref(), format, args.u32(2)))?;
            }
            ContextMethod::IASetVertexBuffers => {
                args.count(5)?;
                let start = args.u32(0);
                let count = args.u32(1);
                if start.checked_add(count).is_none_or(|end| end > 32) {
                    return Err(Error::INVALID_ARGUMENT);
                }
                let mut buffers = Vec::with_capacity(count as usize);
                for index in 0..u64::from(count) {
                    let offset = index * memory::pointer_bytes(host) as u64;
                    let buffer = self.buffer(
                        host,
                        memory::pointer(host, args[2].checked_add(offset).ok_or(super::POINTER)?)?,
                    )?;
                    let word = |base: u64| -> Result<u32> {
                        Ok(u32::from_le_bytes(memory::read(
                            host,
                            base.checked_add(index * 4).ok_or(super::POINTER)?,
                        )?))
                    };
                    buffers.push((buffer, word(args[3])?, word(args[4])?));
                }
                for (slot, (buffer, stride, offset)) in (start..).zip(&buffers) {
                    call!(set_vertex_buffer(slot, buffer.as_ref(), *stride, *offset))?;
                }
            }
            ContextMethod::Draw => {
                args.count(2)?;
                call!(submit draw(args.u32(0), args.u32(1)))?;
            }
            ContextMethod::DrawIndexed => {
                args.count(3)?;
                call!(submit draw_indexed(args.u32(0), args.u32(1), args.u32(2) as i32))?;
            }
            ContextMethod::DrawInstanced => {
                args.count(4)?;
                call!(submit draw_instanced(args.u32(0), args.u32(1), args.u32(2), args.u32(3)))?;
            }
            ContextMethod::DrawIndexedInstanced => {
                args.count(5)?;
                call!(submit draw_indexed_instanced(args.u32(0), args.u32(1), args.u32(2), args.u32(3) as i32, args.u32(4)))?;
            }
            ContextMethod::DrawAuto => {
                args.count(0)?;
                call!(submit draw_auto())?;
            }
            ContextMethod::DrawInstancedIndirect
            | ContextMethod::DrawIndexedInstancedIndirect
            | ContextMethod::DispatchIndirect => {
                args.count(2)?;
                let buffer = self.buffer(host, args[0])?.ok_or(Error::INVALID_ARGUMENT)?;
                let offset = args.u32(1);
                if method == ContextMethod::DispatchIndirect {
                    call!(submit dispatch_indirect(&buffer, offset))?;
                } else if method == ContextMethod::DrawIndexedInstancedIndirect {
                    call!(submit draw_indexed_instanced_indirect(&buffer, offset))?;
                } else {
                    call!(submit draw_instanced_indirect(&buffer, offset))?;
                }
            }
            ContextMethod::Dispatch => {
                args.count(3)?;
                call!(submit dispatch([args.u32(0), args.u32(1), args.u32(2)]))?;
            }
            ContextMethod::Begin
            | ContextMethod::End
            | ContextMethod::GetData
            | ContextMethod::GetPredication
            | ContextMethod::SetPredication => {
                return self.query_call(host, renderer, &context, method, args);
            }
            ContextMethod::FinishCommandList => {
                args.count(2)?;
                memory::validate_output(host, args[1], memory::pointer_bytes(host))?;
                let Object::Deferred(ctx) = &context else {
                    return Err(Error::INVALID_CALL);
                };
                let list = ctx
                    .borrow_mut()
                    .finish_command_list_with_state(args.u32(0) != 0)?;
                self.output(
                    host,
                    args[1],
                    Object::CommandList(list),
                    Interface::CommandList,
                )?;
            }
            ContextMethod::ExecuteCommandList => {
                args.count(2)?;
                let (Object::Immediate(ctx), Object::CommandList(list)) =
                    (&context, self.get(host, args[0], Interface::CommandList)?)
                else {
                    return Err(Error::INVALID_CALL);
                };
                ctx.execute_command_list_with_state(renderer, &list, args.u32(1) != 0)?;
            }
            _ => return Err(NOT_IMPLEMENTED),
        }
        Ok(0)
    }

    pub(super) fn buffer(
        &self,
        host: &impl Host,
        address: u64,
    ) -> Result<Option<crate::direct3d11::Buffer>> {
        if address == 0 {
            return Ok(None);
        }
        match self.get(host, address, Interface::Buffer)? {
            Object::Buffer(buffer) => Ok(Some(buffer)),
            _ => Err(Error::INVALID_ARGUMENT),
        }
    }
}

fn decode_adjacency(value: u32) -> Option<Adjacency> {
    match value {
        10 => Some(Adjacency::LineList),
        11 => Some(Adjacency::LineStrip),
        12 => Some(Adjacency::TriangleList),
        13 => Some(Adjacency::TriangleStrip),
        _ => None,
    }
}

fn decode_topology(value: u32) -> Result<Option<Assembly>> {
    Ok(Some(match value {
        0 => return Ok(None),
        1 => Assembly::Points,
        2 => Assembly::Lines,
        3 => Assembly::LineStrip,
        4 => Assembly::Triangles,
        5 => Assembly::TriangleStrip,
        _ => return Err(Error::INVALID_ARGUMENT),
    }))
}

fn encode_topology(topology: Option<InputTopology>) -> u32 {
    match topology {
        None => 0,
        Some(InputTopology::Regular(assembly)) => match assembly {
            Assembly::Points => 1,
            Assembly::Lines => 2,
            Assembly::LineStrip => 3,
            Assembly::Triangles => 4,
            Assembly::TriangleStrip => 5,
        },
        Some(InputTopology::Adjacency(adjacency)) => match adjacency {
            Adjacency::LineList => 10,
            Adjacency::LineStrip => 11,
            Adjacency::TriangleList => 12,
            Adjacency::TriangleStrip => 13,
        },
        Some(InputTopology::Patch(points)) => u32::from(points) + 32,
    }
}

pub(super) fn decode_usage(usage: u32, access: u32) -> Result<BufferUsage> {
    Ok(match (usage, access) {
        (0, 0) => BufferUsage::Default,
        (1, 0) => BufferUsage::Immutable,
        (2, 0x10000) => BufferUsage::Dynamic,
        (3, access) => BufferUsage::Staging(decode_cpu_access(access)?),
        _ => return Err(Error::INVALID_ARGUMENT),
    })
}

pub(super) fn decode_cpu_access(access: u32) -> Result<CpuAccess> {
    match access {
        0x10000 => Ok(CpuAccess::Write),
        0x20000 => Ok(CpuAccess::Read),
        0x30000 => Ok(CpuAccess::ReadWrite),
        _ => Err(Error::INVALID_ARGUMENT),
    }
}

pub(super) fn encode_cpu_access(access: CpuAccess) -> u32 {
    match access {
        CpuAccess::Write => 0x10000,
        CpuAccess::Read => 0x20000,
        CpuAccess::ReadWrite => 0x30000,
    }
}

pub(super) fn encode_usage(usage: BufferUsage) -> (u32, u32) {
    match usage {
        BufferUsage::Default => (0, 0),
        BufferUsage::Immutable => (1, 0),
        BufferUsage::Dynamic => (2, 0x10000),
        BufferUsage::Staging(access) => (3, encode_cpu_access(access)),
    }
}
