use super::{Device, Error, ImmediateContext, Renderer, Result, order::Issued};
use crate::{
    direct3d11::context::ContextState,
    graphics::{
        GpuStreamOutputStatistics, StreamOutputStatistics,
        modern::{BufferMemory, StreamOutputQueryScope},
    },
};
use std::{
    cell::RefCell,
    rc::{Rc, Weak},
};

#[derive(Clone)]
pub struct StreamOutputStatisticsQuery(Device, Rc<RefCell<State>>, Option<u8>);

enum State {
    Fresh,
    Active {
        owner: Weak<ContextState>,
        count: BufferMemory,
    },
    Issued(Issued<GpuStreamOutputStatistics>),
}

impl StreamOutputStatisticsQuery {
    pub(in crate::direct3d11) fn weak_native(&self) -> crate::direct3d11::WeakNative {
        crate::direct3d11::weak_native(&self.1)
    }

    pub fn device(&self) -> Device {
        self.0.clone()
    }

    pub fn stream(&self) -> Option<u8> {
        self.2
    }

    pub fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.1, &other.1)
    }

    pub(in crate::direct3d11) fn is_active(&self) -> bool {
        matches!(*self.1.borrow(), State::Active { .. })
    }
}

impl Drop for StreamOutputStatisticsQuery {
    fn drop(&mut self) {
        if Rc::strong_count(&self.1) == 1
            && let State::Active { owner, count } = &*self.1.borrow()
            && let Some(context) = owner.upgrade()
        {
            context.remove_stream_output_scope(count);
        }
    }
}

impl Device {
    pub fn create_stream_output_statistics(
        &self,
        stream: Option<u8>,
    ) -> Result<StreamOutputStatisticsQuery> {
        self.check_stream_output_query_stream(stream)?;
        Ok(StreamOutputStatisticsQuery(
            self.clone(),
            Rc::new(RefCell::new(State::Fresh)),
            stream,
        ))
    }
}

impl ImmediateContext {
    pub fn begin_stream_output_statistics(
        &self,
        query: &StreamOutputStatisticsQuery,
    ) -> Result<()> {
        self.check_stream_output_statistics(query)?;
        if query.is_active() {
            return Err(Error::INVALID_CALL);
        }
        let count = self
            .context_state()
            .begin_stream_output_scope(Some(query.stream().unwrap_or(0)), false)?;
        *query.1.borrow_mut() = State::Active {
            owner: Rc::downgrade(&self.1),
            count,
        };
        Ok(())
    }

    pub fn end_stream_output_statistics(
        &self,
        renderer: &mut impl Renderer,
        query: &StreamOutputStatisticsQuery,
    ) -> Result<()> {
        self.check_stream_output_statistics(query)?;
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
        self.context_state()
            .query_order
            .borrow_mut()
            .stream_output_statistics
            .reserve()?;
        let marker = renderer
            .finish_stream_output_statistics(&count)
            .map_err(|error| self.0.render_error(error))?;
        let marker = self
            .context_state()
            .query_order
            .borrow_mut()
            .stream_output_statistics
            .issue(marker);
        self.context_state().remove_stream_output_scope(&count);
        *query.1.borrow_mut() = State::Issued(marker);
        Ok(())
    }

    pub fn get_stream_output_statistics_data(
        &self,
        query: &StreamOutputStatisticsQuery,
    ) -> Result<Option<StreamOutputStatistics>> {
        self.check_stream_output_statistics(query)?;
        match &*query.1.borrow() {
            State::Fresh => Err(Error::INVALID_CALL),
            State::Active { .. } => Ok(None),
            State::Issued(marker) => self
                .context_state()
                .query_order
                .borrow_mut()
                .stream_output_statistics
                .visible(marker)
                .and_then(GpuStreamOutputStatistics::read)
                .transpose()
                .map_err(|error| self.0.render_error(error)),
        }
    }

    pub(in crate::direct3d11) fn check_stream_output_statistics(
        &self,
        query: &StreamOutputStatisticsQuery,
    ) -> Result<()> {
        self.check_query_owner(&query.0)
    }

    pub(in crate::direct3d11) fn stream_output_statistics_ready(
        &self,
        query: &StreamOutputStatisticsQuery,
    ) -> Result<bool> {
        self.check_stream_output_statistics(query)?;
        match &*query.1.borrow() {
            State::Fresh => Err(Error::INVALID_CALL),
            State::Active { .. } => Ok(false),
            State::Issued(marker) => Ok(self
                .context_state()
                .query_order
                .borrow_mut()
                .stream_output_statistics
                .available(marker)),
        }
    }

    pub(in crate::direct3d11) fn abandon_stream_output_statistics(
        &self,
        query: &StreamOutputStatisticsQuery,
    ) {
        let mut state = query.1.borrow_mut();
        if let State::Active { owner, count } = &*state
            && owner.ptr_eq(&Rc::downgrade(&self.1))
        {
            self.context_state().remove_stream_output_scope(count);
            *state = State::Fresh;
        }
    }
}

impl ContextState {
    pub(super) fn begin_stream_output_scope(
        &self,
        stream: Option<u8>,
        overflow: bool,
    ) -> Result<BufferMemory> {
        let memory = if overflow {
            BufferMemory::new(Rc::from([0; 4]))
        } else {
            BufferMemory::new(Rc::from([0; 16]))
        };
        let mut state = self.stream_output_queries.borrow_mut();
        let queries = Rc::make_mut(&mut state);
        queries.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
        queries.push(StreamOutputQueryScope {
            memory: memory.clone(),
            stream,
            overflow,
        });
        Ok(memory)
    }

    pub(super) fn remove_stream_output_scope(&self, memory: &BufferMemory) {
        Rc::make_mut(&mut self.stream_output_queries.borrow_mut())
            .retain(|active| active.memory.id() != memory.id());
    }
}

impl Device {
    pub(super) fn check_stream_output_query_stream(&self, stream: Option<u8>) -> Result<()> {
        self.dxgi_device().check_live()?;
        if stream.is_some_and(|stream| stream >= 4) {
            return Err(Error::INVALID_ARGUMENT);
        }
        if self
            .feature_level()
            .is_some_and(|level| level < super::FeatureLevel::Level10_0)
        {
            return Err(Error::UNSUPPORTED);
        }
        Ok(())
    }
}
