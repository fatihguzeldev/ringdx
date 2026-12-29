pub(crate) mod coverage;

mod completion;
pub(crate) mod compressed;
#[cfg(any(target_arch = "wasm32", test))]
pub(crate) mod compressed_decode;
pub mod fence;
#[cfg(any(target_arch = "wasm32", test))]
pub(crate) mod flip_timeline;
pub use completion::BlitCompletion;
pub use compressed::CompressedFormat;
mod image;
mod memory;
pub(crate) mod typed_format;
pub use typed_format::TypedFormat;
mod video;
pub use video::{ChromaLayout, VideoField, VideoProcess, VideoSupport, VideoTransform};
pub mod video_format;
pub use video_format::{VideoFormat, VideoView};
pub mod modern;
pub mod overlay;
pub mod programmable;
pub mod tiled;
pub(crate) use memory::{AdapterBudget, ManagedObserver, ResidencyBatch};
pub use memory::{AllocationCharge, VideoMemory, VideoMemoryInfo, VideoReservation};

pub use image::{CallerImageMemory, Image, ImageError, PackedRgbFormat, PixelFormat, WeakImage};
pub(crate) use image::{ImageMapping, OverlayLease};

// Guest handles for shared textures and fences must never alias, even after close.
pub(crate) fn next_object_id() -> Option<u64> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
        .ok()
}

/// Pointer width of the Windows caller, independent of the Rust target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerWidth {
    Bits32,
    Bits64,
}

mod render;
pub use render::*;

// Wasm's bytewise memcmp dominates small, frequently reused geometry. Read
// whole words without imposing alignment on caller streams or their strides.
pub(crate) fn same_bytes(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let (words_a, tail_a) = a.as_chunks::<8>();
    let (words_b, tail_b) = b.as_chunks::<8>();
    words_a
        .iter()
        .zip(words_b)
        .all(|(x, y)| u64::from_ne_bytes(*x) == u64::from_ne_bytes(*y))
        && tail_a == tail_b
}

#[cfg(test)]
#[test]
fn geometry_comparison_includes_unaligned_words_trailing_bytes_and_length() {
    let source = [0x5a; 40];
    for len in 0..24 {
        let input = &source[1..1 + len];
        let mut snapshot = source[3..3 + len].to_vec();
        assert!(same_bytes(input, &snapshot));
        assert!(!same_bytes(input, &source[..len + 8]));
        for i in 0..len {
            snapshot[i] ^= 1;
            assert!(!same_bytes(input, &snapshot));
            snapshot[i] ^= 1;
        }
    }
}
