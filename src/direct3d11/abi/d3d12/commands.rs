mod bound;
mod copy;
mod enhanced;
mod pass;
use super::*;
use api::{IndirectOperation, ResourceState, Transition};
use std::cell::RefCell;

pub(in crate::direct3d11::abi) struct Child<T> {
    pub(super) device: api::Device,
    pub(super) value: T,
}
impl<T> Child<T> {
    pub(super) fn new(device: api::Device, value: T) -> Rc<Self> {
        Rc::new(Self { device, value })
    }
}

pub(in crate::direct3d11::abi) struct Recording {
    list: api::CommandList,
    state: api::root::State,
}

fn narrow(n: u64) -> Result<u32> {
    n.try_into().map_err(|_| Error::INVALID_ARGUMENT)
}

enum Barrier {
    Transition(Object, u32, ResourceState, ResourceState, Transition),
    TexturePlane(
        api::Texture,
        crate::graphics::modern::TextureAspect,
        ResourceState,
        ResourceState,
        Transition,
    ),
    Alias(Option<api::ResourceHandle>, Option<api::ResourceHandle>),
    Uav(Option<Object>),
}

impl Process {
    fn resource_handle12(&self, h: &impl Host, p: u64) -> Result<api::ResourceHandle> {
        use api::ResourceHandle as Resource;
        Ok(match self.explicit_object(h, p, Interface::Resource12)? {
            Object::Texture(t) => Resource::Texture(t),
            Object::Feedback(m) => Resource::Feedback(m),
            Object::Buffer(b) => Resource::Buffer(b),
            _ => return Err(Error::INVALID_ARGUMENT),
        })
    }

    fn discard12(
        &self,
        h: &impl Host,
        list: &mut api::CommandList,
        a: Arguments<'_>,
    ) -> Result<()> {
        let resource = self.resource_handle12(h, a[0])?;
        let (range, mut rects) = if a[1] != 0 {
            let width = memory::pointer_bytes(h);
            let data = memory::read_vec(h, a[1], width * 2 + 8)?;
            let word = |i| memory::at_u32(&data, i);
            let rects = graphics::read_rectangles(h, word(0), memory::at_pointer(h, &data, width))?;
            (Some((word(width * 2), word(width * 2 + 4))), rects)
        } else {
            (None, Vec::new())
        };
        Ok(list.discard_resource(resource, range, &mut rects)?)
    }

    fn buffer12(&self, h: &impl Host, p: u64) -> Result<api::Buffer> {
        match self.explicit_object(h, p, Interface::Resource12)? {
            Object::Buffer(b) => Ok(b),
            _ => Err(Error::INVALID_ARGUMENT),
        }
    }

    fn allocator12(&self, h: &impl Host, p: u64) -> Result<Rc<Child<api::CommandAllocator>>> {
        match self.explicit_object(h, p, Interface::CommandAllocator12)? {
            Object::Allocator(a) => Ok(a),
            _ => Err(Error::INVALID_ARGUMENT),
        }
    }

