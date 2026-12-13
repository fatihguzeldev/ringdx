//! Logical slots retain the latest completed GPU counter. Each Begin allocates
//! a fresh generation, so replay cannot overwrite a previously ordered resolve.
use super::{
    Buffer, CommandList, Device, Error, HeapType, QueueType, ResourceState as S, Result,
    commands::Command, device::Owner, state::GroupStates,
};
use crate::{
    dxgi::AllocationCharge,
    graphics::{
        BlitCompletion, PipelineStatistics, Renderer,
        modern::{BufferMemory, Predicate, StreamOutputQueryScope},
    },
};
use std::{cell::RefCell, collections::BTreeMap, ops::Range, rc::Rc};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QueryHeapType {
    Occlusion,
    Timestamp,
    PipelineStatistics,
    PipelineStatistics1,
    StreamOutput,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QueryType {
    Occlusion,
    BinaryOcclusion,
    Timestamp,
    PipelineStatistics,
    PipelineStatistics1,
    StreamOutput(u8),
}

impl QueryType {
    fn heap(self) -> QueryHeapType {
        match self {
            Self::Occlusion | Self::BinaryOcclusion => QueryHeapType::Occlusion,
            Self::Timestamp => QueryHeapType::Timestamp,
            Self::PipelineStatistics => QueryHeapType::PipelineStatistics,
            Self::PipelineStatistics1 => QueryHeapType::PipelineStatistics1,
            Self::StreamOutput(_) => QueryHeapType::StreamOutput,
        }
    }
}

impl QueryHeapType {
    fn stride(self) -> u32 {
        match self {
            Self::Occlusion | Self::Timestamp => 8,
            Self::PipelineStatistics => PipelineStatistics::SIZE as u32,
            Self::PipelineStatistics1 => PipelineStatistics::SIZE as u32 + 3 * 8,
            Self::StreamOutput => 16,
        }
    }
}

struct Heap {
    device: Owner,
    kind: QueryHeapType,
    count: u32,
    results: RefCell<BTreeMap<u32, (QueryType, BufferMemory)>>,
    charge: Rc<AllocationCharge>,
}

#[derive(Clone)]
pub struct QueryHeap(Rc<Heap>);

impl Device {
    pub fn create_query_heap(
        &self,
        kind: QueryHeapType,
        count: u32,
        node_mask: u32,
    ) -> Result<QueryHeap> {
        self.check_live()?;
        if count == 0 || node_mask > 1 {
            return Err(Error::INVALID_ARGUMENT);
        }
        let bytes = u64::from(count) * u64::from(kind.stride());
        if bytes > self.buffer_limit() {
            return Err(Error::OUT_OF_MEMORY);
        }
        let charge = self.dxgi_device().adapter().charge(self.process(), bytes)?;
        Ok(QueryHeap(Rc::new(Heap {
            device: self.owner(),
            kind,
            count,
            results: RefCell::default(),
            charge: Rc::new(charge),
        })))
    }
}

type Key = (usize, u32);
impl QueryHeap {
    pub(crate) fn residency(&self) -> &Rc<AllocationCharge> {
        &self.0.charge
    }

    fn key(&self, index: u32) -> Key {
        (Rc::as_ptr(&self.0) as usize, index)
    }

    fn check(&self, list: &CommandList, kind: QueryType, index: u32) -> Result<()> {
        if !self.0.device.same_device(list.device())
            || self.0.kind != kind.heap()
            || index >= self.0.count
            || matches!(kind, QueryType::StreamOutput(4..))
            || !(list.kind() == QueueType::Direct
                || list.kind() == QueueType::Compute && kind == QueryType::Timestamp)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(())
    }
}

pub(super) enum Operation {
    Begin(QueryHeap, QueryType, u32),
    End(QueryHeap, QueryType, u32),
    Resolve(QueryHeap, QueryType, Range<u32>, Buffer, u32),
    Predication(Option<(Buffer, u32, bool)>),
}

#[derive(Default)]
pub(super) struct Recording(BTreeMap<Key, QueryType>);
impl Recording {
    pub(super) fn finished(&self) -> bool {
        self.0.is_empty()
    }
}

impl CommandList {
    pub fn begin_query(&mut self, heap: &QueryHeap, kind: QueryType, index: u32) {
        if heap.check(self, kind, index).is_err()
            || kind == QueryType::Timestamp
            || self.open_queries.0.insert(heap.key(index), kind).is_some()
        {
            self.defer_error(Error::INVALID_ARGUMENT);
            return;
        }
        self.record(Ok(Command::Query(Operation::Begin(
            heap.clone(),
            kind,
            index,
        ))));
    }
    pub fn end_query(&mut self, heap: &QueryHeap, kind: QueryType, index: u32) {
        if heap.check(self, kind, index).is_err()
            || kind != QueryType::Timestamp
                && self.open_queries.0.remove(&heap.key(index)) != Some(kind)
        {
            self.defer_error(Error::INVALID_ARGUMENT);
            return;
        }
        self.record(Ok(Command::Query(Operation::End(
            heap.clone(),
            kind,
            index,
        ))));
    }
    pub fn resolve_query_data(
        &mut self,
        heap: &QueryHeap,
        kind: QueryType,
        slots: Range<u32>,
        target: &Buffer,
        offset: u32,
    ) {
        self.record((|| {
            if slots.is_empty()
                || slots.end > heap.0.count
                || !self.device().same_device(target.device())
                || !offset.is_multiple_of(8)
                || target.heap_type() == HeapType::Upload
                || self
                    .open_queries
                    .0
                    .range(heap.key(slots.start)..heap.key(slots.end))
                    .next()
                    .is_some()
            {
                return Err(Error::INVALID_ARGUMENT);
            }
            heap.check(self, kind, slots.start)?;
            let size = (slots.end - slots.start)
                .checked_mul(kind.heap().stride())
                .ok_or(Error::INVALID_ARGUMENT)?;
            let start = target.offset(offset, size)?;
            Ok(Command::Query(Operation::Resolve(
                heap.clone(),
                kind,
                slots,
                target.clone(),
                start,
            )))
        })())
    }

    /// The comparison is the skip condition. Buffer contents are captured
    /// when the command executes, including both halves of the 64-bit word.
    pub fn set_predication(&mut self, buffer: Option<&Buffer>, offset: u32, skip_nonzero: bool) {
        self.record((|| {
            if self.kind() == QueueType::Bundle || !offset.is_multiple_of(8) {
                return Err(Error::INVALID_ARGUMENT);
            }
            let value = if let Some(buffer) = buffer {
                if !self.device().same_device(buffer.device()) {
                    return Err(Error::INVALID_ARGUMENT);
                }
                Some((buffer.clone(), buffer.offset(offset, 8)?, skip_nonzero))
            } else {
                None
            };
            Ok(Command::Query(Operation::Predication(value)))
        })())
    }
}

/// Earlier EndQuery writes in this group are visible to resolve validation,
/// but are not published until the complete group passes its state checks.
#[derive(Default)]
pub(super) struct Pending {
    writes: BTreeMap<Key, QueryType>,
    pub open: usize,
    pipeline: usize,
}

impl Pending {
    pub(super) fn validate_mesh(&self, renderer: &impl Renderer) -> Result<()> {
        if self.pipeline != 0 && !renderer.supports_mesh_statistics() {
            return Err(Error::UNSUPPORTED);
        }
        Ok(())
    }
}

impl Operation {
    pub(super) fn validate<'a>(
        &'a self,
        renderer: &impl Renderer,
        states: &mut GroupStates<'a>,
        pending: &mut Pending,
    ) -> Result<()> {
        if let Self::Begin(heap, ..) | Self::End(heap, ..) | Self::Resolve(heap, ..) = self
            && !heap.residency().resident()
        {
            return Err(Error::INVALID_CALL);
        }
        match self {
            Self::Begin(_, kind, _) => {
                let supported = match kind {
                    QueryType::Occlusion => renderer.supports_counted_occlusion(),
                    QueryType::BinaryOcclusion => renderer.supports_occlusion_predicates(),
                    QueryType::PipelineStatistics | QueryType::PipelineStatistics1 => {
                        renderer.supports_pipeline_statistics()
                    }
                    QueryType::StreamOutput(_) => true,
                    QueryType::Timestamp => false,
                };
                if !supported {
                    return Err(Error::UNSUPPORTED);
                }
                pending.open += 1;
                if matches!(
                    kind,
                    QueryType::PipelineStatistics | QueryType::PipelineStatistics1
                ) {
                    pending.pipeline += 1;
                }
            }
            Self::End(heap, kind, index) => {
                if *kind == QueryType::Timestamp {
                    if renderer.timestamp_frequency().is_none() {
                        return Err(Error::UNSUPPORTED);
                    }
                } else {
                    pending.open -= 1;
                    if matches!(
                        kind,
                        QueryType::PipelineStatistics | QueryType::PipelineStatistics1
                    ) {
                        pending.pipeline -= 1;
                    }
                }
                pending.writes.insert(heap.key(*index), *kind);
            }
            Self::Resolve(heap, kind, slots, target, _) => {
                let results = heap.0.results.borrow();
                for i in slots.clone() {
                    if pending
                        .writes
                        .get(&heap.key(i))
                        .or_else(|| results.get(&i).map(|v| &v.0))
                        != Some(kind)
                    {
                        return Err(Error::INVALID_ARGUMENT);
                    }
                }
                states.access_buffer(target, S::COPY_DEST)?;
            }
            Self::Predication(Some((source, offset, _))) => {
                let state = if source.heap_type() == HeapType::Readback {
                    S::COPY_DEST
                } else {
                    S::INDIRECT_ARGUMENT
                };
                states.access_buffer_range(source, state, *offset..offset + 8)?;
            }
            Self::Predication(None) => {}
        }
        Ok(())
    }

    pub(super) fn encode(
        &self,
        renderer: &mut impl Renderer,
        active: &mut Active,
        deliver: &mut impl FnMut(BlitCompletion),
    ) -> Result<()> {
        match self {
            Self::Begin(heap, kind, index) => active.begin(heap.key(*index), *kind),
            Self::End(heap, kind, index) => {
                let result = if *kind == QueryType::Timestamp {
                    renderer.timestamp_buffer()?
                } else {
                    active.end(renderer, heap.key(*index), *kind)?
                };
                heap.0.results.borrow_mut().insert(*index, (*kind, result));
            }
            Self::Resolve(heap, kind, slots, target, offset) => {
                let mut dst = *offset;
                let padding = (*kind == QueryType::BinaryOcclusion)
                    .then(|| BufferMemory::new(Rc::from([0; 4])));
                for i in slots.clone() {
                    let source = heap
                        .0
                        .results
                        .borrow()
                        .get(&i)
                        .ok_or(Error::INVALID_ARGUMENT)?
                        .1
                        .clone();
                    renderer.copy_modern_buffer(&source, 0, target.memory(), dst, source.size())?;
                    if let Some(high) = &padding {
                        renderer.copy_modern_buffer(high, 0, target.memory(), dst + 4, 4)?;
                    }
                    dst += kind.heap().stride();
                }
                target.publish_mapped(renderer, *offset..dst, deliver)?;
            }
            Self::Predication(value) => {
                active.predicate = if let Some((source, offset, skip)) = value {
                    let scope = renderer.predicate_scope(source.memory(), *offset)?;
                    let result = crate::graphics::GpuPredicate::default();
                    if let Some(bytes) = scope.cpu_contents() {
                        result.finish(Ok(bytes.iter().any(|v| *v != 0)))
                    }
                    Some(Predicate {
                        scope,
                        value: *skip,
                        result,
                    })
                } else {
                    None
                }
            }
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Active {
    started: BTreeMap<Key, BufferMemory>,
    pub counts: Vec<BufferMemory>,
    pub binary: Vec<BufferMemory>,
    pub pipeline: Vec<BufferMemory>,
    // Parallel prefixes of pipeline. Materialize only on a mesh dispatch
    // and retain each generation until its own EndQuery.
    pub mesh: Vec<BufferMemory>,
    pub amplification: Vec<BufferMemory>,
    pub streams: Vec<StreamOutputQueryScope>,
    pub predicate: Option<Predicate>,
}

impl Active {
    pub(super) fn for_mesh(&mut self) -> &Self {
        let scope = || BufferMemory::zeroed(PipelineStatistics::SIZE as u32);
        self.mesh.resize_with(self.pipeline.len(), scope);
        self.amplification.resize_with(self.pipeline.len(), scope);
        self
    }

    fn begin(&mut self, key: Key, kind: QueryType) {
        let size = match kind {
            QueryType::BinaryOcclusion => 4,
            QueryType::PipelineStatistics1 => PipelineStatistics::SIZE as u32,
            _ => kind.heap().stride(),
        };
        let memory = BufferMemory::new(vec![0; size as usize].into());
        self.started.insert(key, memory.clone());
        match kind {
            QueryType::Occlusion => self.counts.push(memory),
            QueryType::BinaryOcclusion => self.binary.push(memory),
            QueryType::PipelineStatistics | QueryType::PipelineStatistics1 => {
                self.pipeline.push(memory)
            }
            QueryType::StreamOutput(stream) => self.streams.push(StreamOutputQueryScope {
                memory,
                stream: Some(stream),
                overflow: false,
            }),
            QueryType::Timestamp => unreachable!(),
        }
    }
    fn end(
        &mut self,
        renderer: &mut impl Renderer,
        key: Key,
        kind: QueryType,
    ) -> Result<BufferMemory> {
        let memory = self.started.remove(&key).ok_or(Error::INVALID_ARGUMENT)?;
        let keep = |m: &BufferMemory| m.id() != memory.id();
        match kind {
            QueryType::Occlusion => self.counts.retain(keep),
            QueryType::BinaryOcclusion => self.binary.retain(keep),
            QueryType::PipelineStatistics | QueryType::PipelineStatistics1 => {
                let index = self
                    .pipeline
                    .iter()
                    .position(|m| !keep(m))
                    .ok_or(Error::INVALID_ARGUMENT)?;
                self.pipeline.remove(index);
                if index < self.mesh.len() {
                    let result = BufferMemory::zeroed(kind.heap().stride());
                    renderer.resolve_mesh_statistics(
                        &memory,
                        &self.amplification.remove(index),
                        &self.mesh.remove(index),
                        &result,
                    )?;
                    return Ok(result);
                }
                if kind == QueryType::PipelineStatistics1 {
                    let result = BufferMemory::zeroed(kind.heap().stride());
                    renderer.copy_modern_buffer(&memory, 0, &result, 0, memory.size())?;
                    return Ok(result);
                }
            }
            QueryType::StreamOutput(_) => self.streams.retain(|s| keep(&s.memory)),
            QueryType::Timestamp => unreachable!(),
        }
        Ok(memory)
    }
}
