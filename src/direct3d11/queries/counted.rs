use super::{Device, Error, ImmediateContext, Renderer, Result, order::Issued};
use crate::{
    direct3d11::context::ContextState,
    graphics::{GpuOcclusionCount, modern::BufferMemory},
};
use std::{
    cell::RefCell,
    rc::{Rc, Weak},
};

#[derive(Clone)]
pub struct OcclusionQuery(Device, Rc<RefCell<State>>);

enum State {
    Fresh,
    Active {
        owner: Weak<ContextState>,
        count: BufferMemory,
    },
    Issued(Issued<GpuOcclusionCount>),
}

impl OcclusionQuery {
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

impl Drop for OcclusionQuery {
    fn drop(&mut self) {
        if Rc::strong_count(&self.1) == 1
            && let State::Active { owner, count } = &*self.1.borrow()
            && let Some(context) = owner.upgrade()
        {
            remove(&context, count);
        }
    }
}

impl Device {
    pub fn create_occlusion_query(&self) -> Result<OcclusionQuery> {
        self.dxgi_device().check_live()?;
        if !self.2.counted_occlusion {
            return Err(Error::UNSUPPORTED);
        }
        Ok(OcclusionQuery(
            self.clone(),
            Rc::new(RefCell::new(State::Fresh)),
        ))
    }
}

impl ImmediateContext {
    pub fn begin_occlusion_query(&self, query: &OcclusionQuery) -> Result<()> {
        self.check_occlusion_query(query)?;
        if query.is_active() {
            return Err(Error::INVALID_CALL);
        }
        let count = BufferMemory::new(Rc::from([0; 8]));
        let mut active = self.context_state().counted_occlusion.borrow_mut();
        let counts = Rc::make_mut(&mut active);
        counts.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
        counts.push(count.clone());
        *query.1.borrow_mut() = State::Active {
            owner: Rc::downgrade(&self.1),
            count,
        };
        Ok(())
    }

    pub fn end_occlusion_query(
        &self,
        renderer: &mut impl Renderer,
        query: &OcclusionQuery,
    ) -> Result<()> {
        self.check_occlusion_query(query)?;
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
            .counted_occlusion
            .reserve()?;
        let marker = renderer
            .finish_counted_occlusion(&count)
            .map_err(|error| self.0.render_error(error))?;
        let marker = self
            .context_state()
            .query_order
            .borrow_mut()
            .counted_occlusion
            .issue(marker);
        remove(self.context_state(), &count);
        *query.1.borrow_mut() = State::Issued(marker);
        Ok(())
    }

    pub fn get_occlusion_query_data(&self, query: &OcclusionQuery) -> Result<Option<u64>> {
        self.check_occlusion_query(query)?;
        match &*query.1.borrow() {
            State::Fresh => Err(Error::INVALID_CALL),
            State::Active { .. } => Ok(None),
            State::Issued(marker) => self
                .context_state()
                .query_order
                .borrow_mut()
                .counted_occlusion
                .visible(marker)
                .and_then(GpuOcclusionCount::read)
                .transpose()
                .map_err(|error| self.0.render_error(error)),
        }
    }

    pub(in crate::direct3d11) fn check_occlusion_query(
        &self,
        query: &OcclusionQuery,
    ) -> Result<()> {
        self.check_query_owner(&query.0)
    }

    pub(in crate::direct3d11) fn occlusion_query_ready(
        &self,
        query: &OcclusionQuery,
    ) -> Result<bool> {
        self.check_occlusion_query(query)?;
        match &*query.1.borrow() {
            State::Fresh => Err(Error::INVALID_CALL),
            State::Active { .. } => Ok(false),
            State::Issued(marker) => Ok(self
                .context_state()
                .query_order
                .borrow_mut()
                .counted_occlusion
                .available(marker)),
        }
    }

    pub(in crate::direct3d11) fn abandon_occlusion_query(&self, query: &OcclusionQuery) {
        let mut state = query.1.borrow_mut();
        if let State::Active { owner, count } = &*state
            && owner.ptr_eq(&Rc::downgrade(&self.1))
        {
            remove(self.context_state(), count);
            *state = State::Fresh;
        }
    }
}

fn remove(context: &ContextState, count: &BufferMemory) {
    Rc::make_mut(&mut context.counted_occlusion.borrow_mut())
        .retain(|active| active.id() != count.id());
}
