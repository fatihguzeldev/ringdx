//! ABI conversion shares the process COM table with DXGI and D3D11. The explicit
//! device owns ordering, resource state and the process-local GPU address space.
use super::{
    Error, Host, Interface, NO_INTERFACE, Object as Public, Process, Result, WeakNative,
    memory::{self, Arguments},
};
use crate::{
    direct3d::d3d12 as api,
    graphics::{Renderer, fence::FenceToken},
};
use std::rc::Rc;

mod agility;
mod cache;
pub use cache::{ShaderCache, ShaderCacheRecord};
mod commands;
mod descriptors;
mod features;
mod graphics;
mod heap;
mod pipeline;
mod program;
mod resource;
mod stream;
mod tiled;
mod video;
use commands::Child;

#[derive(Default)]
pub(super) struct Bindings {
    pub(super) devices: api::Devices,
    handles: descriptors::Handles,
    agility: agility::Configuration,
    cache: cache::Cache,
    maps: std::collections::HashMap<u64, resource::ActiveMap>,
}

impl Bindings {
    pub(super) fn runtime_devices(&self, host: &impl Host) -> Result<api::Devices> {
        Ok(self.devices.with_sdk(self.agility.runtime(host)?))
    }
}

#[derive(Clone)]
pub(super) enum Object {
    Configuration(Rc<()>),
    Factory(Rc<agility::Factory>),
    Descriptors(Rc<Child<descriptors::Descriptors>>),
    QueryHeap(Rc<Child<api::QueryHeap>>),
    Heap(Rc<Child<heap::Heap>>),
    Device(api::Device),
    Queue(api::CommandQueue),
    Fence(Rc<api::Fence>),
    Allocator(Rc<Child<api::CommandAllocator>>),
    Processor(Rc<Child<video::Processor>>),
    VideoList(Rc<Child<std::cell::RefCell<commands::Recording>>>),
    List(Rc<Child<std::cell::RefCell<commands::Recording>>>),
    Root(Rc<Child<Rc<api::root::Signature>>>),
    Pipeline(Rc<Child<cache::Linked>>),
    State(Rc<Child<program::Programs>>),
    Signature(Rc<Child<api::CommandSignature>>),
    Buffer(api::Buffer),
    Texture(api::Texture),
    Feedback(api::feedback::Map),
}

impl Object {
    pub(super) fn primary(&self) -> Interface {
        match self {
            Self::Configuration(_) => Interface::SdkConfiguration12_1,
            Self::Factory(_) => Interface::DeviceFactory12,
            Self::Allocator(_) => Interface::CommandAllocator12,
            Self::Root(root) if root.device.sdk() < 619 => Interface::RootSignature12,
            Self::Root(_) => Interface::RootSignature12_1,
            Self::Pipeline(pso) if pso.device.sdk() < 618 => Interface::PipelineState12,
            Self::Pipeline(_) => Interface::PipelineState12_1,
            Self::List(list) => agility::list_interface(list.device.sdk()),
            Self::VideoList(_) => Interface::VideoProcessCommandList12,
            Self::Processor(_) => Interface::VideoProcessor12,
            Self::State(_) => Interface::StateObject12,
            Self::Signature(_) => Interface::CommandSignature12,
            Self::Descriptors(_) => Interface::DescriptorHeap12,
            Self::QueryHeap(_) => Interface::QueryHeap12,
            Self::Heap(_) => Interface::Heap12,
            Self::Device(device) => agility::device_interface(device.sdk()),
            Self::Queue(_) => Interface::CommandQueue12,
            Self::Fence(_) => Interface::Fence12_1,
            Self::Texture(_) | Self::Buffer(_) | Self::Feedback(_) => Interface::Resource12_2,
        }
    }

