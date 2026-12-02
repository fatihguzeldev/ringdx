use super::{Device, Error, ImmediateContext, Renderer, Result, order::Issued};
use crate::{
    direct3d11::context::ContextState,
    graphics::{GpuPredicate, modern::BufferMemory},
};
use std::{
    cell::RefCell,
    rc::{Rc, Weak},
};

#[derive(Clone)]
pub struct OcclusionPredicate(Device, Rc<RefCell<State>>);

enum State {
    Fresh,
    Active {
        context: Weak<ContextState>,
        scope: BufferMemory,
    },
    Issued {
        _scope: BufferMemory,
        marker: Issued<GpuPredicate>,
    },
}

impl OcclusionPredicate {
    pub fn device(&self) -> Device {
        self.0.clone()
    }

    pub(in crate::direct3d11) fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.1, &other.1)
    }
}

impl Drop for OcclusionPredicate {
    fn drop(&mut self) {
        if Rc::strong_count(&self.1) == 1
            && let State::Active { context, scope } = &*self.1.borrow()
            && let Some(context) = context.upgrade()
        {
            context.remove_occlusion(scope);
        }
    }
}

impl ContextState {
    fn remove_occlusion(&self, scope: &BufferMemory) {
        Rc::make_mut(&mut self.occlusion.borrow_mut()).retain(|active| active.id() != scope.id());
    }
}

impl Device {
    pub fn create_occlusion_predicate(&self) -> Result<OcclusionPredicate> {
        self.dxgi_device().check_live()?;
        if !self.2.occlusion_predicates {
            return Err(Error::UNSUPPORTED);
        }
        Ok(OcclusionPredicate(
            self.clone(),
            Rc::new(RefCell::new(State::Fresh)),
        ))
    }
}

impl ImmediateContext {
    pub fn begin_occlusion_predicate(&self, predicate: &OcclusionPredicate) -> Result<()> {
        self.check_predicate_owner(predicate)?;
        if predicate.is_active() {
            return Err(Error::INVALID_CALL);
        }
        let scope = BufferMemory::new(Rc::from([0; 4]));
        let mut active = self.context_state().occlusion.borrow_mut();
        let scopes = Rc::make_mut(&mut active);
        scopes.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
        scopes.push(scope.clone());

        *predicate.1.borrow_mut() = State::Active {
            context: Rc::downgrade(&self.1),
            scope,
        };
        Ok(())
    }

    pub fn end_occlusion_predicate(
        &self,
        renderer: &mut impl Renderer,
        predicate: &OcclusionPredicate,
    ) -> Result<()> {
        self.check_predicate_owner(predicate)?;
        self.0.dxgi_device().check_renderer(renderer)?;
        let scope = {
            let state = predicate.1.borrow();
            match &*state {
                State::Active { context, scope } if context.ptr_eq(&Rc::downgrade(&self.1)) => {
                    scope.clone()
                }
                _ => return Err(Error::INVALID_CALL),
            }
        };
        self.context_state()
            .query_order
            .borrow_mut()
            .occlusion
            .reserve()?;
        let marker = renderer
            .finish_occlusion(&scope)
            .map_err(|error| self.0.render_error(error))?;
        self.context_state().remove_occlusion(&scope);
        let marker = self
            .context_state()
            .query_order
            .borrow_mut()
            .occlusion
            .issue(marker);
        *predicate.1.borrow_mut() = State::Issued {
            _scope: scope,
            marker,
        };
        Ok(())
    }

    pub fn get_occlusion_predicate_data(
        &self,
        predicate: &OcclusionPredicate,
    ) -> Result<Option<bool>> {
        self.check_predicate_owner(predicate)?;
        match &*predicate.1.borrow() {
            State::Fresh => Err(Error::INVALID_CALL),
            State::Active { .. } => Ok(None),
            State::Issued { marker, .. } => self
                .context_state()
                .query_order
                .borrow_mut()
                .occlusion
                .visible(marker)
                .and_then(GpuPredicate::read)
                .transpose()
                .map_err(|error| self.0.render_error(error)),
        }
    }

    pub(in crate::direct3d11) fn abandon_occlusion_predicate(
        &self,
        predicate: &OcclusionPredicate,
    ) {
        let mut state = predicate.1.borrow_mut();
        if let State::Active { context, scope } = &*state
            && context.ptr_eq(&Rc::downgrade(&self.1))
        {
            self.context_state().remove_occlusion(scope);
            *state = State::Fresh;
        }
    }

    pub(in crate::direct3d11) fn check_predicate_owner(
        &self,
        predicate: &OcclusionPredicate,
    ) -> Result<()> {
        self.check_query_owner(&predicate.0)
    }
}

impl OcclusionPredicate {
    pub(in crate::direct3d11) fn is_active(&self) -> bool {
        matches!(*self.1.borrow(), State::Active { .. })
    }
}
