use super::{Error, Result};
use std::collections::VecDeque;

pub(super) trait Marker: Clone {
    fn ready(&self) -> bool;

    fn observe(&self) {}
}

#[derive(Clone)]
pub(super) struct Issued<M> {
    sequence: u64,
    marker: M,
}

impl<M> Issued<M> {
    pub(super) fn marker(&self) -> &M {
        &self.marker
    }
}

pub(super) struct Order<M> {
    next: u64,
    pending: VecDeque<Issued<M>>,
}

impl<M> Default for Order<M> {
    fn default() -> Self {
        Self {
            next: 0,
            pending: VecDeque::new(),
        }
    }
}

impl<M: Marker> Order<M> {
    pub(super) fn reserve(&mut self) -> Result<()> {
        self.retire();
        if self.next == u64::MAX {
            return Err(Error::OUT_OF_MEMORY);
        }
        self.pending
            .try_reserve(1)
            .map_err(|_| Error::OUT_OF_MEMORY)
    }

    pub(super) fn issue(&mut self, marker: M) -> Issued<M> {
        let issued = Issued {
            sequence: self.next,
            marker,
        };
        self.next += 1;
        self.pending.push_back(issued.clone());
        issued
    }

    pub(super) fn visible<'a>(&mut self, issued: &'a Issued<M>) -> Option<&'a M> {
        issued.marker.observe();
        self.available(issued).then_some(&issued.marker)
    }

    pub(super) fn available(&mut self, issued: &Issued<M>) -> bool {
        self.retire();
        self.pending
            .front()
            .is_none_or(|first| first.sequence > issued.sequence)
    }

    fn retire(&mut self) {
        while self.pending.front().is_some_and(|next| next.marker.ready()) {
            self.pending.pop_front();
        }
    }
}