    pub(super) fn native_owner(&self) -> (usize, WeakNative) {
        match self {
            Self::Configuration(c) => (0, super::weak_native(c)),
            Self::Factory(f) => (0, super::weak_native(f)),
            Self::Descriptors(h) => (0, super::weak_native(h)),
            Self::QueryHeap(h) => (0, super::weak_native(h)),
            Self::Heap(h) => (0, super::weak_native(h)),
            Self::Device(d) => (0, d.weak_native()),
            Self::Queue(q) => (0, q.weak_native()),
            Self::Fence(f) => (0, super::weak_native(f)),
            Self::Allocator(a) => (0, super::weak_native(a)),
            Self::Root(r) => (0, super::weak_native(&r.value)),
            Self::Pipeline(p) => (0, super::weak_native(p)),
            Self::List(l) | Self::VideoList(l) => (0, super::weak_native(l)),
            Self::Processor(p) => (0, super::weak_native(p)),
            Self::State(s) => (0, super::weak_native(s)),
            Self::Signature(s) => (0, super::weak_native(s)),
            Self::Buffer(b) => (0, b.weak_native()),
            Self::Texture(t) => t.native_owner(),
            Self::Feedback(m) => (0, m.weak_native()),
        }
    }

    fn parent(&self, devices: &api::Devices) -> Result<api::Device> {
        Ok(match self {
            Self::Configuration(_) | Self::Factory(_) => return Err(NO_INTERFACE),
            Self::Allocator(a) => a.device.clone(),
            Self::Root(r) => r.device.clone(),
            Self::Pipeline(p) => p.device.clone(),
            Self::List(l) | Self::VideoList(l) => l.device.clone(),
            Self::Processor(p) => p.device.clone(),
            Self::State(s) => s.device.clone(),
            Self::Signature(s) => s.device.clone(),
            Self::Descriptors(h) => h.device.clone(),
            Self::QueryHeap(h) => h.device.clone(),
            Self::Heap(h) => h.device.clone(),
            Self::Device(d) => d.clone(),
            Self::Queue(q) => q.device().clone(),
            Self::Fence(f) => f.device().clone(),
            Self::Buffer(b) => devices.bound(b.device())?,
            Self::Texture(t) => devices.bound(t.dxgi_device())?,
            Self::Feedback(m) => devices.bound(m.device())?,
        })
    }
}

fn kind(value: u32) -> Result<api::QueueType> {
    Ok(match value {
        0 => api::QueueType::Direct,
        1 => api::QueueType::Bundle,
        2 => api::QueueType::Compute,
        3 => api::QueueType::Copy,
        5 => api::QueueType::VideoProcess,
        4 | 6 => return Err(Error::UNSUPPORTED),
        _ => return Err(Error::INVALID_ARGUMENT),
    })
}

fn kind_id(kind: api::QueueType) -> u32 {
    match kind {
        api::QueueType::Direct => 0,
        api::QueueType::Bundle => 1,
        api::QueueType::Compute => 2,
        api::QueueType::Copy => 3,
        api::QueueType::VideoProcess => 5,
    }
}

impl Process {
    /// Supply a pre-bound explicit device to an interop caller. This path does
    /// not select or claim a public hardware feature level.
    pub fn bind_d3d12_device(
        &mut self,
        host: &mut impl Host,
        renderer: &impl Renderer,
        adapter: u32,
        output: u64,
    ) -> Result<()> {
        memory::validate_output(host, output, memory::pointer_bytes(host))?;
        let native = self.factory.enum_adapter(adapter)?;
        let device =
            self.explicit
                .runtime_devices(host)?
                .create(self.process_id, native, renderer)?;
        self.output(
            host,
            output,
            Public::D3d12(Object::Device(device)),
            Interface::Device12,
        )?;
        self.explicit.agility.created = true;
        Ok(())
    }

    pub(super) fn d3d12_create_device(
        &mut self,
        host: &mut impl Host,
        renderer: &impl Renderer,
        [adapter, minimum, iid, output]: [u64; 4],
    ) -> Result<u64> {
        let sdk = self.explicit.agility.runtime(host)?;
        self.create_with_sdk(host, renderer, [adapter, minimum, iid, output], sdk)
    }

