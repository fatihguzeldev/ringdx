use super::*;
use std::sync::atomic::AtomicUsize;

#[test]
fn full_width_waits_latch_before_a_reentrant_rewind() {
    let fence = Timeline::new(0, 0, DeviceLoss::default(), 1).unwrap();
    let high = 1 << 58;
    let calls = Arc::new(AtomicUsize::new(0));
    let rewind = fence.clone();
    let fired = calls.clone();
    fence
        .subscribe(
            high,
            Arc::new(move || {
                fired.fetch_add(1, Ordering::Relaxed);
                rewind.signal(1).unwrap();
            }),
        )
        .unwrap();
    let wait = fence.wait(high + 1).unwrap();
    let next = fence.wait(u64::MAX).unwrap();
    let marker = BlitCompletion::default();
    fence.signal_after(high + 1, Some(marker.clone())).unwrap();
    assert_eq!(wait.result(), None);
    marker.complete();
    assert_eq!(wait.result(), Some(Ok(())));
    assert_eq!(fence.completed_value(), 1);
    assert!(!fence.wait(high).unwrap().is_ready());
    assert!(!next.is_ready());
    fence.signal(u64::MAX).unwrap();
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    assert_eq!(next.result(), Some(Ok(())));
}

#[test]
fn cancellation_and_loss_cannot_be_overridden_by_late_retirement() {
    let loss = DeviceLoss::default();
    let fence = Timeline::new(1, 0, loss.clone(), 2).unwrap();
    drop(fence.wait(5).unwrap());
    assert!(fence.0.state.lock().unwrap().watchers.is_empty());
    let marker = BlitCompletion::default();
    fence.signal_after(8, Some(marker.clone())).unwrap();
    let pending = fence.wait(8).unwrap();
    let done = fence.wait(1).unwrap();
    loss.report();
    marker.complete();
    assert_eq!(fence.completed_value(), u64::MAX);
    assert_eq!(done.result(), Some(Ok(())));
    assert_eq!(pending.result(), Some(Err(FenceError::REMOVED)));
    assert_eq!(fence.signal(0), Err(FenceError::REMOVED));
    assert!(matches!(fence.wait(0), Err(FenceError::REMOVED)));
}
