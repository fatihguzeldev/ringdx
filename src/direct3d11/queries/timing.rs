use super::{
    Device, Error, ImmediateContext, Result,
    order::{Issued, Marker},
};
use crate::graphics::{GpuTimestamp, Renderer};
use std::{cell::RefCell, rc::Rc};

#[derive(Clone)]
pub struct TimestampQuery(Device, Rc<RefCell<Option<Issued<GpuTimestamp>>>>);

#[derive(Clone)]
pub struct TimestampDisjointQuery(Device, Rc<RefCell<Interval>>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimestampDisjointData {
    pub frequency: u64,
    pub disjoint: bool,
}

enum Interval {
    Fresh,
    Active { first: GpuTimestamp, frequency: u64 },
    Pending(Issued<DisjointMarkers>),
}

#[derive(Clone)]
pub(super) struct DisjointMarkers {
    first: GpuTimestamp,
    last: GpuTimestamp,
    frequency: u64,
    changed_frequency: bool,
}

impl Marker for DisjointMarkers {
    fn ready(&self) -> bool {
        self.first.error().is_some()
            || self.last.error().is_some()
            || self.first.ready() && self.last.ready()
    }

    fn observe(&self) {
        self.first.request_read();
        self.last.request_read();
    }
}

impl TimestampQuery {
    pub(in crate::direct3d11) fn weak_native(&self) -> crate::direct3d11::WeakNative {
        crate::direct3d11::weak_native(&self.1)
    }

    pub fn device(&self) -> Device {
        self.0.clone()
    }
}

impl TimestampDisjointQuery {
    pub(in crate::direct3d11) fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.1, &other.1)
    }

    pub(in crate::direct3d11) fn is_active(&self) -> bool {
        matches!(*self.1.borrow(), Interval::Active { .. })
    }

    pub(in crate::direct3d11) fn abandon(&self) {
        if self.is_active() {
            *self.1.borrow_mut() = Interval::Fresh;
        }
    }

    pub(in crate::direct3d11) fn weak_native(&self) -> crate::direct3d11::WeakNative {
        crate::direct3d11::weak_native(&self.1)
    }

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
        self.context_state()
            .query_order
            .borrow_mut()
            .timestamp
            .reserve()?;
        let (_, marker) = self.issue_timestamp(renderer)?;
        let issued = self
            .context_state()
            .query_order
            .borrow_mut()
            .timestamp
            .issue(marker);
        *query.1.borrow_mut() = Some(issued);
        Ok(())
    }

    pub fn get_timestamp_data(&self, query: &TimestampQuery) -> Result<Option<u64>> {
        self.check_query_owner(&query.0)?;
        let active = query.1.borrow();
        let issued = active.as_ref().ok_or(Error::INVALID_CALL)?;
        let Some(marker) = self
            .context_state()
            .query_order
            .borrow_mut()
            .timestamp
            .visible(issued)
        else {
            return Ok(None);
        };
        self.read_timestamp(marker)
    }

    pub(in crate::direct3d11) fn timestamp_ready(&self, query: &TimestampQuery) -> Result<bool> {
        self.check_query_owner(&query.0)?;
        let active = query.1.borrow();
        let issued = active.as_ref().ok_or(Error::INVALID_CALL)?;
        Ok(self
            .context_state()
            .query_order
            .borrow_mut()
            .timestamp
            .available(issued))
    }

    pub fn begin_timestamp_disjoint(
        &self,
        renderer: &mut impl Renderer,
        query: &TimestampDisjointQuery,
    ) -> Result<()> {
        self.check_timestamp_disjoint_query(query)?;
        if query.is_active() {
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
        self.check_timestamp_disjoint_query(query)?;
        let (first, frequency) = match &*query.1.borrow() {
            Interval::Active { first, frequency } => (first.clone(), *frequency),
            _ => return Err(Error::INVALID_CALL),
        };
        self.context_state()
            .query_order
            .borrow_mut()
            .disjoint
            .reserve()?;
        let (end_frequency, last) = self.issue_timestamp(renderer)?;
        let issued = self
            .context_state()
            .query_order
            .borrow_mut()
            .disjoint
            .issue(DisjointMarkers {
                first,
                last,
                frequency,
                changed_frequency: frequency != end_frequency,
            });
        *query.1.borrow_mut() = Interval::Pending(issued);
        Ok(())
    }

    pub fn get_timestamp_disjoint_data(
        &self,
        query: &TimestampDisjointQuery,
    ) -> Result<Option<TimestampDisjointData>> {
        self.check_timestamp_disjoint_query(query)?;
        let state = query.1.borrow();
        match &*state {
            Interval::Fresh => Err(Error::INVALID_CALL),
            Interval::Active { .. } => Ok(None),
            Interval::Pending(issued) => {
                let Some(markers) = self
                    .context_state()
                    .query_order
                    .borrow_mut()
                    .disjoint
                    .visible(issued)
                else {
                    return Ok(None);
                };
                Ok(self
                    .read_timestamp(&markers.first)?
                    .zip(self.read_timestamp(&markers.last)?)
                    .map(|(first, last)| TimestampDisjointData {
                        frequency: markers.frequency,
                        disjoint: markers.changed_frequency || first > last,
                    }))
            }
        }
    }

    pub(in crate::direct3d11) fn timestamp_disjoint_ready(
        &self,
        query: &TimestampDisjointQuery,
    ) -> Result<bool> {
        self.check_timestamp_disjoint_query(query)?;
        match &*query.1.borrow() {
            Interval::Fresh => Err(Error::INVALID_CALL),
            Interval::Active { .. } => Ok(false),
            Interval::Pending(issued) => Ok(self
                .context_state()
                .query_order
                .borrow_mut()
                .disjoint
                .available(issued)),
        }
    }

    pub(in crate::direct3d11) fn check_timestamp_query(
        &self,
        query: &TimestampQuery,
    ) -> Result<()> {
        self.check_query_owner(&query.0)
    }

    pub(in crate::direct3d11) fn check_timestamp_disjoint_query(
        &self,
        query: &TimestampDisjointQuery,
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