    fn create_with_sdk(
        &mut self,
        host: &mut impl Host,
        renderer: &impl Renderer,
        [adapter, minimum, iid, output]: [u64; 4],
        sdk: u32,
    ) -> Result<u64> {
        let adapter = if adapter == 0 {
            self.factory.enum_adapter(0)?
        } else {
            let Public::Adapter(adapter) = self.get(host, adapter, Interface::DxgiAdapter)? else {
                return Err(Error::INVALID_ARGUMENT);
            };
            adapter
        };
        adapter.check_live()?;
        let minimum = minimum as u32;
        if !matches!(minimum, 0xb000 | 0xb100 | 0xc000 | 0xc100 | 0xc200) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let interface = memory::iid(host, iid)?;
        if !agility::device_interface(sdk).derives(interface) {
            return Err(NO_INTERFACE);
        }
        if output != 0 {
            memory::validate_output(host, output, memory::pointer_bytes(host))?;
        }
        let devices = self.explicit.devices.with_sdk(sdk);
        if output == 0 {
            let runtime = devices.probe_qualified(self.process_id, &adapter, renderer, minimum)?;
            return if agility::device_interface(runtime).derives(interface) {
                Ok(1)
            } else {
                Err(NO_INTERFACE)
            };
        }
        let device = devices.create_qualified(self.process_id, adapter, renderer, minimum)?;
        self.output(
            host,
            output,
            Public::D3d12(Object::Device(device)),
            interface,
        )?;
        self.explicit.agility.created = true;
        Ok(0)
    }

    fn explicit_object(&self, host: &impl Host, ptr: u64, iid: Interface) -> Result<Object> {
        let Public::D3d12(obj) = self.get(host, ptr, iid)? else {
            return Err(Error::INVALID_ARGUMENT);
        };
        Ok(obj)
    }

    fn publish12(
        &mut self,
        host: &mut impl Host,
        iid: u64,
        output: u64,
        obj: Object,
    ) -> Result<u64> {
        let interface = memory::iid(host, iid)?;
        if !obj.primary().derives(interface) {
            return Err(NO_INTERFACE);
        }
        if output == 0 {
            return Ok(1);
        }
        memory::validate_output(host, output, memory::pointer_bytes(host))?;
        match &obj {
            Object::Pipeline(pso) => self
                .explicit
                .cache
                .stage(host, std::slice::from_ref(&pso.value))?,
            Object::State(state) => self.explicit.cache.stage(host, &state.value.by_index)?,
            _ => {}
        }
        self.output(host, output, Public::D3d12(obj), interface)?;
        Ok(0)
    }

