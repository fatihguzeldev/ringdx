#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disjoint_checks_gpu_values_in_issue_order_and_waits_for_all_mappings() {
        let mut store = QueryStore::with_timestamps(Some(1_000_000_000));
        let mut gpu = Graphics::new();
        let owner = Handle(2);
        let timer = store
            .create(owner, 1, QueryKind::TimestampDisjoint)
            .unwrap();
        let stamp = store.create(owner, 1, QueryKind::Timestamp).unwrap();
        store.issue(timer, 1, ISSUE_BEGIN, &mut gpu).unwrap();
        store.issue(stamp, 1, ISSUE_END, &mut gpu).unwrap();
        store.issue(timer, 1, ISSUE_END, &mut gpu).unwrap();
        let markers = gpu.take_commands();
        let [
            Command::Timestamp(a),
            Command::Timestamp(b),
            Command::Timestamp(c),
        ] = &markers[..]
        else {
            panic!()
        };
        gpu.complete_through(gpu.sequence());
        c.complete(Some(23));
        a.complete(Some(25));
        assert_eq!(
            store
                .poll(timer, 1, DeviceStatus::Operational, 4, 0, &mut gpu)
                .unwrap()
                .hresult,
            1
        );
        b.complete(Some(25));
        assert_eq!(
            store
                .poll(timer, 1, DeviceStatus::Operational, 4, 0, &mut gpu)
                .unwrap()
                .data,
            Some(1)
        );
    }

    #[test]
    fn timed_issues_keep_their_own_64_bit_result() {
        let mut store = QueryStore::with_timestamps(Some(1_000_000_000));
        let mut gpu = Graphics::new();
        let query = store.create(Handle(7), 1, QueryKind::Timestamp).unwrap();
        for _ in 0..2 {
            store.issue(query, 1, ISSUE_END, &mut gpu).unwrap();
        }
        let issued = gpu.take_commands();
        let [Command::Timestamp(first), Command::Timestamp(second)] = &issued[..] else {
            panic!()
        };
        gpu.complete_through(gpu.sequence());
        first.complete(Some(17));
        assert_eq!(
            store
                .poll_value(query, 1, DeviceStatus::Operational, 8, 1, &mut gpu)
                .unwrap()
                .hresult,
            1
        );
        assert!(gpu.take_flush_requested());
        second.complete(Some(u64::MAX - 4));
        assert_eq!(
            store
                .poll_value(query, 1, DeviceStatus::Operational, 8, 0, &mut gpu)
                .unwrap()
                .data,
            Some(u64::MAX - 4)
        );
        assert_eq!(
            store
                .poll_value(query, 1, DeviceStatus::Operational, 4, 0, &mut gpu)
                .unwrap_err(),
            Error::INVALID_CALL
        );
        assert!(!QueryStore::default().supports(QueryKind::Timestamp));
    }

    #[test]
    fn event_finishes_at_its_own_latest_fence() {
        let mut queries = QueryStore::default();
        let mut graphics = Graphics::new();
        let query = queries.create(Handle(1), 1, QueryKind::Event).unwrap();
        queries.issue(query, 1, ISSUE_END, &mut graphics).unwrap();
        let abandoned = graphics.sequence();
        queries.issue(query, 1, ISSUE_END, &mut graphics).unwrap();
        graphics.complete_through(abandoned);

        let pending = queries
            .poll(query, 1, DeviceStatus::Operational, 4, 0, &mut graphics)
            .unwrap();
        assert_eq!(
            pending,
            QueryData {
                hresult: 1,
                data: None
            }
        );
        graphics.complete_through(graphics.sequence());
        let complete = queries
            .poll(query, 1, DeviceStatus::Operational, 4, 0, &mut graphics)
            .unwrap();
        assert_eq!(
            complete,
            QueryData {
                hresult: 0,
                data: Some(1)
            }
        );
    }

    #[test]
    fn invalid_sizes_flags_generations_and_released_queries_are_rejected() {
        let mut queries = QueryStore::default();
        let mut graphics = Graphics::new();
        let owner = Handle(1);
        let query = queries.create(owner, 3, QueryKind::Event).unwrap();

        assert!(queries.issue(query, 3, ISSUE_BEGIN, &mut graphics).is_err());
        assert_eq!(graphics.sequence(), 0);
        assert!(
            queries
                .poll(query, 3, DeviceStatus::Operational, 3, 0, &mut graphics)
                .is_err()
        );
        assert!(
            queries
                .poll(query, 3, DeviceStatus::Operational, 4, 2, &mut graphics)
                .is_err()
        );
        assert!(
            queries
                .poll(query, 4, DeviceStatus::Operational, 4, 0, &mut graphics)
                .is_err()
        );
        assert_eq!(
            queries
                .poll(query, 3, DeviceStatus::Operational, 0, 0, &mut graphics)
                .unwrap()
                .data,
            None
        );

        assert_eq!(queries.retain(query), Some(2));
        assert_eq!(queries.release(query), Some(1));
        queries.remove_device(owner);
        assert_eq!(queries.release(query), None);
    }

    #[test]
    fn occlusion_brackets_are_scoped_and_abandoned_issue_does_not_reappear() {
        let mut queries = QueryStore::default();
        let mut graphics = Graphics::new();
        let owner = Handle(1);
        let generation = 1;
        let query = queries
            .create(owner, generation, QueryKind::Occlusion)
            .unwrap();
        queries
            .issue(query, generation, ISSUE_BEGIN, &mut graphics)
            .unwrap();
        assert_eq!(queries.active_occlusion(owner).len(), 1);
        assert!(queries.active_occlusion(Handle(2)).is_empty());
        assert_eq!(
            queries.poll(
                query,
                generation,
                DeviceStatus::Operational,
                4,
                GET_DATA_FLUSH,
                &mut graphics
            ),
            Err(Error::INVALID_CALL)
        );
        queries
            .issue(query, generation, ISSUE_BEGIN, &mut graphics)
            .unwrap();
        assert_eq!(queries.active_occlusion(owner).len(), 1);
        queries
            .issue(query, generation, ISSUE_END, &mut graphics)
            .unwrap();
        assert!(queries.active_occlusion(owner).is_empty());
        let pending = queries
            .poll(
                query,
                generation,
                DeviceStatus::Operational,
                4,
                GET_DATA_FLUSH,
                &mut graphics,
            )
            .unwrap();
        assert_eq!(
            pending,
            QueryData {
                hresult: 1,
                data: None
            }
        );
        assert!(graphics.take_flush_requested());
        graphics.complete_through(graphics.sequence());
        let completed = queries
            .poll(
                query,
                generation,
                DeviceStatus::Operational,
                4,
                0,
                &mut graphics,
            )
            .unwrap();
        assert_eq!(
            completed,
            QueryData {
                hresult: 0,
                data: Some(0)
            }
        );

        queries
            .issue(query, generation, ISSUE_BEGIN, &mut graphics)
            .unwrap();
        queries.reset_device(owner, generation + 1, false);
        assert!(queries.active_occlusion(owner).is_empty());
        assert_eq!(
            queries.issue(query, generation + 1, ISSUE_END, &mut graphics),
            Err(Error::INVALID_CALL)
        );
    }
}

