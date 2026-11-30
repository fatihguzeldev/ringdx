#[cfg(test)]
mod tests {
    use super::*;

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

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::graphics::{Arena, Command, Graphics, Occlusion};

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
    Issued {
        fence: u64,
        occlusion: Option<Occlusion>,
    },
}

#[derive(Default)]
pub(super) struct QueryStore {
    arena: Arena<Query>,
    active: HashMap<Handle, Vec<(Handle, Occlusion)>>,
}

impl QueryStore {
    pub fn create(
        &mut self,
        owner: Handle,
        generation: u64,
        kind: QueryKind,
    ) -> Result<Handle, Error> {
        if !kind.supported() {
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
        }
        Some(refs)
    }

    pub fn has_device(&self, owner: Handle) -> bool {
        self.arena.iter().any(|(_, query)| query.owner == owner)
    }

    pub fn remove_device(&mut self, owner: Handle) {
        self.active.remove(&owner);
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
            (QueryKind::Event | QueryKind::Occlusion, ISSUE_END) => {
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
        if flags & !GET_DATA_FLUSH != 0 || matches!(size, 1..=3) {
            return Err(Error::INVALID_CALL);
        }
        let query = self.query(handle)?;
        if query.generation != generation {
            return Err(Error::INVALID_CALL);
        }
        let pending = QueryData {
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
            QueryState::Building(_) => return Err(Error::INVALID_CALL),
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
                (size != 0).then_some(u32::try_from(samples).unwrap_or(u32::MAX))
            }
        };
        Ok(QueryData { hresult: 0, data })
    }
}