    pub(super) fn create_commands(
        &mut self,
        h: &mut impl Host,
        d: api::Device,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        let recording = |device, recording: Recording| {
            let video = recording.list.kind() == api::QueueType::VideoProcess;
            let child = Child::new(device, RefCell::new(recording));
            if video {
                Object::VideoList(child)
            } else {
                Object::List(child)
            }
        };
        let (object, index) = match slot {
            9 => {
                let allocator = d.create_command_allocator(kind(a.u32(0))?)?;
                (Object::Allocator(Child::new(d, allocator)), 1)
            }
            12 => {
                let allocator = self.allocator12(h, a[2])?;
                if kind(a.u32(1))? != allocator.value.kind() {
                    return Err(Error::INVALID_ARGUMENT);
                }
                if allocator.value.kind() == api::QueueType::VideoProcess && a[3] != 0 {
                    return Err(Error::INVALID_ARGUMENT);
                }
                let state = self.initial_pipeline12(h, &d, allocator.value.kind(), a[3])?;
                let list = d.create_command_list(a.u32(0), &allocator.value)?;
                (recording(d, Recording { list, state }), 4)
            }
            51 => {
                if a.u32(2) != 0 {
                    return Err(Error::INVALID_ARGUMENT);
                }
                // CreateCommandList1 returns an initially closed recording.
                // Its first Reset replaces this private, empty allocator.
                let allocator = d.create_command_allocator(kind(a.u32(1))?)?;
                let mut list = d.create_command_list(a.u32(0), &allocator)?;
                list.close()?;
                let body = Recording {
                    list,
                    state: Default::default(),
                };
                (recording(d, body), 3)
            }
            39 => {
                let desc = memory::read::<12>(h, a[0])?;
                let kind = match memory::at_u32(&desc, 0) {
                    0 => api::QueryHeapType::Occlusion,
                    1 => api::QueryHeapType::Timestamp,
                    2 => api::QueryHeapType::PipelineStatistics,
                    3 => api::QueryHeapType::StreamOutput,
                    7 => api::QueryHeapType::PipelineStatistics1,
                    4 | 5 | 8 => return Err(Error::UNSUPPORTED),
                    _ => return Err(Error::INVALID_ARGUMENT),
                };
                let heap =
                    d.create_query_heap(kind, memory::at_u32(&desc, 4), memory::at_u32(&desc, 8))?;
                (Object::QueryHeap(Child::new(d, heap)), 1)
            }
            41 => {
                let width = memory::pointer_bytes(h);
                let desc = memory::read_vec(h, a[0], if width == 8 { 24 } else { 16 })?;
                let count = memory::at_u32(&desc, 4);
                if !(1..=98).contains(&count) {
                    return Err(Error::INVALID_ARGUMENT);
                }
                let raw =
                    memory::read_vec(h, memory::at_pointer(h, &desc, 8), count as usize * 16)?;
                let mut args = raw.chunks_exact(16);
                let op = match memory::at_u32(args.next_back().unwrap(), 0) {
                    0 => IndirectOperation::Draw,
                    1 => IndirectOperation::DrawIndexed,
                    2 => IndirectOperation::Dispatch,
                    9 => return Err(Error::UNSUPPORTED),
                    10 => IndirectOperation::DispatchMesh,
                    _ => return Err(Error::INVALID_ARGUMENT),
                };
                let mut inputs = Vec::with_capacity(args.len());
                let mut layout = (a[1] != 0)
                    .then(|| self.root12(h, &d, a[1]).map(api::root::Layout::new))
                    .transpose()?;
                for arg in args {
                    let tag = memory::at_u32(arg, 0);
                    let index = memory::at_u32(arg, 4);
                    match tag {
                        3 | 4 => {
                            if let Some(layout) = &mut layout {
                                layout.view();
                            }
                            inputs.push(if tag == 3 {
                                api::IndirectInput::Vertex(index)
                            } else {
                                api::IndirectInput::Index
                            });
                        }
                        5..=8 => {
                            use api::root::Kind;
                            let (kind, first) = match tag {
                                5 => (
                                    Kind::Constants(memory::at_u32(arg, 12)),
                                    memory::at_u32(arg, 8),
                                ),
                                6 => (Kind::Cbv, 0),
                                7 => (Kind::Srv, 0),
                                _ => (Kind::Uav, 0),
                            };
                            layout
                                .as_mut()
                                .ok_or(Error::INVALID_ARGUMENT)?
                                .push(index, kind, first)?;
                        }
                        _ => return Err(Error::INVALID_ARGUMENT),
                    }
                }
                let stride = memory::at_u32(&desc, 0);
                let mask = memory::at_u32(&desc, 8 + width);
                let signature = if let Some(layout) = layout {
                    layout.finish()?;
                    d.create_mixed_signature(&inputs, layout, op, stride, mask)?
                } else {
                    d.create_input_signature(&inputs, op, stride, mask)?
                };
                (Object::Signature(Child::new(d, signature)), 2)
            }
            _ => return Err(Error::UNSUPPORTED),
        };
        if a[index + 1] == 0 {
            return Err(super::super::POINTER);
        }
        self.publish12(h, a[index], a[index + 1], object)
    }

    pub(super) fn execute_lists(
        &self,
        h: &impl Host,
        renderer: &mut impl Renderer,
        q: &api::CommandQueue,
        a: Arguments<'_>,
    ) -> Result<u64> {
        let pointers = memory::pointers(h, a[1], a.u32(0))?;
        let mut held = Vec::new();
        held.try_reserve_exact(a.u32(0) as usize)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        for ptr in pointers {
            let (Object::List(list) | Object::VideoList(list)) =
                self.explicit_object(h, ptr?, Interface::CommandList12)?
            else {
                return Err(Error::INVALID_ARGUMENT);
            };
            held.push(list);
        }
        let guards = held
            .iter()
            .map(|l| l.value.try_borrow().map_err(|_| Error::INVALID_CALL))
            .collect::<Result<Vec<_>>>()?;
        let lists: Vec<_> = guards.iter().map(|g| &g.list).collect();
        q.execute_command_lists(&lists)?;
        drop(guards);
        q.device().submit(renderer)?;
        Ok(0)
    }

