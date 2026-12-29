//! A device has one live static sampler budget. Register, space and visibility
//! affect the root layout but do not make a distinct sampler state.
use super::{Error, Result, signature::sampler, word};
use crate::graphics::modern::SamplerBinding;
use std::{
    cell::RefCell,
    collections::HashMap,
    rc::{Rc, Weak},
};

const CAPACITY: usize = 2032;
type Key = [u32; 10];
type Entries = RefCell<HashMap<Key, Weak<Sampler>>>;

#[derive(Default)]
pub(in crate::direct3d::d3d12) struct StaticSamplers(Rc<Entries>);

#[derive(Debug)]
pub(super) struct Sampler {
    pub(super) state: SamplerBinding,
    pub(super) key: Key,
    owner: Weak<Entries>,
}

impl PartialEq for Sampler {
    fn eq(&self, other: &Self) -> bool {
        self.state == other.state
    }
}

impl Drop for Sampler {
    fn drop(&mut self) {
        if let Some(pool) = self.owner.upgrade() {
            pool.borrow_mut().remove(&self.key);
        }
    }
}

impl StaticSamplers {
    pub(super) fn intern(&self, bytes: &[u8]) -> Result<Rc<Sampler>> {
        let state = sampler(bytes, true)?;
        let mut key: Key = std::array::from_fn(|i| word(bytes, i * 4));
        // Ignore fields that do not take part in the effective filter or address mode.
        key[5] = u32::from(state.max_anisotropy().unwrap_or_default());
        if state.comparison().is_none() {
            key[6] = 0;
        }
        if !key[1..4].contains(&4) {
            key[7] = 0;
        }
        for i in [4, 8, 9] {
            if f32::from_bits(key[i]) == 0. {
                key[i] = 0;
            }
        }
        let mut entries = self.0.borrow_mut();
        if let Some(entry) = entries.get(&key).and_then(Weak::upgrade) {
            return Ok(entry);
        }
        if entries.len() >= CAPACITY {
            return Err(Error::OUT_OF_MEMORY);
        }
        entries.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
        let entry = Rc::new(Sampler {
            state,
            key,
            owner: Rc::downgrade(&self.0),
        });
        entries.insert(key, Rc::downgrade(&entry));
        Ok(entry)
    }
}

#[test]
fn static_budget_is_unique_per_device_and_reclaimed_with_the_last_signature() {
    let pool = StaticSamplers::default();
    let desc = |n: u32| {
        [0u32, 1, 2, 3, 0, 1, 8, 0, 0, (n as f32).to_bits(), n, 0, 1]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>()
    };
    let mut active = (0..CAPACITY as u32)
        .map(|i| pool.intern(&desc(i)).unwrap())
        .collect::<Vec<_>>();
    let mut other = desc(0);
    other[40..44].copy_from_slice(&999u32.to_le_bytes());
    other[20..24].copy_from_slice(&16u32.to_le_bytes());
    let alias = pool.intern(&other).unwrap();
    assert!(Rc::ptr_eq(&active[0], &alias));
    active.swap_remove(0);
    let new = desc(CAPACITY as u32);
    assert_eq!(pool.intern(&new), Err(Error::OUT_OF_MEMORY));
    assert!(StaticSamplers::default().intern(&new).is_ok());
    drop(alias);
    active.push(pool.intern(&new).unwrap());
    drop(active);
    assert!(pool.0.borrow().is_empty());
}
