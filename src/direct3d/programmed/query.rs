use super::*;
use crate::graphics::{BlitCompletion, Renderer};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QueryType {
    Event,
    Occlusion,
    Timestamp,
    TimestampFrequency,
    TimestampDisjoint,
}
pub struct EventQuery {
    owner: u64,
    generation: u64,
    state: EventState,
}
enum EventState {
    Idle,
    Pending(BlitCompletion),
    Complete,
}
impl Device {
    pub fn query_supported(&self, kind: QueryType) -> bool {
        self.version != Version::D3d8 && kind == QueryType::Event
    }
    pub fn create_event_query(&self) -> Result<EventQuery> {
        self.live()?;
        if !self.query_supported(QueryType::Event) {
            return Err(Error::NOT_AVAILABLE);
        }
        Ok(EventQuery {
            owner: self.owner,
            generation: self.generation,
            state: EventState::Idle,
        })
    }
    fn check_query(&self, q: &EventQuery) -> Result<()> {
        self.live()?;
        if q.owner != self.owner || q.generation != self.generation {
            return Err(Error::INVALID_CALL);
        }
        Ok(())
    }
    pub fn issue_event(&self, r: &mut impl Renderer, q: &mut EventQuery) -> Result<()> {
        self.check_query(q)?;
        let fence = r.blit_completion()?;
        q.state = match fence {
            Some(f) => EventState::Pending(f),
            None => EventState::Complete,
        };
        Ok(())
    }
    /// False corresponds to S_FALSE. Pending data does not change the caller's output.
    pub fn event_data(&self, q: &mut EventQuery, output: Option<&mut [u8]>) -> Result<bool> {
        self.check_query(q)?;
        if output.as_ref().is_some_and(|out| out.len() != 4) {
            return Err(Error::INVALID_CALL);
        }
        match &q.state {
            EventState::Idle => return Err(Error::INVALID_CALL),
            EventState::Pending(f) if !f.is_complete() => return Ok(false),
            _ => {}
        }
        q.state = EventState::Complete;
        if let Some(out) = output {
            out.copy_from_slice(&1u32.to_le_bytes())
        }
        Ok(true)
    }
}
