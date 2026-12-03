use super::{Device, Error, FeatureLevel, ImmediateContext, Renderer, Result, order::Issued};
use crate::{
    direct3d11::context::ContextState,
    graphics::{GpuPipelineStatistics, PipelineStatistics, modern::BufferMemory},
};
use std::{
    cell::RefCell,
    rc::{Rc, Weak},
};

#[derive(Clone)]
pub struct PipelineStatisticsQuery(Device, Rc<RefCell<State>>);

enum State {
    Fresh,
    Active {
        owner: Weak<ContextState>,
        count: BufferMemory,
    },
    Issued(Issued<GpuPipelineStatistics>),
}

impl PipelineStatisticsQuery {
    pub(in crate::direct3d11) fn weak_native(&self) -> crate::direct3d11::WeakNative {
        crate::direct3d11::weak_native(&self.1)
    }

    pub fn device(&self) -> Device {
        self.0.clone()
    }

    pub fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.1, &other.1)
    }

    pub(in crate::direct3d11) fn is_active(&self) -> bool {
        matches!(*self.1.borrow(), State::Active { .. })
    }
}

impl Drop for PipelineStatisticsQuery {
    fn drop(&mut self) {
        if Rc::strong_count(&self.1) == 1
            && let State::Active { owner, count } = &*self.1.borrow()
            && let Some(context) = owner.upgrade()
        {
            context.remove_pipeline_statistics(count);
        }
    }
}

impl Device {
    pub fn create_pipeline_statistics_query(&self) -> Result<PipelineStatisticsQuery> {
        self.dxgi_device().check_live()?;
        if !self.2.pipeline_statistics
            || self
                .feature_level()
                .is_some_and(|level| level < FeatureLevel::Level10_0)
        {
            return Err(Error::UNSUPPORTED);
        }
        Ok(PipelineStatisticsQuery(
            self.clone(),
            Rc::new(RefCell::new(State::Fresh)),
        ))
    }
}

impl ImmediateContext {
    pub fn begin_pipeline_statistics(&self, query: &PipelineStatisticsQuery) -> Result<()> {
        self.check_pipeline_statistics(query)?;
        if query.is_active() {
            return Err(Error::INVALID_CALL);
        }
        let count = BufferMemory::new(Rc::from([0; PipelineStatistics::SIZE]));
        let mut active = self.context_state().pipeline_statistics.borrow_mut();
        if let Some(scopes) = &mut *active {
            let scopes = Rc::make_mut(scopes);
            scopes.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
            scopes.push(count.clone());
        } else {
            let mut scopes = Vec::new();
            scopes
                .try_reserve_exact(1)
                .map_err(|_| Error::OUT_OF_MEMORY)?;
            scopes.push(count.clone());
            *active = Some(Rc::new(scopes));
        }
        *query.1.borrow_mut() = State::Active {
            owner: Rc::downgrade(&self.1),
            count,
        };
        Ok(())
    }

    pub fn end_pipeline_statistics(
        &self,
        renderer: &mut impl Renderer,
        query: &PipelineStatisticsQuery,
    ) -> Result<()> {
        self.check_pipeline_statistics(query)?;
        self.0.dxgi_device().check_renderer(renderer)?;
        let count = {
            let state = query.1.borrow();
            let State::Active { owner, count } = &*state else {
                return Err(Error::INVALID_CALL);
            };
            if !owner.ptr_eq(&Rc::downgrade(&self.1)) {
                return Err(Error::INVALID_CALL);
            }
            count.clone()
        };
        let order = &self.context_state().query_order;
        order.borrow_mut().pipeline_statistics.reserve()?;
        let marker = renderer
            .finish_pipeline_statistics(&count)
            .map_err(|error| self.0.render_error(error))?;
        let issued = order.borrow_mut().pipeline_statistics.issue(marker);
        self.context_state().remove_pipeline_statistics(&count);
        *query.1.borrow_mut() = State::Issued(issued);
        Ok(())
    }

    pub fn get_pipeline_statistics(
        &self,
        query: &PipelineStatisticsQuery,
    ) -> Result<Option<PipelineStatistics>> {
        self.check_pipeline_statistics(query)?;
        match &*query.1.borrow() {
            State::Fresh => Err(Error::INVALID_CALL),
            State::Active { .. } => Ok(None),
            State::Issued(marker) => self
                .context_state()
                .query_order
                .borrow_mut()
                .pipeline_statistics
                .visible(marker)
                .and_then(GpuPipelineStatistics::read)
                .transpose()
                .map_err(|error| self.0.render_error(error)),
        }
    }

    pub(in crate::direct3d11) fn check_pipeline_statistics(
        &self,
        query: &PipelineStatisticsQuery,
    ) -> Result<()> {
        self.check_query_owner(&query.0)
    }

    pub(in crate::direct3d11) fn pipeline_statistics_ready(
        &self,
        query: &PipelineStatisticsQuery,
    ) -> Result<bool> {
        self.check_pipeline_statistics(query)?;
        match &*query.1.borrow() {
            State::Fresh => Err(Error::INVALID_CALL),
            State::Active { .. } => Ok(false),
            State::Issued(marker) => Ok(self
                .context_state()
                .query_order
                .borrow_mut()
                .pipeline_statistics
                .available(marker)),
        }
    }

    pub(in crate::direct3d11) fn abandon_pipeline_statistics(
        &self,
        query: &PipelineStatisticsQuery,
    ) {
        let mut state = query.1.borrow_mut();
        if let State::Active { owner, count } = &*state
            && owner.ptr_eq(&Rc::downgrade(&self.1))
        {
            self.context_state().remove_pipeline_statistics(count);
            *state = State::Fresh;
        }
    }
}

impl ContextState {
    fn remove_pipeline_statistics(&self, memory: &BufferMemory) {
        let mut scopes = self.pipeline_statistics.borrow_mut();
        if let Some(active) = &mut *scopes {
            Rc::make_mut(active).retain(|count| count.id() != memory.id());
            if active.is_empty() {
                *scopes = None;
            }
        }
    }
}