    pub(super) fn command_list12(
        &self,
        h: &impl Host,
        child: &Child<RefCell<Recording>>,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        let mut recording = child
            .value
            .try_borrow_mut()
            .map_err(|_| Error::INVALID_CALL)?;
        let result = self.record_command12(h, child, slot, a, &mut recording);
        if let Err(error) = result {
            // A bad guest address is an ABI fault, not a command. Other
            // validation failures on void methods retire through Close.
            if slot >= 11 && error != super::super::POINTER {
                recording.list.defer_error(api::Error(error.0));
                return Ok(0);
            }
            if slot == 9 || slot >= 11 {
                self.factory.diagnose(
                    if slot == 9 {
                        "ID3D12GraphicsCommandList::Close"
                    } else {
                        "ID3D12GraphicsCommandList::Record"
                    },
                    error.0,
                );
            }
        }
        result
    }

    fn record_command12(
        &self,
        h: &impl Host,
        child: &Child<RefCell<Recording>>,
        slot: u32,
        a: Arguments<'_>,
        recording: &mut Recording,
    ) -> Result<u64> {
        let Recording { list, state } = recording;
        if list.kind() == api::QueueType::VideoProcess && slot >= 10 {
            match slot {
                10 => list.reset(&self.allocator12(h, a[0])?.value)?,
                11 => list.clear_state(),
                12 => self.record_barriers(h, list, a.u32(0), a[1])?,
                18..=20 => {}
                21 => {
                    if let Err(e) = self.process_frames12(h, &child.device, list, a) {
                        if e == super::super::POINTER {
                            return Err(e);
                        }
                        list.defer_error(api::Error(e.0))
                    }
                }
                _ => list.defer_error(api::Error::UNSUPPORTED),
            }
            return Ok(0);
        }
        if matches!(slot, 12..=14 | 79) {
            // A mesh PSO shares the graphics root but cannot consume IA draws.
            if state.mesh_stage() != (slot == 79) {
                list.defer_error(api::Error::INVALID_ARGUMENT);
            } else if let Err(error) = state.bind(list, slot != 14) {
                list.defer_error(error);
            }
        }
        match slot {
            8 => return Ok(kind_id(list.kind()).into()),
            9 => {
                let result = list.close();
                if list.kind() != api::QueueType::Bundle || result.is_err() {
                    *state = Default::default();
                }
                result?;
            }
            10 => {
                let initial = self.initial_pipeline12(h, &child.device, list.kind(), a[1])?;
                list.reset(&self.allocator12(h, a[0])?.value)?;
                *state = initial;
            }
            11 => match self.initial_pipeline12(h, &child.device, list.kind(), a[0]) {
                Ok(initial) => {
                    list.clear_state();
                    *state = initial;
                }
                Err(error) => list.defer_error(api::Error(error.0)),
            },
            12 => list.draw_instanced(interval(a.u32(2), a.u32(0))?, interval(a.u32(3), a.u32(1))?),
            13 => list.draw_indexed_instanced(
                interval(a.u32(2), a.u32(0))?,
                interval(a.u32(4), a.u32(1))?,
                a.u32(3) as i32,
            ),
            14 => list.dispatch([a.u32(0), a.u32(1), a.u32(2)]),
            // Unbinding a shading-rate image and restoring 1x1 with
            // default combiners require no optional VRS capability.
            77 if a.u32(0) == 0 && a[1] == 0 => {}
            78 if a[0] == 0 => {}
            81..=83 | 85 => list.defer_error(api::Error::UNSUPPORTED),
            68 | 80 | 86 | 87 | 94 | 95 => {
                let result = match slot {
                    68 => self.begin_pass12(h, list, a),
                    94 | 95 => bound::record(h, list, slot, a),
                    _ => self.enhanced_barriers12(h, list, slot, a),
                };
                if let Err(error) = result {
                    if error == super::super::POINTER {
                        return Err(error);
                    }
                    list.defer_error(api::Error(error.0));
                }
            }
            69 => {
                if let Err(error) = list.end_pass() {
                    list.defer_error(error);
                }
            }
            79 => list.dispatch_mesh([a.u32(0), a.u32(1), a.u32(2)]),
            15 => list.copy_buffer_region(
                &self.buffer12(h, a[0])?,
                narrow(a[1])?,
                &self.buffer12(h, a[2])?,
                narrow(a[3])?,
                narrow(a[4])?,
            ),
            16..=18 | 88..=91 | 96 | 97 => {
                let result = match slot {
                    18 | 91 => self.copy_tiles12(h, list, a),
                    88..=90 | 96 | 97 => self.batch_copy12(h, list, slot, a),
                    _ => self.copy12(h, list, slot, a),
                };
                if let Err(error) = result {
                    if error == super::super::POINTER {
                        return Err(error);
                    }
                    list.defer_error(api::Error(error.0));
                }
            }
            19 | 64 | 92 => {
                if let Err(error) = self.resolve12(h, list, slot, a) {
                    if error == super::super::POINTER {
                        return Err(error);
                    }
                    list.defer_error(api::Error(error.0));
                }
            }
            20..=24 | 43..=45 | 63 => {
                if let Err(error) = graphics::record(h, &child.device, list, state, slot, a) {
                    if error == super::super::POINTER {
                        return Err(error);
                    }
                    list.defer_error(api::Error(error.0));
                }
            }
            25 | 28..=42 | 84 => {
                let result = if matches!(slot, 28 | 31 | 32) {
                    self.bind_tables12(h, &child.device, state, list.kind(), slot, a)
                } else {
                    self.bind_root12(h, &child.device, state, list.kind(), slot, a)
                };
                if let Err(error) = result {
                    if error == super::super::POINTER {
                        return Err(error);
                    }
                    list.defer_error(api::Error(error.0));
                }
            }
            26 => self.record_barriers(h, list, a.u32(0), a[1])?,
            27 => {
                let Object::List(bundle) =
                    self.explicit_object(h, a[0], Interface::GraphicsCommandList12)?
                else {
                    return Err(Error::INVALID_ARGUMENT);
                };
                let bundle = bundle.value.try_borrow().map_err(|_| Error::INVALID_CALL)?;
                match state.inherit_bundle(&bundle.state) {
                    Ok(()) => list.execute_bundle(&bundle.list),
                    Err(error) => list.defer_error(error),
                }
            }
            46..=48 => self.output_merger12(h, list, slot, a)?,
            49 | 50 => {
                if let Err(error) = self.clear_uav12(h, list, state, slot == 50, a) {
                    if error == super::super::POINTER {
                        return Err(error);
                    }
                    list.defer_error(api::Error(error.0));
                }
            }
            51 => {
                if let Err(error) = self.discard12(h, list, a) {
                    if error == super::super::POINTER {
                        return Err(error);
                    }
                    list.defer_error(api::Error(error.0));
                }
            }
            52..=55 | 93 => {
                if let Err(error) = self.query12(h, list, slot, a) {
                    if error == super::super::POINTER {
                        return Err(error);
                    }
                    list.defer_error(api::Error(error.0));
                }
            }
            59 => {
                let Object::Signature(sig) =
                    self.explicit_object(h, a[0], Interface::CommandSignature12)?
                else {
                    return Err(Error::INVALID_ARGUMENT);
                };
                let args = self.buffer12(h, a[2])?;
                let count = if a[4] == 0 {
                    None
                } else {
                    Some((self.buffer12(h, a[4])?, narrow(a[5])?))
                };
                list.execute_bound(
                    &sig.value,
                    a.u32(1),
                    &args,
                    narrow(a[3])?,
                    count.as_ref().map(|(b, n)| (b, *n)),
                    Some(state),
                );
            }
            _ => return Err(Error::UNSUPPORTED),
        }
        Ok(0)
    }

