use super::Result;
use crate::graphics::{BlitCompletion, RenderError};
use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
};
use wasm_bindgen::{JsCast, closure::Closure};
use web_sys::{Document, Event, Window};

/// One animation callback serves every swap chain presenting to this canvas.
#[derive(Clone)]
pub(super) struct Clock(Rc<State>);
struct State {
    window: Window,
    document: Document,
    away: Cell<bool>,
    hidden: RefCell<BlitCompletion>,
    shown: RefCell<BlitCompletion>,
    scheduled: Cell<Option<i32>>,
    due: RefCell<[Option<BlitCompletion>; 4]>,
    ticks: Cell<u32>,
    clock_ns: Cell<Option<u64>>,
    frame: Closure<dyn Fn(f64)>,
    lifecycle: Closure<dyn Fn(Event)>,
}
impl Clock {
    pub(super) fn new(document: Document, window: Window) -> Result<Self> {
        let state = Rc::new_cyclic(|weak: &Weak<State>| {
            let clock = weak.clone();
            let frame = Closure::wrap(Box::new(move |timestamp: f64| {
                if let Some(c) = clock.upgrade() {
                    c.advance(timestamp);
                }
            }) as Box<dyn Fn(f64)>);
            let clock = weak.clone();
            let lifecycle = Closure::wrap(Box::new(move |e: Event| {
                if let Some(c) = clock.upgrade() {
                    match e.type_().as_str() {
                        "pagehide" => c.away.set(true),
                        "pageshow" => c.away.set(false),
                        _ => (),
                    }
                    c.sync_visibility();
                }
            }) as Box<dyn Fn(Event)>);
            State {
                window,
                document,
                away: Cell::new(false),
                hidden: Default::default(),
                shown: Default::default(),
                scheduled: Cell::new(None),
                due: Default::default(),
                ticks: Cell::default(),
                clock_ns: Cell::default(),
                frame,
                lifecycle,
            }
        });
        let listener = state.lifecycle.as_ref().unchecked_ref();
        for (target, name) in state.listeners() {
            target
                .add_event_listener_with_callback(name, listener)
                .map_err(|_| RenderError::Unsupported)?;
        }
        state.sync_visibility();
        Ok(Self(state))
    }
    pub(super) fn hidden(&self) -> BlitCompletion {
        self.0.hidden.borrow().clone()
    }
    pub(super) fn last_timing(&self) -> Option<(u32, u64)> {
        self.0.clock_ns.get().map(|ns| (self.0.ticks.get(), ns))
    }
    pub(super) fn visible(&self) -> BlitCompletion {
        self.0.shown.borrow().clone()
    }

    pub(super) fn next(&self, periods: u8) -> Result<BlitCompletion> {
        let state = &self.0;
        if state.hidden.borrow().is_complete() {
            return Ok(self.hidden());
        }
        let index = usize::from(periods.checked_sub(1).ok_or(RenderError::InvalidCall)?);
        let mut due = state.due.borrow_mut();
        let slot = due.get_mut(index).ok_or(RenderError::InvalidCall)?;
        let signal = slot.get_or_insert_with(Default::default).clone();
        drop(due);
        if let Err(error) = state.arm() {
            state.cancel();
            return Err(error);
        }
        Ok(signal)
    }
}
impl State {
    fn listeners(&self) -> [(&web_sys::EventTarget, &'static str); 3] {
        [
            (self.document.as_ref(), "visibilitychange"),
            (self.window.as_ref(), "pagehide"),
            (self.window.as_ref(), "pageshow"),
        ]
    }
    fn arm(&self) -> Result<()> {
        if self.scheduled.get().is_none() {
            let id = self
                .window
                .request_animation_frame(self.frame.as_ref().unchecked_ref())
                .map_err(|_| RenderError::Unsupported)?;
            self.scheduled.set(Some(id));
        }
        Ok(())
    }
    fn advance(&self, timestamp: f64) {
        self.scheduled.set(None);
        if timestamp.is_finite() && timestamp >= 0.0 {
            self.ticks.set(self.ticks.get().wrapping_add(1));
            self.clock_ns.set(Some((timestamp * 1_000_000.0) as u64));
        }
        let (ready, more) = {
            let mut due = self.due.borrow_mut();
            let ready = due[0].take();
            due.rotate_left(1);
            (ready, due.iter().any(Option::is_some))
        };
        if more && self.arm().is_err() {
            self.cancel();
        }
        if let Some(tick) = ready {
            tick.complete();
        }
    }
    fn cancel(&self) {
        if let Some(id) = self.scheduled.take() {
            let _ = self.window.cancel_animation_frame(id);
        }
        let pending = std::mem::take(&mut *self.due.borrow_mut());
        for tick in pending.into_iter().flatten() {
            tick.complete();
        }
    }
    fn sync_visibility(&self) {
        if self.away.get() || self.document.hidden() {
            self.clock_ns.set(None);
            if self.shown.borrow().is_complete() {
                self.shown.replace(BlitCompletion::default());
            }
            let hidden = self.hidden.borrow().clone();
            hidden.complete();
            self.cancel();
        } else {
            if self.hidden.borrow().is_complete() {
                self.hidden.replace(BlitCompletion::default());
            }
            let shown = self.shown.borrow().clone();
            shown.complete();
        }
    }
}
impl Drop for State {
    fn drop(&mut self) {
        for (target, name) in self.listeners() {
            let _ = target
                .remove_event_listener_with_callback(name, self.lifecycle.as_ref().unchecked_ref());
        }
        self.hidden.get_mut().complete();
        self.shown.get_mut().complete();
        self.cancel();
    }
}
