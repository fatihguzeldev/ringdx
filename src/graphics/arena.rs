use std::sync::atomic::{AtomicU32, Ordering};

static NEXT_GENERATION: AtomicU32 = AtomicU32::new(1);

struct Slot<T> {
    generation: u32,
    value: Option<T>,
}

/// Identifiers from different stores cannot name one another's live slots.
pub struct Arena<T> {
    slots: Vec<Slot<T>>,
    free: Vec<u32>,
    len: usize,
}

impl<T> Default for Arena<T> {
    fn default() -> Self {
        Self {
            slots: Vec::new(),
            free: Vec::new(),
            len: 0,
        }
    }
}

impl<T> Arena<T> {
    pub fn insert(&mut self, value: T) -> u64 {
        let generation = NEXT_GENERATION
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                value.checked_add(1)
            })
            .expect("ringdx handle space exhausted");
        let index = if let Some(index) = self.free.pop() {
            self.slots[index as usize] = Slot {
                generation,
                value: Some(value),
            };
            index
        } else {
            let index = u32::try_from(self.slots.len()).expect("ringdx slot space exhausted");
            self.slots.push(Slot {
                generation,
                value: Some(value),
            });
            index
        };
        self.len += 1;
        Self::handle(index, generation)
    }

    pub fn get(&self, id: u64) -> Option<&T> {
        let slot = self.slots.get(id as u32 as usize)?;
        (slot.generation == (id >> 32) as u32).then_some(())?;
        slot.value.as_ref()
    }

    pub fn get_mut(&mut self, id: u64) -> Option<&mut T> {
        let slot = self.slots.get_mut(id as u32 as usize)?;
        (slot.generation == (id >> 32) as u32).then_some(())?;
        slot.value.as_mut()
    }

    pub fn remove(&mut self, id: u64) -> Option<T> {
        let index = id as u32;
        let slot = self.slots.get_mut(index as usize)?;
        if slot.generation != (id >> 32) as u32 {
            return None;
        }
        let value = slot.value.take()?;
        self.free.push(index);
        self.len -= 1;
        Some(value)
    }

    pub fn iter(&self) -> impl Iterator<Item = (u64, &T)> {
        self.slots.iter().enumerate().filter_map(|(index, slot)| {
            let value = slot.value.as_ref()?;
            Some((Self::handle(index as u32, slot.generation), value))
        })
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn contains(&self, id: u64) -> bool {
        self.get(id).is_some()
    }

    fn handle(index: u32, generation: u32) -> u64 {
        (u64::from(generation) << 32) | u64::from(index)
    }
}
