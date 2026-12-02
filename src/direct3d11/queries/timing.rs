use super::{Device, Error, ImmediateContext, Result};
use crate::graphics::{GpuTimestamp, Renderer};
use std::{cell::RefCell, rc::Rc};

#[derive(Clone)]
pub struct TimestampQuery(Device, Rc<RefCell<Option<GpuTimestamp>>>);

#[derive(Clone)]
pub struct TimestampDisjointQuery(Device, Rc<RefCell<Interval>>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimestampDisjointData {
    pub frequency: u64,
    pub disjoint: bool,
}

enum Interval {
    Fresh,
    Active {
        first: GpuTimestamp,
        frequency: u64,
    },
    Pending {
        first: GpuTimestamp,
        last: GpuTimestamp,
        frequency: u64,
        changed_frequency: bool,
    },
}

impl TimestampQuery {
    pub fn device(&self) -> Device {
        self.0.clone()
    }
}

impl TimestampDisjointQuery {
    pub fn device(&self) -> Device {
        self.0.clone()
    }
}

impl Device {
    pub fn create_timestamp_query(&self) -> Result<TimestampQuery> {
        self.check_timestamp_support()?;
        Ok(TimestampQuery(self.clone(), Rc::new(RefCell::new(None))))
    }

    pub fn create_timestamp_disjoint_query(&self) -> Result<TimestampDisjointQuery> {
        self.check_timestamp_support()?;
        Ok(TimestampDisjointQuery(
            self.clone(),
            Rc::new(RefCell::new(Interval::Fresh)),
        ))
    }

    fn check_timestamp_support(&self) -> Result<()> {
        self.dxgi_device().check_live()?;
        self.2.timestamp_frequency.ok_or(Error::UNSUPPORTED)?;
        Ok(())
    }
}

impl ImmediateContext {
    pub fn end_timestamp(
        &self,
        renderer: &mut impl Renderer,
        query: &TimestampQuery,
    ) -> Result<()> {
        self.check_query_owner(&query.0)?;
        let (_, marker) = self.issue_timestamp(renderer)?;
        *query.1.borrow_mut() = Some(marker);
        Ok(())
    }

    pub fn get_timestamp_data(&self, query: &TimestampQuery) -> Result<Option<u64>> {
        self.check_query_owner(&query.0)?;
        let marker = query.1.borrow();
        self.read_timestamp(marker.as_ref().ok_or(Error::INVALID_CALL)?)
    }

    pub fn begin_timestamp_disjoint(
        &self,
        renderer: &mut impl Renderer,
        query: &TimestampDisjointQuery,
    ) -> Result<()> {
        self.check_query_owner(&query.0)?;
        if matches!(*query.1.borrow(), Interval::Active { .. }) {
            return Err(Error::INVALID_CALL);
        }
        let (frequency, first) = self.issue_timestamp(renderer)?;
        *query.1.borrow_mut() = Interval::Active { first, frequency };
        Ok(())
    }

    pub fn end_timestamp_disjoint(
        &self,
        renderer: &mut impl Renderer,
        query: &TimestampDisjointQuery,
    ) -> Result<()> {
        self.check_query_owner(&query.0)?;
        let (first, frequency) = match &*query.1.borrow() {
            Interval::Active { first, frequency } => (first.clone(), *frequency),
            _ => return Err(Error::INVALID_CALL),
        };
        let (end_frequency, last) = self.issue_timestamp(renderer)?;
        *query.1.borrow_mut() = Interval::Pending {
            first,
            last,
            frequency,
            changed_frequency: frequency != end_frequency,
        };
        Ok(())
    }

    pub fn get_timestamp_disjoint_data(
        &self,
        query: &TimestampDisjointQuery,
    ) -> Result<Option<TimestampDisjointData>> {
        self.check_query_owner(&query.0)?;
        let state = query.1.borrow();
        match &*state {
            Interval::Fresh => Err(Error::INVALID_CALL),
            Interval::Active { .. } => Ok(None),
            Interval::Pending {
                first,
                last,
                frequency,
                changed_frequency,
            } => Ok(self
                .read_timestamp(first)?
                .zip(self.read_timestamp(last)?)
                .map(|(first, last)| TimestampDisjointData {
                    frequency: *frequency,
                    disjoint: *changed_frequency || first > last,
                })),
        }
    }

    pub(in crate::direct3d11) fn check_timestamp_query(
        &self,
        query: &TimestampQuery,
    ) -> Result<()> {
        self.check_query_owner(&query.0)
    }

    fn issue_timestamp(&self, renderer: &mut impl Renderer) -> Result<(u64, GpuTimestamp)> {
        self.0.dxgi_device().check_renderer(renderer)?;
        let frequency = renderer
            .timestamp_frequency()
            .filter(|hz| *hz != 0)
            .ok_or(Error::UNSUPPORTED)?;
        let marker = renderer
            .timestamp()
            .map_err(|error| self.0.render_error(error))?;
        Ok((frequency, marker))
    }

    fn read_timestamp(&self, marker: &GpuTimestamp) -> Result<Option<u64>> {
        marker
            .read()
            .transpose()
            .map_err(|error| self.0.render_error(error))
    }
}
