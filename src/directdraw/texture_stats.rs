//! Debug DirectX 7 texture counters. A published texture owns one identity
//! across duplicate views, faces and mip levels. The renderer may retain its
//! physical memory after the last guest reference has gone away.
use super::Surface;
use crate::graphics::ManagedObserver;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
    },
};

#[derive(Default, Debug)]
pub(crate) struct Activity {
    pub loads: u32,
    pub loaded_bytes: u32,
    pub preloads: u32,
    pub sets: u32,
    creates: u32,
    destroys: u32,
    pub priorities: u32,
    pub lods: u32,
    pub locks: u32,
    pub dcs: u32,
}

#[derive(Default, Debug)]
struct Frame {
    thrashing: bool,
    downloaded: u32,
    evictions: u32,
    creates: u32,
    used: BTreeSet<u64>,
    used_resident: BTreeSet<u64>,
}

#[derive(Default, Debug)]
struct Counters {
    activity: Activity,
    managed: u32,
    managed_bytes: u64,
    resident: BTreeMap<u64, u64>,
    last_priority: u32,
    current: Frame,
    completed: Option<Frame>,
}

#[derive(Default, Debug, Clone)]
pub(crate) struct TextureStats(Arc<Mutex<Counters>>);

#[derive(Debug)]
pub(super) struct Texture {
    stats: TextureStats,
    id: u64,
    managed_bytes: u64,
    video: bool,
    pub priority: AtomicU32,
}

impl TextureStats {
    pub(super) fn create(&self, id: u64, managed_bytes: u64, video: bool) -> Arc<Texture> {
        let mut state = self.0.lock().unwrap();
        if managed_bytes != 0 {
            state.managed += 1;
            state.managed_bytes += managed_bytes;
        }
        state.activity.creates = state.activity.creates.wrapping_add(1);
        Arc::new(Texture {
            stats: self.clone(),
            id,
            managed_bytes,
            video,
            priority: AtomicU32::default(),
        })
    }
    pub(crate) fn record(&self, update: impl FnOnce(&mut Activity)) {
        update(&mut self.0.lock().unwrap().activity);
    }
    pub(crate) fn end_scene(&self) {
        let mut state = self.0.lock().unwrap();
        state.completed = Some(std::mem::take(&mut state.current));
    }
    pub(crate) fn texturing(&self) -> [u32; 10] {
        let state = self.0.lock().unwrap();
        let a = &state.activity;
        [
            a.loads,
            a.loaded_bytes,
            a.preloads,
            a.sets,
            a.creates,
            a.destroys,
            a.priorities,
            a.lods,
            a.locks,
            a.dcs,
        ]
    }
    pub(crate) fn manager(&self) -> [u32; 11] {
        let state = self.0.lock().unwrap();
        let frame = state.completed.as_ref().unwrap_or(&state.current);
        // DX7 d3dcaps.h includes dwApproxBytesDownloaded immediately
        // after bThrashing, even though the original help page omits it.
        [
            frame.thrashing as u32,
            frame.downloaded,
            frame.evictions,
            frame.creates,
            frame.used.len() as u32,
            frame.used_resident.len() as u32,
            state.resident.len() as u32,
            state.resident.values().sum::<u64>() as u32,
            state.managed,
            state.managed_bytes as u32,
            state.last_priority,
        ]
    }
}

impl Drop for Texture {
    fn drop(&mut self) {
        let mut state = self.stats.0.lock().unwrap();
        state.activity.destroys = state.activity.destroys.wrapping_add(1);
        if self.managed_bytes != 0 {
            state.managed -= 1;
            state.managed_bytes -= self.managed_bytes;
            state.resident.remove(&self.id);
        }
    }
}

impl ManagedObserver for Texture {
    fn reserve(&self, bytes: u64) {
        let mut state = self.stats.0.lock().unwrap();
        let allocated = state.resident.entry(self.id).or_default();
        *allocated += bytes;
        if *allocated == bytes {
            let frame = &mut state.current;
            frame.creates = frame.creates.wrapping_add(1);
        }
    }
    fn release(&self, bytes: u64) {
        let mut state = self.stats.0.lock().unwrap();
        let allocated = state.resident.get_mut(&self.id).unwrap();
        *allocated -= bytes;
        if *allocated == 0 {
            state.resident.remove(&self.id);
            state.last_priority = self.priority.load(Ordering::Relaxed);
            let frame = &mut state.current;
            frame.evictions = frame.evictions.wrapping_add(1);
            // The DX7 SDK defines thrashing as eviction of a texture
            // used during the current frame. A preload alone is not a use.
            frame.thrashing |= frame.used.contains(&self.id);
        }
    }
    #[cfg(any(test, target_arch = "wasm32"))]
    fn uploaded(&self, bytes: u64) {
        let mut state = self.stats.0.lock().unwrap();
        let downloaded = &mut state.current.downloaded;
        *downloaded = downloaded.wrapping_add(bytes as u32);
    }
}

impl Texture {
    pub(super) fn used(&self) {
        let mut state = self.stats.0.lock().unwrap();
        state.current.used.insert(self.id);
        if self.video || state.resident.contains_key(&self.id) {
            state.current.used_resident.insert(self.id);
        }
    }
}

impl Surface {
    pub(crate) fn texture_stats(&self) -> Option<&TextureStats> {
        self.inner.creator.inner.texture_stats.as_ref()
    }
    pub(crate) fn record_texture_use(&self) {
        if let Some(texture) = self.inner.texture.get() {
            texture.used();
        }
    }
    pub(super) fn record_texture_call(&self, update: impl FnOnce(&mut Activity)) {
        if let Some(texture) = self.inner.texture.get() {
            texture.stats.record(update);
        }
    }
}
