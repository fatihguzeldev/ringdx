//! Test-only, per-thread allocation accounting. Never formats or allocates in
//! allocator callbacks. Captures one synchronous operation at a time.
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Stats {
    /// Successful allocations and reallocations.
    pub calls: u64,
    /// Requested bytes, including full replacement sizes on reallocation.
    pub bytes: u64,
    /// High-water mark of the net live byte delta.
    pub peak: i64,
    /// Net live byte delta. Freeing a pre-existing object can make it negative.
    pub live: i64,
}

thread_local! {
    static ACTIVE: Cell<Option<Stats>> = const { Cell::new(None) };
}

pub(crate) fn measure<T>(operation: impl FnOnce() -> T) -> (T, Stats) {
    struct Clear;
    impl Drop for Clear {
        fn drop(&mut self) {
            ACTIVE.set(None);
        }
    }
    assert!(
        ACTIVE.get().is_none(),
        "allocation measurements cannot nest"
    );
    ACTIVE.set(Some(Stats::default()));
    let _clear = Clear;
    let result = operation();
    (result, ACTIVE.take().unwrap())
}

fn record(new: usize, old: usize) {
    let _ = ACTIVE.try_with(|counter| {
        if let Some(mut stats) = counter.get() {
            stats.calls += u64::from(new != 0);
            stats.bytes += new as u64;
            stats.live += new as i64 - old as i64;
            stats.peak = stats.peak.max(stats.live);
            counter.set(Some(stats));
        }
    });
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

struct Counting;
// SAFETY: every callback forwards the original pointer, size and layout to
// System, and records the result without touching the allocated memory.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            record(layout.size(), 0);
        }
        ptr
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc_zeroed(layout) };
        if !ptr.is_null() {
            record(layout.size(), 0);
        }
        ptr
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        let ptr = unsafe { System.realloc(ptr, layout, size) };
        if !ptr.is_null() {
            record(size, layout.size());
        }
        ptr
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) };
        record(0, layout.size());
    }
}

#[test]
fn realloc_and_drop_affect_live_bytes_only_inside_the_measured_scope() {
    use std::hint::black_box;
    let (bytes, first) = measure(|| {
        let mut bytes = black_box(vec![0u8; 16]);
        bytes.reserve_exact(48);
        black_box(bytes)
    });
    assert_eq!(
        first,
        Stats {
            calls: 2,
            bytes: 80,
            peak: 64,
            live: 64
        }
    );
    let (_, second) = measure(|| drop(bytes));
    assert_eq!(
        second,
        Stats {
            live: -64,
            ..Stats::default()
        }
    );
    assert_eq!(measure(|| ()).1, Stats::default());
}
