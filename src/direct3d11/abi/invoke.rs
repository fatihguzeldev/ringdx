use super::{
    ContextMethod, DeviceMethod, Error, Host, Interface, InterfaceRef, NOT_IMPLEMENTED, Object,
    Process, Result, SwapChainMethod, Value, Write, creation,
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
        match object {
            _ if reference.interface == Interface::DxgiResource => {
                self.dxgi_resource_call(host, reference, object, slot, args)
            }
            _ if reference.interface.derives(Interface::Resource) && matches!(slot, 8 | 9) => {
                self.resource_priority(reference, slot, args)
            }
            Object::Device(device) if reference.interface == Interface::Device => {
                self.device_call(host, device, DeviceMethod::from_slot(slot).unwrap(), args)
            }
            Object::Device(device) if slot == 7 => {
                args.count(1)?;
                self.output(
                    host,
                    args[0],
                    Object::Adapter(device.dxgi_device().adapter().clone()),
                    Interface::DxgiAdapter,
                )?;
                Ok(0)
            }
            Object::Factory(factory) if slot == 8 => {
                args.count(2)?;
                super::swap_chain::set_window_association(host, &factory, args[0], args.u32(1))
            }
            Object::Factory(factory) if slot == 9 => {
                args.count(1)?;
                super::swap_chain::get_window_association(host, &factory, args[0])
            }
            Object::Factory(factory) if slot == 10 => {
                self.factory_create_swap_chain(host, renderer, &factory, args)
                    .await
            }
            Object::Factory(factory) if matches!(slot, 7 | 12) => {
                args.count(2)?;
                self.output(
                    host,
                    args[1],
                    Object::Adapter(factory.enum_adapter(args.u32(0))?),
                    Interface::DxgiAdapter,
                )?;
                Ok(0)
            }
            Object::Adapter(adapter) if slot == 6 => {
                args.count(2)?;
                let iid = memory::iid(host, args[0])?;
                self.output(
                    host,
                    args[1],
                    Object::Factory(adapter.parent().clone()),
                    iid,
                )?;
                Ok(0)
            }
            Object::Adapter(adapter) if slot == 7 => {
                args.count(2)?;
                self.monitor_output(
                    host,
                    adapter.parent(),
                    dxgi::MonitorTarget::AdapterIndex {
                        adapter_luid: adapter.desc().luid,
                        index: args.u32(0),
                    },
                    args[1],
                )
            }
            Object::Monitor(monitor) => match slot {
                6 => {
                    args.count(2)?;
                    let iid = memory::iid(host, args[0])?;
                    self.output(host, args[1], Object::Adapter(monitor.adapter.clone()), iid)?;
                    Ok(0)
                }
                7 => {
                    args.count(1)?;
                    super::monitor::description(host, &monitor, args[0])
                }
                _ => Err(NOT_IMPLEMENTED),
            },
            Object::Immediate(_) | Object::Deferred(_) => {
                let method = ContextMethod::from_slot(slot).unwrap();
                match method {
                    ContextMethod::Map => {
                        self.map(host, renderer, object, reference.id, args).await
                    }
                    ContextMethod::Unmap => self.unmap(host, reference.id, args),
                    _ => {
                        self.context_call(host, renderer, object, method, args)
                            .await
                    }
                }
            }
            Object::SwapChain(chain) => match SwapChainMethod::from_slot(slot).unwrap() {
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
                    self.output(
                        host,
                        args[1],
                        Object::Device(chain.borrow().device().clone()),
                        iid,
                    )?;
                    Ok(0)
                }
                SwapChainMethod::GetParent => {
                    args.count(2)?;
                    let iid = memory::iid(host, args[0])?;
                    let factory = chain
                        .borrow()
                        .device()
                        .dxgi_device()
                        .adapter()
                        .parent()
                        .clone();
                    self.output(host, args[1], Object::Factory(factory), iid)?;
                    Ok(0)
                }
                SwapChainMethod::GetBuffer => {
                    args.count(3)?;
                    let iid = memory::iid(host, args[1])?;
                    let chain = chain.borrow();
                    let buffer = chain
                        .device()
                        .texture_from_back_buffer(chain.dxgi().get_buffer(args.u32(0))?)?;
                    self.output(host, args[2], Object::Texture2D(buffer), iid)?;
                    Ok(0)
                }
                SwapChainMethod::GetDesc => {
                    args.count(1)?;
                    super::swap_chain::get_desc(host, args[0], chain.borrow().dxgi())
                }
                SwapChainMethod::GetContainingOutput => {
                    args.count(1)?;
                    let chain = chain.borrow();
                    let dxgi::Output::Window { handle, .. } = chain.dxgi().desc().output else {
                        return Err(Error::UNSUPPORTED);
                    };
                    self.monitor_output(
                        host,
                        chain.device().dxgi_device().adapter().parent(),
                        dxgi::MonitorTarget::Window(handle),
                        args[0],
                    )
                }
                SwapChainMethod::GetFrameStatistics => {
                    args.count(1)?;
                    if args[0] == 0 {
                        return Err(Error::INVALID_CALL);
                    }
                    // Windowed bitblt chains report zero in every statistics field.
                    memory::bytes(host, args[0], &[0; 32])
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
                    if args.u32(0) == 0 {
                        if args[1] != 0 {
                            return Err(Error::INVALID_CALL);
                        }
                        return Ok(0);
                    }
                    Err(dxgi::Error::NOT_CURRENTLY_AVAILABLE.into())
                }
                SwapChainMethod::GetFullscreenState => {
                    args.count(2)?;
                    let mut writes = Vec::with_capacity(2);
                    if args[0] != 0 {
                        memory::span(host, args[0], 4)?;
                        writes.push(Write {
                            address: args[0],
                            value: Value::Bytes(&[0; 4]),
                        });
                    }
                    if args[1] != 0 {
                        memory::span(host, args[1], memory::pointer_bytes(host))?;
                        writes.push(Write {
                            address: args[1],
                            value: Value::Interface(None),
                        });
                    }
                    host.publish(&writes)?;
                    Ok(0)
                }
                _ => Err(NOT_IMPLEMENTED),
            },
            Object::Buffer(buffer) => match slot {
                3 => self.child_device(host, args, buffer.device()),
                7 => {
                    args.count(1)?;
                    memory::bytes(host, args[0], &1u32.to_le_bytes())
                }
                10 => {
                    args.count(1)?;
                    let desc = buffer.desc();
                    let (usage, access) = encode_usage(desc.usage);
                    let (misc, structure) = match buffer.layout() {
                        Some(BufferLayout::Raw) => (0x20, 0),
                        Some(BufferLayout::Structured { stride }) => (0x40, stride),
                        None => (0, 0),
                    };
                    let misc = misc | (u32::from(buffer.1.indirect) * 0x10);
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
            Object::CommandList(list) if slot == 3 => self.child_device(host, args, list.device()),
            Object::CommandList(_) if slot == 7 => Ok(0),
            Object::Shader(shader) if slot == 3 => self.child_device(host, args, shader.device()),
            Object::ClassLinkage(linkage) => self.class_linkage_call(host, linkage, slot, args),
            Object::ClassInstance(instance) => self.class_instance_call(host, instance, slot, args),
            Object::InputLayout(layout) if slot == 3 => {
                self.child_device(host, args, layout.device())
            }
            Object::Query(query) => match slot {
                3 => self.child_device(host, args, query.device()),
                7 => {
                    args.count(0)?;
                    Ok(query.size().into())
                }
                8 => {
                    args.count(1)?;
                    memory::bytes(host, args[0], &query.desc())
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
        let Object::SwapChain(chain) = &mut self
            .entries
            .get_mut(&reference.id)
            .ok_or(super::POINTER)?
            .object
        else {
            return Err(super::NO_INTERFACE);
        };
        let chain = Rc::get_mut(chain)
            .ok_or(Error::INVALID_CALL)?
            .get_mut()
            .dxgi_mut();
        if slot == SwapChainMethod::ResizeTarget as u32 {
            args.count(1)?;
            chain.device().check_renderer(renderer)?;
            return super::swap_chain::resize_target(host, args[0], chain);
        }
        if let dxgi::Output::Window { handle, .. } = chain.desc().output {
            chain.set_window_extent(host.window_extent(handle)?)?;
        }
        if slot == SwapChainMethod::Present as u32 {
            args.count(2)?;
            return Ok(
                match chain.present(renderer, args.u32(0), args.u32(1)).await? {
                    dxgi::PresentStatus::Occluded => 0x087a0001,
                    _ => 0,
                },
            );
        }
        args.count(5)?;
        if args.u32(4) != 0 {
            return Err(Error::UNSUPPORTED);
        }
        let format = if args.u32(3) == 0 {
            None
        } else {
            Some(creation::format(args.u32(3))?)
        };
        chain
            .resize_buffers(
                renderer,
                dxgi::ResizeBuffers {
                    buffer_count: args.u32(0),
                    width: args.u32(1),
                    height: args.u32(2),
                    format,
                },
            )
            .await?;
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

    fn device_call(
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
                self.create_texture_view(host, &device, method, args)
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
        let desc = BufferDesc {
            byte_width: word(0),
            usage: decode_usage(word(4), word(12))?,
            bind: BufferBind(word(8)),
        };
        let misc = word(16);
        let layout = match misc & !0x10 {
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
        let buffer = match (misc & 0x10 != 0, layout) {
            (true, layout) => device.create_indirect_buffer(desc, layout, initial)?,
            (false, Some(layout)) => device.create_storage_buffer(desc, layout, initial)?,
            (false, None) => device.create_buffer(desc, initial)?,
        };
        if args[2] == 0 {
            return Ok(1);
        }
        self.output(host, args[2], Object::Buffer(buffer), Interface::Buffer)?;
        Ok(0)
    }

    async fn context_call(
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
                } else {
                    let indexed = method == ContextMethod::DrawIndexedInstancedIndirect;
                    match &context {
                        Object::Immediate(ctx) => {
                            ctx.submit_indirect_draw_with_readback(
                                renderer, &buffer, offset, indexed,
                            )
                            .await?
                        }
                        Object::Deferred(ctx) if indexed => {
                            ctx.borrow_mut()
                                .draw_indexed_instanced_indirect(&buffer, offset)?;
                        }
                        Object::Deferred(ctx) => {
                            ctx.borrow_mut().draw_instanced_indirect(&buffer, offset)?
                        }
                        _ => unreachable!(),
                    }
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
                ctx.execute_command_list_with_readback(renderer, &list, args.u32(1) != 0)
                    .await?;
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
        (3, 0x10000) => BufferUsage::Staging(CpuAccess::Write),
        (3, 0x20000) => BufferUsage::Staging(CpuAccess::Read),
        (3, 0x30000) => BufferUsage::Staging(CpuAccess::ReadWrite),
        _ => return Err(Error::INVALID_ARGUMENT),
    })
}

pub(super) fn encode_usage(usage: BufferUsage) -> (u32, u32) {
    match usage {
        BufferUsage::Default => (0, 0),
        BufferUsage::Immutable => (1, 0),
        BufferUsage::Dynamic => (2, 0x10000),
        BufferUsage::Staging(CpuAccess::Write) => (3, 0x10000),
        BufferUsage::Staging(CpuAccess::Read) => (3, 0x20000),
        BufferUsage::Staging(CpuAccess::ReadWrite) => (3, 0x30000),
    }
}
