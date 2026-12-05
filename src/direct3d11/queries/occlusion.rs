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
pub struct OcclusionPredicate(Device, Rc<RefCell<State>>, PredicateSource, u32);

#[derive(Clone, Copy)]
enum PredicateSource {
    Occlusion { hint: bool },
    StreamOutput { stream: Option<u8> },
}

impl Default for PredicateSource {
    fn default() -> Self {
        Self::Occlusion { hint: false }
    }
}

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
    pub(in crate::direct3d11) fn with_context_type(mut self, context_type: u32) -> Self {
        self.3 = context_type;
        self
    }

    pub(in crate::direct3d11) fn context_type(&self) -> u32 {
        self.3
    }

    pub(in crate::direct3d11) fn weak_native(&self) -> crate::direct3d11::WeakNative {
        crate::direct3d11::weak_native(&self.1)
    }

    pub(in crate::direct3d11) fn descriptor(&self) -> (u32, u32) {
        match self.2 {
            PredicateSource::Occlusion { hint } => (5, u32::from(hint)),
            PredicateSource::StreamOutput { stream } => {
                (stream.map_or(7, |stream| u32::from(stream) * 2 + 9), 0)
            }
        }
    }

    fn remove_scope(&self, context: &ContextState, scope: &BufferMemory) {
        match self.2 {
            PredicateSource::Occlusion { .. } => context.remove_occlusion(scope),
            PredicateSource::StreamOutput { .. } => context.remove_stream_output_scope(scope),
        }
    }

    pub fn device(&self) -> Device {
        self.0.clone()
    }

    pub(in crate::direct3d11) fn is_active(&self) -> bool {
        matches!(*self.1.borrow(), State::Active { .. })
    }

    pub fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.1, &other.1)
    }
}

#[derive(Clone, Default)]
pub(in crate::direct3d11) struct Predication {
    query: Option<Rc<RefCell<State>>>,
    value: bool,
    source: PredicateSource,
    context_type: u32,
}

impl Predication {
    pub(in crate::direct3d11) fn new(query: Option<&OcclusionPredicate>, value: bool) -> Self {
        Self {
            query: query.map(|query| query.1.clone()),
            value,
            source: query.map_or_else(PredicateSource::default, |query| query.2),
            context_type: query.map_or(0, OcclusionPredicate::context_type),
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
            self.remove_scope(&context, scope);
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
            PredicateSource::Occlusion { hint },
            0,
        ))
    }

    pub fn create_stream_output_overflow_predicate(
        &self,
        stream: Option<u8>,
    ) -> Result<OcclusionPredicate> {
        self.check_stream_output_query_stream(stream)?;
        if !self.2.occlusion_predicates {
            return Err(Error::UNSUPPORTED);
        }
        Ok(OcclusionPredicate(
            self.clone(),
            Rc::new(RefCell::new(State::Fresh)),
            PredicateSource::StreamOutput { stream },
            0,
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
        let query = binding.query.as_ref().map(|query| {
            OcclusionPredicate(
                self.0.clone(),
                query.clone(),
                binding.source,
                binding.context_type,
            )
        });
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
            .read_passes()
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
        let scope = match predicate.2 {
            PredicateSource::Occlusion { .. } => {
                let scope = BufferMemory::new(Rc::from([0; 4]));
                let mut active = self.context_state().occlusion.borrow_mut();
                let scopes = Rc::make_mut(&mut active);
                scopes.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
                scopes.push(scope.clone());
                scope
            }
            PredicateSource::StreamOutput { stream } => self
                .context_state()
                .begin_stream_output_scope(stream, true)?,
        };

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
        predicate.remove_scope(self.context_state(), &scope);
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
            predicate.remove_scope(self.context_state(), scope);
            *state = State::Fresh;
        }
    }

    pub(in crate::direct3d11) fn occlusion_predicate_ready(
        &self,
        query: &OcclusionPredicate,
    ) -> Result<bool> {
        self.check_predicate_owner(query)?;
        match &*query.1.borrow() {
            State::Fresh => Err(Error::INVALID_CALL),
            State::Active { .. } => Ok(false),
            State::Issued { marker, .. } => Ok(self
                .context_state()
                .query_order
                .borrow_mut()
                .occlusion
                .available(marker)),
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
