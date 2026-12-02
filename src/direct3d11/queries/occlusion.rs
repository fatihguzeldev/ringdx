use super::{Device, Error, ImmediateContext, Renderer, Result, order::Issued};
use crate::{
    direct3d11::context::ContextState,
    graphics::{
        GpuPredicate,
        modern::{BufferMemory, Predicate},
    },
};
use std::{
    cell::RefCell,
    rc::{Rc, Weak},
};

#[derive(Clone)]
pub struct OcclusionPredicate(Device, Rc<RefCell<State>>, bool);

enum State {
    Fresh,
    Active {
        context: Weak<ContextState>,
        scope: BufferMemory,
    },
    Issued {
        scope: BufferMemory,
        marker: Issued<GpuPredicate>,
    },
}

impl OcclusionPredicate {
    pub(in crate::direct3d11) fn weak_native(&self) -> crate::direct3d11::WeakNative {
        crate::direct3d11::weak_native(&self.1)
    }

    pub(in crate::direct3d11) fn predicate_hint(&self) -> bool {
        self.2
    }

    pub fn device(&self) -> Device {
        self.0.clone()
    }

    pub fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.1, &other.1)
    }
}

#[derive(Clone, Default)]
pub(in crate::direct3d11) struct Predication {
    query: Option<Rc<RefCell<State>>>,
    value: bool,
    hint: bool,
}

impl Predication {
    pub(in crate::direct3d11) fn new(query: Option<&OcclusionPredicate>, value: bool) -> Self {
        Self {
            query: query.map(|query| query.1.clone()),
            value,
            hint: query.is_some_and(OcclusionPredicate::predicate_hint),
        }
    }

    pub(in crate::direct3d11) fn contains(&self, query: &OcclusionPredicate) -> bool {
        self.query
            .as_ref()
            .is_some_and(|bound| Rc::ptr_eq(bound, &query.1))
    }

    pub(in crate::direct3d11) fn query_is_bound(&self) -> bool {
        self.query.is_some()
    }

    pub(in crate::direct3d11) fn valid(&self) -> bool {
        self.query
            .as_ref()
            .is_none_or(|query| matches!(*query.borrow(), State::Issued { .. }))
    }

    pub(in crate::direct3d11) fn resolve(&self) -> Result<Option<Predicate>> {
        let Some(query) = &self.query else {
            return Ok(None);
        };
        let State::Issued { scope, marker } = &*query.borrow() else {
            return Err(Error::INVALID_CALL);
        };
        Ok(Some(Predicate {
            scope: scope.clone(),
            value: self.value,
            result: marker.marker().clone(),
        }))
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
        self.create_occlusion_predicate_with_hint(false)
    }

    pub(in crate::direct3d11) fn create_occlusion_predicate_with_hint(
        &self,
        hint: bool,
    ) -> Result<OcclusionPredicate> {
        self.dxgi_device().check_live()?;
        if !self.2.occlusion_predicates {
            return Err(Error::UNSUPPORTED);
        }
        Ok(OcclusionPredicate(
            self.clone(),
            Rc::new(RefCell::new(State::Fresh)),
            hint,
        ))
    }
}

impl ImmediateContext {
    pub fn set_predication(&self, query: Option<&OcclusionPredicate>, value: bool) -> Result<()> {
        self.0.dxgi_device().check_live()?;
        if let Some(query) = query {
            self.check_predicate_owner(query)?;
        }
        let predication = Predication::new(query, value);
        if !predication.valid() {
            return Err(Error::INVALID_CALL);
        }
        self.context_state().bindings.borrow_mut().predication = predication;
        Ok(())
    }

    pub fn predication(&self) -> (Option<OcclusionPredicate>, bool) {
        let binding = &self.context_state().bindings.borrow().predication;
        let query = binding
            .query
            .as_ref()
            .map(|query| OcclusionPredicate(self.0.clone(), query.clone(), binding.hint));
        (query, binding.value)
    }

    pub(in crate::direct3d11) fn active_predication(&self) -> Result<Option<Predicate>> {
        self.context_state().bindings.borrow().predication.resolve()
    }

    pub(in crate::direct3d11) fn host_predication_passes(&self) -> Result<bool> {
        let Some(predicate) = self.active_predication()? else {
            return Ok(true);
        };
        predicate
            .known_passes()
            .ok_or(Error::WAS_STILL_DRAWING)?
            .map_err(|error| self.0.render_error(error))
    }

    pub fn begin_occlusion_predicate(&self, predicate: &OcclusionPredicate) -> Result<()> {
        self.check_predicate_owner(predicate)?;
        if predicate.is_active()
            || self
                .context_state()
                .bindings
                .borrow()
                .predication
                .contains(predicate)
        {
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
        if self
            .context_state()
            .bindings
            .borrow()
            .predication
            .contains(predicate)
        {
            return Err(Error::INVALID_CALL);
        }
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
        *predicate.1.borrow_mut() = State::Issued { scope, marker };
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
    pub(in crate::direct3d11) fn is_issued(&self) -> bool {
        matches!(*self.1.borrow(), State::Issued { .. })
    }

    pub(in crate::direct3d11) fn is_active(&self) -> bool {
        matches!(*self.1.borrow(), State::Active { .. })
    }
}
