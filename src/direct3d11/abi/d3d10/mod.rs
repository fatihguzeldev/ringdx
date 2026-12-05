use super::{
    ContextMethod, DeviceMethod, Error, Host, Interface, InterfaceRef, Object, Process, Result,
    Value, Write,
    frame::Signature,
    memory::{self, Arguments},
    private_data::Operation,
};
use crate::{
    direct3d11::{Device, ImmediateContext, threading::D3d10ThreadState},
    graphics::{Renderer, modern::Viewport},
};
use slots::{Call, Special};
use std::rc::Rc;

mod resources;
mod slots;
mod states;

pub(super) fn device_signature(slot: u32) -> Option<Signature> {
    slots::device_call(slot)?.signature()
}

pub(super) fn project(interface: Interface, revision1: bool) -> Interface {
    use Interface::*;
    match interface {
        Device | Device1 if revision1 => D3d10Device1,
        Device | Device1 => D3d10Device,
        DeviceChild => D3d10DeviceChild,
        Resource => D3d10Resource,
        Buffer => D3d10Buffer,
        Texture1D => D3d10Texture1D,
        Texture2D => D3d10Texture2D,
        Texture3D => D3d10Texture3D,
        View => D3d10View,
        ShaderResourceView if revision1 => D3d10ShaderResourceView1,
        ShaderResourceView => D3d10ShaderResourceView,
        RenderTargetView => D3d10RenderTargetView,
        DepthStencilView => D3d10DepthStencilView,
        VertexShader => D3d10VertexShader,
        GeometryShader => D3d10GeometryShader,
        PixelShader => D3d10PixelShader,
        InputLayout => D3d10InputLayout,
        BlendState | BlendState1 if revision1 => D3d10BlendState1,
        BlendState | BlendState1 => D3d10BlendState,
        DepthStencilState => D3d10DepthStencilState,
        RasterizerState => D3d10RasterizerState,
        SamplerState => D3d10SamplerState,
        Asynchronous => D3d10Asynchronous,
        Query => D3d10Query,
        Predicate => D3d10Predicate,
        Counter => D3d10Counter,
        _ => interface,
    }
}

impl Object {
    pub(super) fn d3d10_device(&self) -> Option<Device> {
        Some(match self {
            Self::Device(device) => device.clone(),
            Self::SwapChain(chain) => chain.borrow().device().clone(),
            Self::Buffer(value) => value.device(),
            Self::Texture2D(value) => value.device(),
            Self::Texture3D(value) => value.device(),
            Self::RenderTarget(value) => value.device(),
            Self::DepthStencil(value) => value.device(),
            Self::TextureSrv(value) => value.device(),
            Self::BufferSrv(value) => value.0.clone(),
            Self::Query(value, _) => value.device(),
            Self::Shader(value) => value.device(),
            Self::InputLayout(value) => value.device(),
            Self::Blend(value) => value.device(),
            Self::DepthState(value) => value.device(),
            Self::Rasterizer(value) => value.device(),
            Self::Sampler(value) => value.device(),
            _ => return None,
        })
    }

    pub(super) fn d3d10_profile(&self) -> Option<(bool, Rc<D3d10ThreadState>)> {
        let device = self.d3d10_device()?;
        let profile = device.2.d3d10.as_ref()?;
        Some((profile.revision1, profile.thread_state.clone()))
    }
}

pub(super) fn explicit_lock(interface: Interface, slot: u32) -> Option<bool> {
    if interface == Interface::D3d10Multithread {
        // Leave must run on the lock owner. A foreign Leave is an error rather than a wait.
        matches!(slot, 3 | 5).then_some(true)
    } else {
        Some(!interface.derives(Interface::D3d10Device))
    }
}

pub(super) fn handles(interface: Interface) -> bool {
    interface.derives(Interface::D3d10Device)
        || interface.derives(Interface::D3d10DeviceChild)
        || interface == Interface::D3d10Multithread
}

impl Process {
    pub(super) async fn d3d10_method(
        &mut self,
        host: &mut impl Host,
        renderer: &mut impl Renderer,
        reference: InterfaceRef,
        object: Object,
        slot: u32,
        args: Arguments<'_>,
    ) -> Result<u64> {
        if reference.interface.derives(Interface::D3d10Resource) && slot == 10 {
            return self
                .d3d10_map(host, renderer, reference, object, args)
                .await;
        }
        // Projection is limited to synchronous calls and never changes guest QueryInterface.
        let previous = std::mem::replace(&mut self.d3d10_projection, true);
        let result = self.d3d10_call(host, renderer, reference, object, slot, args);
        self.d3d10_projection = previous;
        result
    }

