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
            state: EventState::Complete,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graphics::{Clear, Draw, PixelFormat, RenderError};
    struct Queue(BlitCompletion);
    impl Renderer for Queue {
        fn blit_completion(&mut self) -> std::result::Result<Option<BlitCompletion>, RenderError> {
            Ok(Some(self.0.clone()))
        }
        fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
            Ok(())
        }
        fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
            Ok(())
        }
    }
    #[test]
    fn event_queries_only_write_ready_results() {
        let p = PresentationParameters::windowed(2, 2, PixelFormat::Argb8888);
        let mut d = Factory::new(Version::D3d9).create_device(1, 1, p).unwrap();
        let mut q = d.create_event_query().unwrap();
        assert!(d.event_data(&mut q, None).unwrap());
        let mut fence = Queue(Default::default());
        d.issue_event(&mut fence, &mut q).unwrap();
        let mut result = [0xcd; 4];
        assert!(!d.event_data(&mut q, Some(&mut result)).unwrap());
        assert_eq!(result, [0xcd; 4]);
        fence.0.complete();
        assert!(d.event_data(&mut q, Some(&mut result)).unwrap());
        assert_eq!(result, 1u32.to_le_bytes());
        d.reset(1, p).unwrap();
        assert_eq!(d.event_data(&mut q, None), Err(Error::INVALID_CALL));
    }
}