    pub(super) async fn explicit_call(
        &mut self,
        host: &mut impl Host,
        renderer: &mut impl Renderer,
        id: u64,
        object: Object,
        slot: u32,
        args: Arguments<'_>,
    ) -> Result<u64> {
        let signature = object.primary().signature(slot).ok_or(NO_INTERFACE)?;
        args.count(usize::from(signature.args) - 1)?;
        if slot == 7 && object.primary().derives(Interface::DeviceChild12) {
            let parent = object.parent(&self.explicit.devices)?;
            if args[1] == 0 {
                return Err(super::POINTER);
            }
            return self.publish12(host, args[0], args[1], Object::Device(parent));
        }
        match object {
            Object::Configuration(_) | Object::Factory(_) => {
                self.agility_call(host, renderer, object, slot, args)
            }
            Object::Buffer(_) | Object::Texture(_) | Object::Feedback(_) => {
                self.resource12(host, renderer, id, object, slot, args)
                    .await
            }
            Object::Descriptors(h) => h.value.get(host, slot, args[0]),
            Object::Heap(h) if slot == 8 => h.value.description(host, args[0]),
            Object::Heap(_) => Err(Error::UNSUPPORTED),
            Object::Allocator(a) if slot == 8 => a.value.reset().map(|()| 0).map_err(Into::into),
            Object::Root(root) if slot == 8 => Ok(root.value.serialized().len() as u64),
            Object::Root(root) if slot == 9 => {
                let data = root.value.serialized();
                if args[1] < data.len() as u64 {
                    return Err(Error::INVALID_ARGUMENT);
                }
                memory::bytes(host, args[0], data)
            }
            Object::Pipeline(pso) if slot == 8 => {
                self.cached_blob12(host, args[0], pso.value.blob())
            }
            Object::Pipeline(pso) if slot == 9 => {
                if args[1] == 0 {
                    return Err(super::POINTER);
                }
                let root = Child::new(pso.device.clone(), pso.value.root.clone());
                self.publish12(host, args[0], args[1], Object::Root(root))
            }
            Object::Allocator(_)
            | Object::State(_)
            | Object::Signature(_)
            | Object::Root(_)
            | Object::Pipeline(_)
            | Object::QueryHeap(_) => Err(Error::UNSUPPORTED),
            Object::List(list) | Object::VideoList(list) => {
                self.command_list12(host, &list, slot, args)
            }
            Object::Processor(p) => p.value.get(host, slot, args),
            Object::Device(device) if slot == 45 => {
                if let Some(wait) = self.multiple_fences(host, &device, args)? {
                    wait.wait().await?;
                }
                Ok(0)
            }
            Object::Device(device) => self.device12(host, device, slot, args),
            Object::Queue(queue) => self.queue12(host, renderer, queue, slot, args),
            Object::Fence(fence) => match slot {
                8 => Ok(fence.completed_value()),
                9 => {
                    if args[1] == 0 {
                        fence.wait(args[0])?.wait().await?;
                    } else {
                        fence.set_event_on_completion(
                            args[0],
                            host.dxgi_retain_queue_event(args[1])?,
                        )?;
                    }
                    Ok(0)
                }
                10 => {
                    fence.signal(args[0])?;
                    if fence.device().has_pending_work() {
                        fence.device().submit(renderer)?;
                    }
                    Ok(0)
                }
                11 => Ok(fence.flags().into()),
                _ => Err(Error::UNSUPPORTED),
            },
        }
    }

    fn fence_thresholds12(
        &self,
        h: &impl Host,
        pointers: u64,
        values: u64,
        n: u32,
    ) -> Result<Vec<(Rc<api::Fence>, u64)>> {
        if n == 0 {
            return Err(Error::INVALID_ARGUMENT);
        }
        let pointers = memory::pointers(h, pointers, n)?;
        let size = (n as usize).checked_mul(8).ok_or(Error::INVALID_ARGUMENT)?;
        memory::span(h, values, size)?;
        h.validate_read(values, size)?;
        let mut held = Vec::new();
        held.try_reserve_exact(n as usize)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        for (i, ptr) in pointers.enumerate() {
            let Object::Fence(f) = self.explicit_object(h, ptr?, Interface::Fence12)? else {
                return Err(Error::INVALID_ARGUMENT);
            };
            let value = u64::from_le_bytes(memory::read(h, values + i as u64 * 8)?);
            held.push((f, value));
        }
        Ok(held)
    }
    pub(super) fn multiple_fences(
        &self,
        h: &impl Host,
        d: &api::Device,
        a: Arguments<'_>,
    ) -> Result<Option<crate::graphics::fence::MultipleWait>> {
        if a.u32(3) > 1 {
            return Err(Error::INVALID_ARGUMENT);
        }
        let held = self.fence_thresholds12(h, a[0], a[1], a.u32(2))?;
        let mut thresholds = Vec::new();
        thresholds
            .try_reserve_exact(held.len())
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        thresholds.extend(held.iter().map(|(f, v)| (f.as_ref(), *v)));
        if a[4] == 0 {
            return Ok(Some(d.wait_multiple(&thresholds, a.u32(3))?));
        }
        d.set_event_on_multiple_fence_completion(
            &thresholds,
            a.u32(3),
            h.dxgi_retain_queue_event(a[4])?,
        )?;
        Ok(None)
    }

