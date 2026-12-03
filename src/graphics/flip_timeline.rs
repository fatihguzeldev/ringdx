use std::collections::{TryReserveError, VecDeque};

/// A virtual flip timeline consumes accepted frames at compositor opportunities.
pub(crate) struct FlipTimeline<T> {
    queue: VecDeque<(u8, T)>,
    remaining: u8,
}

impl<T> Default for FlipTimeline<T> {
    fn default() -> Self {
        Self {
            queue: VecDeque::new(),
            remaining: 0,
        }
    }
}

impl<T> FlipTimeline<T> {
    pub fn reserve(&mut self) -> Result<(), TryReserveError> {
        self.queue.try_reserve(1)
    }

    pub fn push(&mut self, interval: u8, frame: T) {
        self.queue.push_back((interval, frame));
    }

    pub fn is_idle(&self) -> bool {
        self.queue.is_empty() && self.remaining == 0
    }

    pub fn cancel(&mut self) -> VecDeque<(u8, T)> {
        self.remaining = 0;
        std::mem::take(&mut self.queue)
    }

    pub fn step(&mut self, mut skip: impl FnMut(T)) -> Option<T> {
        self.remaining = self.remaining.saturating_sub(1);
        if self.remaining != 0 && !self.queue.iter().any(|(interval, _)| *interval == 0) {
            return None;
        }
        while self.queue.len() > 1 && self.queue[0].0 == 0 {
            skip(self.queue.pop_front().unwrap().1);
        }
        let (interval, frame) = self.queue.pop_front()?;
        self.remaining = interval.max(1);
        Some(frame)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn later_flips_cancel_delays_and_skip_obsolete_zero_interval_frames() {
        let mut timeline = FlipTimeline::default();
        for (interval, frame) in [(3, 'A'), (0, 'B'), (0, 'C'), (1, 'D'), (0, 'E')] {
            timeline.reserve().unwrap();
            timeline.push(interval, frame);
        }
        let mut skipped = Vec::new();
        let shown: Vec<_> = (0..5)
            .filter_map(|_| timeline.step(|frame| skipped.push(frame)))
            .collect();
        assert_eq!(shown, ['A', 'D', 'E']);
        assert_eq!(skipped, ['B', 'C']);
        assert!(timeline.is_idle());
    }

    #[test]
    fn positive_intervals_hold_and_restart_cancels_only_waiting_frames() {
        let mut timeline = FlipTimeline::default();
        for (interval, frame) in [(3, 'A'), (2, 'B')] {
            timeline.reserve().unwrap();
            timeline.push(interval, frame);
        }
        assert_eq!(timeline.step(|_| unreachable!()), Some('A'));
        assert_eq!(timeline.step(|_| unreachable!()), None);
        assert_eq!(timeline.step(|_| unreachable!()), None);
        assert_eq!(timeline.step(|_| unreachable!()), Some('B'));
        timeline.push(1, 'C');
        assert_eq!(timeline.cancel(), [(1, 'C')]);
        timeline.push(1, 'D');
        assert_eq!(timeline.step(|_| unreachable!()), Some('D'));
    }
}
