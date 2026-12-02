use super::{Error, Result};
use std::{
    cell::RefCell,
    collections::HashMap,
    hash::Hash,
    rc::{Rc, Weak},
};

pub(super) struct StateCache<K, V>(RefCell<HashMap<K, Weak<V>>>);

impl<K, V> Default for StateCache<K, V> {
    fn default() -> Self {
        Self(RefCell::default())
    }
}

impl<K: Eq + Hash, V> StateCache<K, V> {
    pub(super) fn intern(&self, key: K, desc: V) -> Result<Rc<V>> {
        const MAX_STATES: usize = 4096;
        let mut values = self.0.borrow_mut();
        if let Some(value) = values.get(&key).and_then(Weak::upgrade) {
            return Ok(value);
        }
        if values.len() == MAX_STATES {
            values.retain(|_, value| value.strong_count() != 0);
            if values.len() == MAX_STATES {
                return Err(Error::TOO_MANY_UNIQUE_STATE_OBJECTS);
            }
        }
        values.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
        let value = Rc::new(desc);
        values.insert(key, Rc::downgrade(&value));
        Ok(value)
    }
}