    fn device12(
        &mut self,
        host: &mut impl Host,
        d: api::Device,
        slot: u32,
        args: Arguments<'_>,
    ) -> Result<u64> {
        use resource::Creation::*;
        match slot {
            7 => Ok(d.node_count().into()),
            // The shader-cache capability mask is empty on this host.
            73 | 74 => Err(Error::UNSUPPORTED),
            8 | 75 => {
                let iid = if slot == 75 {
                    // CreatorID is an opaque diagnostics tag, not an IID to resolve.
                    memory::read::<16>(host, args[1])?;
                    2
                } else {
                    1
                };
                let desc = memory::read::<16>(host, args[0])?;
                if memory::at_u32(&desc, 8) != 0 {
                    return Err(Error::UNSUPPORTED);
                }
                let q = d.create_command_queue(
                    kind(memory::at_u32(&desc, 0))?,
                    memory::at_u32(&desc, 4) as i32,
                    memory::at_u32(&desc, 12),
                )?;
                self.publish12(host, args[iid], args[iid + 1], Object::Queue(q))
            }
            10 => self.create_graphics12(host, d, args),
            11 | 16 => self.create_compute12(host, d, slot, args),
            9 | 12 | 39 | 41 | 51 => self.create_commands(host, d, slot, args),
            13 | 103 => {
                let sdk = if slot == 103 {
                    agility::caller(args.u32(3))?
                } else {
                    619
                };
                features::check(host, &d, args, sdk)
            }
            79 | 88 => {
                let desc = memory::read::<56>(host, args[0])?;
                if memory::at_u32(&desc, 52) != 0 {
                    return Err(Error::UNSUPPORTED);
                }
                self.descriptors12(host, d, 22, args)
            }
            85..=87 | 89..=91 => {
                let legacy = [18, 19, 17, 22, 20, 21, 71][slot as usize - 85];
                self.descriptors12(host, d, legacy, args)
            }
            92 if args.u32(1) == 0 => {
                self.create_commands(host, d, 39, Arguments::new(&[args[0], args[2], args[3]]))
            }
            14 | 15 | 17..=24 | 71 => self.descriptors12(host, d, slot, args),
            25 | 56 | 68 => heap::allocation(host, slot, args),
            26 => heap::custom(host, args),
            27 => self.committed_resource(host, &d, args, Legacy),
            28 => self.create_heap12(host, d, args),
            29 | 70 => {
                self.placed_resource12(host, &d, args, if slot == 70 { Extended } else { Legacy })
            }
            30 => self.create_reserved12(host, &d, args, Legacy),
            31 => {
                if args[1] != 0 || args[3] != 0 {
                    return Err(Error::UNSUPPORTED);
                }
                let Object::Fence(f) = self.explicit_object(host, args[0], Interface::Fence12)?
                else {
                    return Err(Error::INVALID_ARGUMENT);
                };
                if !f.device().same_object(&d) {
                    return Err(Error::INVALID_ARGUMENT);
                }
                let size = memory::pointer_bytes(host);
                memory::validate_output(host, args[4], size)?;
                self.fences
                    .handles
                    .try_reserve(1)
                    .map_err(|_| Error::OUT_OF_MEMORY)?;
                let handle = f.create_shared_handle(self.fence_broker(), args.u32(2))?;
                let token = handle.token();
                memory::bytes(host, args[4], &token.0.to_le_bytes()[..size])?;
                self.fences.handles.insert(token, handle);
                Ok(0)
            }
            32 => {
                let f = d.open_shared_fence(self.fence_broker(), FenceToken(args[0]))?;
                self.publish12(host, args[1], args[2], Object::Fence(Rc::new(f)))
            }
            34 | 35 | 46 | 50 => self.change_residency12(host, &d, args, slot),
            36 => {
                let f = d.create_fence(args[0], args.u32(1))?;
                self.publish12(host, args[2], args[3], Object::Fence(Rc::new(f)))
            }
            37 => d.removal_reason().map(|()| 0).map_err(Into::into),
            38 | 72 => resource::footprints(host, args, slot == 72),
            42 => self.tiling12(host, &d, args),
            47 => self.pipeline_stream12(host, d, args),
            62 => self.create_state12(host, d, args),
            // Device4 adds an optional protected session before the IID.
            53 | 69 if args[5] == 0 => self.committed_resource(
                host,
                &d,
                Arguments::new(&[
                    args[0], args[1], args[2], args[3], args[4], args[6], args[7],
                ]),
                if slot == 69 { Extended } else { Legacy },
            ),
            54 if args[1] == 0 => {
                self.create_heap12(host, d, Arguments::new(&[args[0], args[2], args[3]]))
            }
            55 if args[3] == 0 => self.create_reserved12(
                host,
                &d,
                Arguments::new(&[args[0], args[1], args[2], args[4], args[5]]),
                Legacy,
            ),
            // Protected sessions and relaxed format casting have independent capabilities.
            76 if args[5] == 0 && args.u32(6) == 0 => self.committed_resource(
                host,
                &d,
                Arguments::new(&[
                    args[0], args[1], args[2], args[3], args[4], args[8], args[9],
                ]),
                Enhanced,
            ),
            77 if args.u32(5) == 0 => self.placed_resource12(
                host,
                &d,
                Arguments::new(&[
                    args[0], args[1], args[2], args[3], args[4], args[7], args[8],
                ]),
                Enhanced,
            ),
            78 if args[3] == 0 && args.u32(4) == 0 => self.create_reserved12(
                host,
                &d,
                Arguments::new(&[args[0], args[1], args[2], args[6], args[7]]),
                Enhanced,
            ),
            58 => {
                d.remove();
                Ok(0)
            }
            59 => {
                d.check_live()?;
                memory::bytes(host, args[0], &0u32.to_le_bytes())
            }
            43 => {
                memory::bytes(
                    host,
                    args[0],
                    &d.dxgi_device().adapter().desc().luid.to_le_bytes(),
                )?;
                Ok(args[0])
            }
            _ => Err(Error::UNSUPPORTED),
        }
    }

