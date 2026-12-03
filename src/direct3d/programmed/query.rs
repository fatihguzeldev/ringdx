use super::*;
use crate::graphics::{BlitCompletion, Renderer};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum QueryType {
    Event = 8,
    Occlusion = 9,
    Timestamp = 10,
    TimestampDisjoint = 11,
    TimestampFrequency = 12,
}
impl QueryType {
    pub fn result_bytes(self) -> u32 {
        match self {
            Self::Timestamp | Self::TimestampFrequency => 8,
            _ => 4,
        }
    }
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
    pub fn create_event_query(&self) -> Result<EventQuery> {
        self.live()?;
        if self.version == Version::D3d8 {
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum QueryIssue {
    Begin = 2,
    End = 1,
}
pub struct TimerQuery {
    owner: u64,
    generation: u64,
    kind: QueryType,
    state: TimerState,
}
impl TimerQuery {
    pub fn kind(&self) -> QueryType {
        self.kind
    }
}
enum TimerState {
    Signaled,
    Active(crate::graphics::GpuTimestamp),
    Ended {
        begin: Option<crate::graphics::GpuTimestamp>,
        end: crate::graphics::GpuTimestamp,
        frequency: u64,
    },
}
impl Device {
    pub fn query_supported(&self, r: &impl Renderer, kind: QueryType) -> bool {
        self.version != Version::D3d8
            && match kind {
                QueryType::Event => true,
                QueryType::Occlusion => false,
                QueryType::Timestamp
                | QueryType::TimestampDisjoint
                | QueryType::TimestampFrequency => r.timestamp_frequency().is_some(),
            }
    }
    pub fn create_timer_query(&self, r: &impl Renderer, kind: QueryType) -> Result<TimerQuery> {
        self.live()?;
        if !matches!(
            kind,
            QueryType::Timestamp | QueryType::TimestampDisjoint | QueryType::TimestampFrequency
        ) || !self.query_supported(r, kind)
        {
            return Err(Error::NOT_AVAILABLE);
        }
        Ok(TimerQuery {
            owner: self.owner,
            generation: self.generation,
            kind,
            state: TimerState::Signaled,
        })
    }
    pub fn issue_timer(
        &self,
        r: &mut impl Renderer,
        q: &mut TimerQuery,
        issue: QueryIssue,
    ) -> Result<()> {
        self.live()?;
        if q.owner != self.owner || q.generation != self.generation {
            return Err(Error::INVALID_CALL);
        }
        let hz = r.timestamp_frequency().ok_or(Error::NOT_AVAILABLE)?;
        match (q.kind, issue) {
            (QueryType::TimestampDisjoint, QueryIssue::Begin) => {
                q.state = TimerState::Active(r.timestamp()?)
            }
            (QueryType::TimestampDisjoint, QueryIssue::End) => {
                let TimerState::Active(begin) = &q.state else {
                    return Err(Error::INVALID_CALL);
                };
                q.state = TimerState::Ended {
                    begin: Some(begin.clone()),
                    end: r.timestamp()?,
                    frequency: hz,
                }
            }
            (QueryType::Timestamp | QueryType::TimestampFrequency, QueryIssue::End) => {
                q.state = TimerState::Ended {
                    begin: None,
                    end: r.timestamp()?,
                    frequency: hz,
                }
            }
            _ => return Err(Error::INVALID_CALL),
        };
        Ok(())
    }
    pub fn timer_data(&self, q: &TimerQuery, output: Option<&mut [u8]>) -> Result<bool> {
        self.live()?;
        let size = q.kind.result_bytes() as usize;
        if q.owner != self.owner
            || q.generation != self.generation
            || output.as_ref().is_some_and(|v| v.len() != size)
        {
            return Err(Error::INVALID_CALL);
        }
        let value = match &q.state {
            TimerState::Signaled => 0,
            TimerState::Active(_) => return Ok(false),
            TimerState::Ended {
                begin,
                end,
                frequency,
            } => {
                if let Some(error) = end
                    .error()
                    .or_else(|| begin.as_ref().and_then(|b| b.error()))
                {
                    return Err(error.into());
                }
                if !end.ready() || begin.as_ref().is_some_and(|b| !b.ready()) {
                    return Ok(false);
                }
                if output.is_none() {
                    return Ok(true);
                }
                match q.kind {
                    QueryType::Timestamp => {
                        let Some(t) = end.read().transpose()? else {
                            return Ok(false);
                        };
                        t
                    }
                    QueryType::TimestampFrequency => *frequency,
                    QueryType::TimestampDisjoint => {
                        let t = end.read().transpose()?;
                        let first = begin.as_ref().and_then(|b| b.read()).transpose()?;
                        let Some((last, first)) = t.zip(first) else {
                            return Ok(false);
                        };
                        u64::from(last < first)
                    }
                    _ => return Err(Error::INVALID_CALL),
                }
            }
        };
        if let Some(out) = output {
            out.copy_from_slice(&value.to_le_bytes()[..size])
        }
        Ok(true)
    }
}