use std::collections::{HashMap, VecDeque};

use serde::{Deserialize, Serialize};

use crate::graphics::{Arena, Command, Graphics, Occlusion, Timestamp};

use super::{DeviceStatus, Error, Handle};

const ISSUE_END: u32 = 1;
const ISSUE_BEGIN: u32 = 2;
const GET_DATA_FLUSH: u32 = 1;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum QueryKind {
    #[serde(alias = "vertex_cache")]
    Vcache,
    ResourceManager,
    VertexStats,
    Event,
    Occlusion,
    Timestamp,
    TimestampDisjoint,
    TimestampFreq,
    PipelineTimings,
    InterfaceTimings,
    VertexTimings,
    PixelTimings,
    BandwidthTimings,
    CacheUtilization,
    MemoryPressure,
}

impl QueryKind {
    pub(super) fn size(self) -> u32 {
        if matches!(self, Self::Timestamp | Self::TimestampFreq) {
            8
        } else {
            4
        }
    }

    pub fn supported(self) -> bool {
        matches!(self, Self::Event | Self::Occlusion)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct QueryData {
    pub hresult: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<u32>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct WideQueryData {
    pub hresult: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<u64>,
}

pub(super) struct Query {
    pub owner: Handle,
    generation: u64,
    pub kind: QueryKind,
    state: QueryState,
    refs: u32,
}

enum QueryState {
    Idle,
    Building(Occlusion),
    Timing(DisjointWindow),
    Disjoint {
        fence: u64,
        window: DisjointWindow,
    },
    Timestamp {
        fence: u64,
        token: Timestamp,
    },
    Issued {
        fence: u64,
        occlusion: Option<Occlusion>,
    },
}

#[derive(Default)]
struct DisjointWindow {
    pending: VecDeque<Timestamp>,
    last: Option<u64>,
    disjoint: bool,
    failed: bool,
}
impl DisjointWindow {
    // Keep completed ordered samples as a summary. GPU callbacks for later batches
    // may fire first, so only retire the contiguous prefix.
    fn push(&mut self, token: Timestamp) {
        while let Some(value) = self.pending.front().and_then(Timestamp::result) {
            self.pending.pop_front();
            if let Some(value) = value {
                self.disjoint |= self.last.is_some_and(|last| value < last);
                self.last = Some(value);
            } else {
                self.failed = true;
            }
        }
        self.pending.push_back(token);
    }
    fn result(&self) -> Result<Option<u64>, Error> {
        if self.failed {
            return Err(Error::DRIVER_INTERNAL_ERROR);
        }
        let mut last = self.last;
        let mut disjoint = self.disjoint;
        for token in &self.pending {
            match token.result() {
                None => return Ok(None),
                Some(None) => return Err(Error::DRIVER_INTERNAL_ERROR),
                Some(Some(v)) => {
                    disjoint |= last.is_some_and(|previous| v < previous);
                    last = Some(v);
                }
            }
        }
        Ok(Some(u64::from(disjoint)))
    }
}

#[derive(Default)]
pub(super) struct QueryStore {
    timestamp_frequency: Option<u64>,
    arena: Arena<Query>,
    active: HashMap<Handle, Vec<(Handle, Occlusion)>>,
    timing: HashMap<Handle, Vec<Handle>>,
}

impl QueryStore {
    pub(super) fn with_timestamps(frequency: Option<u64>) -> Self {
        Self {
            timestamp_frequency: frequency.filter(|f| *f != 0),
            ..Self::default()
        }
    }
    pub(super) fn supports(&self, kind: QueryKind) -> bool {
        kind.supported()
            || self.timestamp_frequency.is_some()
                && matches!(
                    kind,
                    QueryKind::Timestamp | QueryKind::TimestampFreq | QueryKind::TimestampDisjoint
                )
    }

    pub fn create(
        &mut self,
        owner: Handle,
        generation: u64,
        kind: QueryKind,
    ) -> Result<Handle, Error> {
        if !self.supports(kind) {
            return Err(Error::NOT_AVAILABLE);
        }
        Ok(Handle(self.arena.insert(Query {
            owner,
            generation,
            kind,
            state: QueryState::Idle,
            refs: 1,
        })))
    }

    pub fn query(&self, handle: Handle) -> Result<&Query, Error> {
        self.arena.get(handle.0).ok_or(Error::INVALID_CALL)
    }

    pub fn retain(&mut self, handle: Handle) -> Option<u32> {
        let query = self.arena.get_mut(handle.0)?;
        query.refs = query.refs.checked_add(1)?;
        Some(query.refs)
    }

    pub fn release(&mut self, handle: Handle) -> Option<u32> {
        let query = self.arena.get_mut(handle.0)?;
        query.refs -= 1;
        let refs = query.refs;
        if refs == 0 {
            let owner = query.owner;
            self.arena.remove(handle.0);
            self.remove_active(owner, handle);
            self.remove_timer(owner, handle);
        }
        Some(refs)
    }

    pub fn has_device(&self, owner: Handle) -> bool {
        self.arena.iter().any(|(_, query)| query.owner == owner)
    }

    pub fn remove_device(&mut self, owner: Handle) {
        self.active.remove(&owner);
        self.timing.remove(&owner);
        let owned: Vec<_> = self
            .arena
            .iter()
            .filter_map(|(id, query)| (query.owner == owner).then_some(id))
            .collect();
        for id in owned {
            self.arena.remove(id);
        }
    }

    pub fn reset_device(&mut self, owner: Handle, generation: u64, preserve: bool) {
        if !preserve {
            self.active.remove(&owner);
            self.timing.remove(&owner);
            return;
        }
        let retained: Vec<_> = self
            .arena
            .iter()
            .filter(|(_, query)| query.owner == owner && query.generation == generation - 1)
            .map(|(id, _)| id)
            .collect();
        for id in retained {
            self.arena.get_mut(id).expect("collected query").generation = generation;
        }
    }

    pub fn active_occlusion(&self, owner: Handle) -> Vec<Occlusion> {
        self.active.get(&owner).map_or_else(Vec::new, |active| {
            active.iter().map(|(_, token)| token.clone()).collect()
        })
    }

    fn remove_active(&mut self, owner: Handle, handle: Handle) {
        if let Some(active) = self.active.get_mut(&owner) {
            active.retain(|(id, _)| *id != handle);
            if active.is_empty() {
                self.active.remove(&owner);
            }
        }
    }

    fn remove_timer(&mut self, owner: Handle, id: Handle) {
        if let Some(timers) = self.timing.get_mut(&owner) {
            timers.retain(|handle| *handle != id);
            if timers.is_empty() {
                self.timing.remove(&owner);
            }
        }
    }
    fn timestamp(&mut self, owner: Handle, graphics: &mut Graphics) -> Timestamp {
        let token = Timestamp::default();
        graphics.record(Command::Timestamp(token.clone()));
        if let Some(timers) = self.timing.get(&owner) {
            for id in timers {
                if let QueryState::Timing(window) =
                    &mut self.arena.get_mut(id.0).expect("retained timer").state
                {
                    window.push(token.clone());
                }
            }
        }
        token
    }

    pub fn issue(
        &mut self,
        handle: Handle,
        generation: u64,
        flags: u32,
        graphics: &mut Graphics,
    ) -> Result<(), Error> {
        let query = self.arena.get_mut(handle.0).ok_or(Error::INVALID_CALL)?;
        if query.generation != generation {
            return Err(Error::INVALID_CALL);
        }
        let owner = query.owner;
        match (query.kind, flags) {
            (QueryKind::Occlusion, ISSUE_BEGIN) => {
                let token = Occlusion::new();
                query.state = QueryState::Building(token.clone());
                self.remove_active(owner, handle);
                self.active.entry(owner).or_default().push((handle, token));
            }
            (QueryKind::TimestampDisjoint, ISSUE_BEGIN) => {
                query.state = QueryState::Timing(Default::default());
                self.remove_timer(owner, handle);
                self.timing.entry(owner).or_default().push(handle);
                self.timestamp(owner, graphics);
            }
            (QueryKind::Timestamp, ISSUE_END) => {
                let token = self.timestamp(owner, graphics);
                self.arena.get_mut(handle.0).unwrap().state = QueryState::Timestamp {
                    fence: graphics.sequence(),
                    token,
                };
            }
            (QueryKind::TimestampDisjoint, ISSUE_END) => {
                if !matches!(query.state, QueryState::Timing(_)) {
                    return Err(Error::INVALID_CALL);
                }
                self.timestamp(owner, graphics);
                self.remove_timer(owner, handle);
                let query = self.arena.get_mut(handle.0).unwrap();
                let QueryState::Timing(window) =
                    std::mem::replace(&mut query.state, QueryState::Idle)
                else {
                    unreachable!()
                };
                query.state = QueryState::Disjoint {
                    fence: graphics.sequence(),
                    window,
                };
            }
            (QueryKind::Event | QueryKind::Occlusion | QueryKind::TimestampFreq, ISSUE_END) => {
                let occlusion = if query.kind == QueryKind::Occlusion {
                    Some(match &query.state {
                        QueryState::Building(token) => token.clone(),
                        _ => Occlusion::new(),
                    })
                } else {
                    None
                };
                graphics.record(Command::Fence);
                query.state = QueryState::Issued {
                    fence: graphics.sequence(),
                    occlusion,
                };
                self.remove_active(owner, handle);
            }
            _ => return Err(Error::INVALID_CALL),
        }
        Ok(())
    }

    pub fn poll(
        &self,
        handle: Handle,
        generation: u64,
        device: DeviceStatus,
        size: u32,
        flags: u32,
        graphics: &mut Graphics,
    ) -> Result<QueryData, Error> {
        let value = self.poll_value(handle, generation, device, size, flags, graphics)?;
        Ok(QueryData {
            hresult: value.hresult,
            data: value.data.map(|v| u32::try_from(v).unwrap_or(u32::MAX)),
        })
    }

    pub fn poll_value(
        &self,
        handle: Handle,
        generation: u64,
        device: DeviceStatus,
        size: u32,
        flags: u32,
        graphics: &mut Graphics,
    ) -> Result<WideQueryData, Error> {
        if flags & !GET_DATA_FLUSH != 0 {
            return Err(Error::INVALID_CALL);
        }
        let query = self.query(handle)?;
        if query.generation != generation || size != 0 && size < query.kind.size() {
            return Err(Error::INVALID_CALL);
        }
        let pending = WideQueryData {
            hresult: 1,
            data: None,
        };
        if device != DeviceStatus::Operational {
            if flags == GET_DATA_FLUSH {
                device.check()?;
            }
            return Ok(pending);
        }
        let data = match &query.state {
            // A newly created query is signaled with an undefined payload.
            QueryState::Idle => None,
            QueryState::Building(_) | QueryState::Timing(_) => return Err(Error::INVALID_CALL),
            QueryState::Disjoint { fence, window } => {
                let Some(value) = window
                    .result()?
                    .filter(|_| *fence <= graphics.completed_sequence())
                else {
                    if flags == GET_DATA_FLUSH {
                        graphics.request_flush();
                    }
                    return Ok(pending);
                };
                (size != 0).then_some(value)
            }
            QueryState::Timestamp { fence, token } => {
                if token.result() == Some(None) {
                    return Err(Error::DRIVER_INTERNAL_ERROR);
                }
                let Some(value) = token
                    .result()
                    .flatten()
                    .filter(|_| *fence <= graphics.completed_sequence())
                else {
                    if flags == GET_DATA_FLUSH {
                        graphics.request_flush();
                    }
                    return Ok(pending);
                };
                (size != 0).then_some(value)
            }
            QueryState::Issued { fence, occlusion } => {
                if occlusion.as_ref().is_some_and(Occlusion::failed) {
                    return Err(Error::DRIVER_INTERNAL_ERROR);
                }
                let samples = occlusion.as_ref().map_or(Some(1), Occlusion::samples);
                let Some(samples) = samples.filter(|_| *fence <= graphics.completed_sequence())
                else {
                    if flags == GET_DATA_FLUSH {
                        graphics.request_flush();
                    }
                    return Ok(pending);
                };
                (size != 0).then_some(match query.kind {
                    QueryKind::TimestampFreq => {
                        self.timestamp_frequency.ok_or(Error::NOT_AVAILABLE)?
                    }
                    _ => samples,
                })
            }
        };
        Ok(WideQueryData { hresult: 0, data })
    }
}