    fn query12(
        &self,
        h: &impl Host,
        list: &mut api::CommandList,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<()> {
        if slot == 55 {
            let source = (a[0] != 0).then(|| self.buffer12(h, a[0])).transpose()?;
            if a.u32(2) > 1 {
                return Err(Error::INVALID_ARGUMENT);
            }
            list.set_predication(source.as_ref(), narrow(a[1])?, a.u32(2) == 1);
            return Ok(());
        }
        let Object::QueryHeap(heap) = self.explicit_object(h, a[0], Interface::QueryHeap12)? else {
            return Err(Error::INVALID_ARGUMENT);
        };
        let ty = match a.u32(1) {
            0 => api::QueryType::Occlusion,
            1 => api::QueryType::BinaryOcclusion,
            2 => api::QueryType::Timestamp,
            3 => api::QueryType::PipelineStatistics,
            10 => api::QueryType::PipelineStatistics1,
            n @ 4..=7 => api::QueryType::StreamOutput((n - 4) as u8),
            _ => return Err(Error::INVALID_ARGUMENT),
        };
        match slot {
            52 => list.begin_query(&heap.value, ty, a.u32(2)),
            53 => list.end_query(&heap.value, ty, a.u32(2)),
            54 | 93 => list.resolve_query_data(
                &heap.value,
                ty,
                interval(a.u32(2), a.u32(3))?,
                &self.buffer12(h, a[4])?,
                narrow(a[5])?,
            ),
            _ => unreachable!(),
        }
        Ok(())
    }

    fn record_barriers(
        &self,
        h: &impl Host,
        list: &mut api::CommandList,
        n: u32,
        base: u64,
    ) -> Result<()> {
        if n == 0 {
            return Ok(());
        }
        let width = memory::pointer_bytes(h);
        let stride: usize = if width == 8 { 32 } else { 24 };
        let len = stride
            .checked_mul(n as usize)
            .ok_or(Error::INVALID_ARGUMENT)?;
        let bytes = memory::read_vec(h, base, len)?;
        let mut batch = Vec::new();
        batch
            .try_reserve_exact(n as usize)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        for raw in bytes.chunks_exact(stride) {
            let word = |i| memory::at_u32(raw, i);
            let ptr = |i| memory::at_pointer(h, raw, i);
            let transition = match word(4) {
                0 => Transition::Full,
                1 => Transition::Begin,
                2 => Transition::End,
                _ => return Err(Error::INVALID_ARGUMENT),
            };
            batch.push(match word(0) {
                0 => {
                    let index = word(8 + width);
                    let before = ResourceState(word(12 + width));
                    let after = ResourceState(word(16 + width));
                    let resource = self.explicit_object(h, ptr(8), Interface::Resource12)?;
                    let all = index == u32::MAX;
                    match resource {
                        Object::Texture(t) if !all => {
                            let (index, aspect) = t.plane_index(index)?;
                            Barrier::TexturePlane(
                                t.subresource(index)?,
                                aspect,
                                before,
                                after,
                                transition,
                            )
                        }
                        Object::Feedback(ref m)
                            if !all && index >= m.description().shape.count() =>
                        {
                            return Err(Error::INVALID_ARGUMENT);
                        }
                        Object::Buffer(_) if !all && index != 0 => {
                            return Err(Error::INVALID_ARGUMENT);
                        }
                        Object::Buffer(_) | Object::Texture(_) | Object::Feedback(_) => {
                            Barrier::Transition(resource, index, before, after, transition)
                        }
                        _ => return Err(Error::INVALID_ARGUMENT),
                    }
                }
                1 if transition == Transition::Full => {
                    let resource = |address| {
                        (address != 0)
                            .then(|| self.resource_handle12(h, address))
                            .transpose()
                    };
                    Barrier::Alias(resource(ptr(8))?, resource(ptr(8 + width))?)
                }
                2 if transition == Transition::Full => Barrier::Uav(
                    (ptr(8) != 0)
                        .then(|| self.explicit_object(h, ptr(8), Interface::Resource12))
                        .transpose()?,
                ),
                _ => return Err(Error::UNSUPPORTED),
            });
        }
        for barrier in batch {
            match barrier {
                Barrier::TexturePlane(t, aspect, from, to, flag) => {
                    list.transition_texture_plane(t, aspect, from, to, flag)
                }
                Barrier::Transition(Object::Buffer(b), _, from, to, flag) => {
                    list.transition_buffer(&b, from, to, flag)
                }
                Barrier::Transition(Object::Texture(t), _, from, to, flag) => {
                    list.transition_texture(&t, from, to, flag)
                }
                Barrier::Transition(Object::Feedback(m), index, from, to, flag) => {
                    list.transition_feedback(&m, index, from, to, flag)
                }
                Barrier::Uav(Some(Object::Feedback(m))) => list.uav_feedback_barrier(&m),
                Barrier::Uav(Some(Object::Texture(t))) => list.uav_texture_barrier(&t),
                Barrier::Uav(Some(Object::Buffer(b))) => list.uav_barrier(Some(&b)),
                Barrier::Uav(None) => list.uav_barrier(None),
                Barrier::Alias(before, after) => list.resource_aliasing_barrier(before, after),
                _ => return Err(Error::INVALID_ARGUMENT),
            }
        }
        Ok(())
    }
}
fn interval(first: u32, count: u32) -> Result<std::ops::Range<u32>> {
    Ok(first..first.checked_add(count).ok_or(Error::INVALID_ARGUMENT)?)
}
