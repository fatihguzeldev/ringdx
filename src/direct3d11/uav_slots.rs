use super::{Error, Result};
use crate::shaders::dxbc::{LEGACY_UAV_SLOTS, UAV_SLOTS};
use std::{
    ops::{Deref, DerefMut},
    rc::Rc,
};

#[derive(Clone)]
pub(super) enum UavSlots<T> {
    Legacy([Option<T>; LEGACY_UAV_SLOTS]),
    Extended(Rc<[Option<T>]>),
}

impl<T> Default for UavSlots<T> {
    fn default() -> Self {
        Self::Legacy(std::array::from_fn(|_| None))
    }
}

impl<T> Deref for UavSlots<T> {
    type Target = [Option<T>];

    fn deref(&self) -> &Self::Target {
        match self {
            Self::Legacy(slots) => slots,
            Self::Extended(slots) => slots,
        }
    }
}

impl<T: Clone> DerefMut for UavSlots<T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        match self {
            Self::Legacy(slots) => slots,
            Self::Extended(slots) => Rc::make_mut(slots),
        }
    }
}

impl<T: Clone> UavSlots<T> {
    pub fn reserve_slot(&mut self, index: usize) -> Result<()> {
        if index >= self.len() {
            debug_assert!(index < UAV_SLOTS);
            let mut slots = Vec::new();
            slots
                .try_reserve_exact(UAV_SLOTS)
                .map_err(|_| Error::OUT_OF_MEMORY)?;
            slots.extend_from_slice(self);
            slots.resize_with(UAV_SLOTS, || None);
            *self = Self::Extended(slots.into());
        }
        Ok(())
    }

    pub fn set(&mut self, index: usize, value: Option<T>) {
        if index < self.len() {
            self[index] = value;
        } else {
            debug_assert!(value.is_none());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn low_slots_remain_inline_and_expanded_snapshots_are_copy_on_write() {
        let mut bindings = UavSlots::default();
        bindings.set(7, Some(7));
        bindings.set(63, None);
        assert!(matches!(bindings, UavSlots::Legacy(_)));
        bindings.reserve_slot(63).unwrap();
        bindings.set(63, Some(63));
        let snapshot = bindings.clone();
        let (UavSlots::Extended(current), UavSlots::Extended(recorded)) = (&bindings, &snapshot)
        else {
            panic!("high slot did not promote the table");
        };
        assert!(Rc::ptr_eq(current, recorded));
        bindings.set(63, Some(62));
        assert_eq!(
            (snapshot[7], snapshot[63], bindings[63]),
            (Some(7), Some(63), Some(62))
        );
    }
}