    fn d3d10_call(
        &mut self,
        host: &mut impl Host,
        renderer: &mut impl Renderer,
        reference: InterfaceRef,
        object: Object,
        slot: u32,
        args: Arguments<'_>,
    ) -> Result<u64> {
        if !reference.interface.derives(Interface::D3d10Device) {
            return self.d3d10_child_call(host, renderer, reference, object, slot, args);
        }
        let Object::Device(device) = object else {
            return Err(super::NO_INTERFACE);
        };
        let call = slots::device_call(slot).ok_or(super::NO_INTERFACE)?;
        match call {
            Call::Context(method) => self.context_call(
                host,
                renderer,
                Object::Immediate(device.immediate_context()),
                method,
                args,
            ),
            Call::Device(method) => self.d3d10_device_call(host, device, method, args),
            Call::Special(special, _) => match special {
                Special::GetPrivateData => self.private_data(host, reference, Operation::Get, args),
                Special::SetPrivateData => self.private_data(host, reference, Operation::Set, args),
                Special::SetPrivateDataInterface => {
                    self.private_data(host, reference, Operation::SetInterface, args)
                }
                Special::ShaderSet | Special::ShaderGet => {
                    args.count(1)?;
                    let method = match slot {
                        5 => ContextMethod::PSSetShader,
                        7 => ContextMethod::VSSetShader,
                        17 => ContextMethod::GSSetShader,
                        41 => ContextMethod::PSGetShader,
                        43 => ContextMethod::VSGetShader,
                        49 => ContextMethod::GSGetShader,
                        _ => unreachable!(),
                    };
                    self.context_call(
                        host,
                        renderer,
                        Object::Immediate(device.immediate_context()),
                        method,
                        Arguments::new(&[args[0], 0, 0]),
                    )
                }
                Special::SetViewports => set_viewports(host, &device.immediate_context(), args),
                Special::GetViewports => get_viewports(host, &device.immediate_context(), args),
                Special::GetStreamOutput => {
                    self.d3d10_stream_output(host, &device.immediate_context(), args)
                }
                Special::CreateBuffer => self.d3d10_create_buffer(host, &device, args),
                Special::CreateShader => {
                    args.count(3)?;
                    let method = match slot {
                        79 => DeviceMethod::CreateVertexShader,
                        80 => DeviceMethod::CreateGeometryShader,
                        82 => DeviceMethod::CreatePixelShader,
                        _ => unreachable!(),
                    };
                    self.create_shader(
                        host,
                        &device,
                        method,
                        Arguments::new(&[args[0], args[1], 0, args[2]]),
                    )
                }
                Special::CreateGeometryWithOutput => {
                    self.d3d10_geometry_with_output(host, &device, args)
                }
                Special::CreateBlend | Special::CreateBlend1 => self.d3d10_create_blend(
                    host,
                    &device,
                    args,
                    matches!(special, Special::CreateBlend1),
                ),
                Special::CreateQuery => self.create_query(
                    host,
                    &device,
                    if slot == 87 {
                        DeviceMethod::CreateQuery
                    } else {
                        DeviceMethod::CreatePredicate
                    },
                    args,
                ),
                Special::OpenSharedResource => self.open_shared_resource(host, &device, args),
                Special::SetTextFilterSize => {
                    args.count(2)?;
                    let dimensions = [args.u32(0), args.u32(1)];
                    if dimensions.iter().any(|&v| v > 8) {
                        return Err(Error::INVALID_ARGUMENT);
                    }
                    device.2.d3d10.as_ref().unwrap().text_filter.set(dimensions);
                    Ok(0)
                }
                Special::GetTextFilterSize => {
                    args.count(2)?;
                    let sizes = device
                        .2
                        .d3d10
                        .as_ref()
                        .unwrap()
                        .text_filter
                        .get()
                        .map(u32::to_le_bytes);
                    let [width, height] = sizes;
                    host.publish(&[
                        Write {
                            address: args[0],
                            value: Value::Bytes(&width),
                        },
                        Write {
                            address: args[1],
                            value: Value::Bytes(&height),
                        },
                    ])?;
                    Ok(0)
                }
                Special::CreateShaderResourceView1 => self.create_texture_view(
                    host,
                    &device,
                    DeviceMethod::CreateShaderResourceView,
                    args,
                    true,
                ),
            },
        }
    }
}

fn set_viewports(host: &impl Host, context: &ImmediateContext, args: Arguments<'_>) -> Result<u64> {
    args.count(2)?;
    let count = args.u32(0) as usize;
    if count > crate::graphics::modern::RASTER_REGION_SLOTS {
        return Err(Error::INVALID_ARGUMENT);
    }
    let mut viewports = [Viewport {
        x: 0.,
        y: 0.,
        width: 0.,
        height: 0.,
        near: 0.,
        far: 0.,
    }; crate::graphics::modern::RASTER_REGION_SLOTS];
    for (index, viewport) in viewports.iter_mut().enumerate().take(count) {
        let bytes = memory::read::<24>(
            host,
            args[1]
                .checked_add(index as u64 * 24)
                .ok_or(super::POINTER)?,
        )?;
        let word = |index: usize| memory::at_u32(&bytes, index * 4);
        *viewport = Viewport {
            x: word(0) as i32 as f32,
            y: word(1) as i32 as f32,
            width: word(2) as f32,
            height: word(3) as f32,
            near: f32::from_bits(word(4)),
            far: f32::from_bits(word(5)),
        };
    }
    context.set_viewports(&viewports[..count])?;
    Ok(0)
}

fn get_viewports(
    host: &mut impl Host,
    context: &ImmediateContext,
    args: Arguments<'_>,
) -> Result<u64> {
    args.count(2)?;
    let viewports = context.viewports();
    let actual = (viewports.len() as u32).to_le_bytes();
    let mut writes = Vec::with_capacity(2);
    writes.push(Write {
        address: args[0],
        value: Value::Bytes(&actual),
    });
    let mut bytes = [0u8; crate::graphics::modern::RASTER_REGION_SLOTS * 24];
    if args[1] != 0 {
        let available = u32::from_le_bytes(memory::read(host, args[0])?) as usize;
        if available > crate::graphics::modern::RASTER_REGION_SLOTS {
            return Err(Error::INVALID_ARGUMENT);
        }
        for (out, viewport) in bytes
            .chunks_exact_mut(24)
            .take(available)
            .zip(viewports.iter())
        {
            let words = [
                viewport.x as i32 as u32,
                viewport.y as i32 as u32,
                viewport.width as u32,
                viewport.height as u32,
                viewport.near.to_bits(),
                viewport.far.to_bits(),
            ];
            out.copy_from_slice(&words.map(u32::to_le_bytes).concat());
        }
        writes.push(Write {
            address: args[1],
            value: Value::Bytes(&bytes[..available * 24]),
        });
    }
    host.publish(&writes)?;
    Ok(0)
}