    fn queue12(
        &self,
        host: &mut impl Host,
        renderer: &mut impl Renderer,
        q: api::CommandQueue,
        slot: u32,
        args: Arguments<'_>,
    ) -> Result<u64> {
        match slot {
            8 | 9 if q.kind() == api::QueueType::VideoProcess => Err(Error::UNSUPPORTED),
            8 | 9 => {
                self.tile_mappings12(host, &q, slot, args)?;
                q.device().submit(renderer)?;
                Ok(0)
            }
            10 => self.execute_lists(host, renderer, &q, args),
            14 | 15 => {
                let Object::Fence(f) = self.explicit_object(host, args[0], Interface::Fence12)?
                else {
                    return Err(Error::INVALID_ARGUMENT);
                };
                if slot == 14 {
                    q.signal(&f, args[1])?;
                } else {
                    q.wait(&f, args[1])?;
                }
                q.device().submit(renderer)?;
                Ok(0)
            }
            16 if !matches!(
                q.kind(),
                api::QueueType::Copy | api::QueueType::VideoProcess
            ) =>
            {
                let ticks = renderer.timestamp_frequency().ok_or(Error::UNSUPPORTED)?;
                memory::bytes(host, args[0], &ticks.to_le_bytes())?;
                Ok(0)
            }
            18 => {
                let mut desc = [0; 16];
                desc[..4].copy_from_slice(&kind_id(q.kind()).to_le_bytes());
                desc[4..8].copy_from_slice(&q.priority().to_le_bytes());
                desc[12..].copy_from_slice(&q.node_mask().to_le_bytes());
                memory::bytes(host, args[0], &desc)?;
                Ok(args[0])
            }
            _ => Err(Error::UNSUPPORTED),
        }
    }
}
