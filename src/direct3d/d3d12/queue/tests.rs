use super::*;
use crate::{
    direct3d::d3d12::{Devices, ResourceState},
    dxgi::{AdapterDesc, Factory},
    graphics::{Clear, DeviceLoss, Draw, PixelFormat, RenderError},
};
use std::{
    sync::{Arc, Mutex},
    task::{Context, Poll, Waker},
};

#[derive(Default)]
struct Probe {
    loss: DeviceLoss,
    colors: Vec<f32>,
    video: Vec<u64>,
    markers: Vec<BlitCompletion>,
    refuse: bool,
}

impl Renderer for Probe {
    fn video_support(&self) -> crate::graphics::VideoSupport {
        crate::graphics::VideoSupport {
            rgb: true,
            ..Default::default()
        }
    }
    fn process_video(
        &mut self,
        op: &crate::graphics::VideoProcess,
    ) -> std::result::Result<(), RenderError> {
        self.video.push(op.transform.frame);
        Ok(())
    }
    fn device_loss(&self) -> Option<DeviceLoss> {
        Some(self.loss.clone())
    }
    fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }
    fn clear(&mut self, clear: Clear<'_>) -> std::result::Result<(), RenderError> {
        self.colors.push(clear.color.unwrap()[0]);
        Ok(())
    }
    fn blit_completion(&mut self) -> std::result::Result<Option<BlitCompletion>, RenderError> {
        if self.refuse {
            return Err(RenderError::OutOfMemory);
        }
        let marker = BlitCompletion::default();
        self.markers.push(marker.clone());
        Ok(Some(marker))
    }
}

fn setup() -> (Probe, Device, CommandQueue) {
    let gpu = Probe::default();
    let adapter = Factory::new(vec![AdapterDesc::new(7)])
        .unwrap()
        .enum_adapter(0)
        .unwrap();
    let device = Devices::default().create(1, adapter, &gpu).unwrap();
    let queue = device
        .create_command_queue(QueueType::Direct, 0, 1)
        .unwrap();
    (gpu, device, queue)
}

fn clear(queue: &CommandQueue, red: f32) {
    let device = queue.device();
    let color = device
        .create_render_target(1, 1, PixelFormat::Abgr8888, ResourceState::RENDER_TARGET)
        .unwrap();
    let allocator = device.create_command_allocator(QueueType::Direct).unwrap();
    let mut list = device.create_command_list(0, &allocator).unwrap();
    list.clear_render_target(&color, [red, 0., 0., 1.]);
    list.close().unwrap();
    queue.execute_command_lists(&[&list]).unwrap();
    allocator.reset().unwrap();
}

#[test]
fn priority_and_ticket_order_batches_without_a_marker_per_group() {
    let (mut gpu, device, a) = setup();
    let b = device
        .create_command_queue(QueueType::Direct, 0, 0)
        .unwrap();
    let high = device
        .create_command_queue(QueueType::Direct, 100, 0)
        .unwrap();
    for (q, c) in [(&a, 0.1), (&b, 0.2), (&a, 0.3), (&high, 0.4)] {
        clear(q, c);
    }
    drop(high);
    device.submit(&mut gpu).unwrap();
    assert_eq!(gpu.colors, [0.4, 0.1, 0.2, 0.3]);
    assert_eq!(gpu.markers.len(), 1);
    let fence = device.create_fence(0, 0).unwrap();
    let one = fence.wait(1).unwrap();
    a.signal(&fence, 2).unwrap();
    b.signal(&fence, 0).unwrap();
    device.submit(&mut gpu).unwrap();
    assert!(!one.is_ready());
    assert_eq!(gpu.markers.len(), 1);
    gpu.markers[0].complete();
    assert!(one.is_ready());
    assert_eq!(fence.completed_value(), 0);
}

#[test]
fn dependent_work_yields_to_other_lanes_and_restarts_after_a_rewind() {
    let (mut gpu, device, consumer) = setup();
    let producer = device
        .create_command_queue(QueueType::Direct, 0, 0)
        .unwrap();
    let fence = device.create_fence(0, 0).unwrap();
    consumer.wait(&fence, 5).unwrap();
    clear(&consumer, 1.);
    clear(&producer, 0.5);
    producer.signal(&fence, 5).unwrap();
    producer.signal(&fence, 0).unwrap();
    assert_eq!(
        consumer.prepare_present(&mut gpu),
        Err(Error::WAS_STILL_DRAWING)
    );
    assert_eq!(gpu.colors, [0.5]);
    let mut progress = std::pin::pin!(device.queue_progress());
    let mut cx = Context::from_waker(Waker::noop());
    assert_eq!(progress.as_mut().poll(&mut cx), Poll::Pending);
    gpu.markers[0].complete();
    assert_eq!(progress.as_mut().poll(&mut cx), Poll::Ready(Ok(())));
    assert_eq!(fence.completed_value(), 0);
    consumer.prepare_present(&mut gpu).unwrap();
    assert_eq!(gpu.colors, [0.5, 1.]);
    assert!(!device.has_pending_work());
}

#[test]
fn second_wait_checks_eligibility_at_its_own_head_and_loss_cancels_the_tail() {
    let (mut gpu, device, q) = setup();
    let first = device.create_fence(0, 0).unwrap();
    let second = device.create_fence(2, 0).unwrap();
    let event = Arc::new(Mutex::new(false));
    let observed = event.clone();
    second
        .set_event_on_completion(3, Arc::new(move || *observed.lock().unwrap() = true))
        .unwrap();
    q.wait(&first, 1).unwrap();
    q.wait(&second, 2).unwrap();
    clear(&q, 0.7);
    second.signal(0).unwrap();
    first.signal(1).unwrap();
    device.submit(&mut gpu).unwrap();
    assert!(device.has_pending_work());
    assert!(!*event.lock().unwrap());
    gpu.loss.report();
    assert_eq!(device.submit(&mut gpu), Err(Error::DEVICE_REMOVED));
    assert!(gpu.colors.is_empty());
    assert!(!device.has_pending_work());
    assert_eq!(second.completed_value(), u64::MAX);
}

#[test]
fn rejected_queues_and_satisfied_waits_do_not_touch_the_backend() {
    let (mut gpu, device, q) = setup();
    let (_, other, _) = setup();
    let foreign = other.create_fence(1, 0).unwrap();
    assert_eq!(q.wait(&foreign, 1), Err(Error::INVALID_ARGUMENT));
    assert_eq!(q.signal(&foreign, 2), Err(Error::INVALID_ARGUMENT));
    for (kind, priority, mask) in [
        (QueueType::Bundle, 0, 1),
        (QueueType::Direct, 1, 1),
        (QueueType::Direct, 0, 2),
    ] {
        assert!(matches!(
            device.create_command_queue(kind, priority, mask),
            Err(Error::INVALID_ARGUMENT)
        ));
    }
    let ready = device.create_fence(u64::MAX, 0).unwrap();
    for threshold in 0..10000 {
        q.wait(&ready, threshold).unwrap();
    }
    assert!(!device.has_pending_work());
    device.submit(&mut gpu).unwrap();
    assert!(gpu.markers.is_empty());
}

#[test]
fn a_failed_marker_cannot_publish_a_later_signal_from_an_older_prefix() {
    let (mut gpu, device, q) = setup();
    let fence = device.create_fence(0, 0).unwrap();
    clear(&q, 0.1);
    device.submit(&mut gpu).unwrap();
    let pending = fence.wait(9).unwrap();
    clear(&q, 0.2);
    q.signal(&fence, 9).unwrap();
    q.signal(&fence, 10).unwrap();
    gpu.refuse = true;
    assert_eq!(device.submit(&mut gpu), Err(Error::DEVICE_REMOVED));
    gpu.refuse = false;
    gpu.markers[0].complete();
    assert_eq!(device.submit(&mut gpu), Err(Error::DEVICE_REMOVED));
    assert!(pending.result().unwrap().is_err());
    assert_eq!(fence.completed_value(), u64::MAX);
    assert!(!device.has_pending_work());
    assert_eq!(gpu.markers.len(), 1);
}

#[test]
fn repeated_peer_progress_does_not_grow_a_blocked_heads_observers() {
    let (mut gpu, device, q) = setup();
    let peer = device.create_command_queue(QueueType::Copy, 0, 0).unwrap();
    let gate = device.create_fence(0, 0).unwrap();
    let tick = device.create_fence(0, 0).unwrap();
    q.wait(&gate, 1).unwrap();
    let mut cx = Context::from_waker(Waker::noop());
    for value in 1..=100 {
        let mut progress = std::pin::pin!(device.queue_progress());
        assert_eq!(progress.as_mut().poll(&mut cx), Poll::Pending);
        assert_eq!(Arc::strong_count(&device.queues().changed), 2);
        peer.signal(&tick, value).unwrap();
        assert_eq!(progress.as_mut().poll(&mut cx), Poll::Ready(Ok(())));
        device.submit(&mut gpu).unwrap();
        assert_eq!(tick.completed_value(), value);
    }
    gate.signal(1).unwrap();
    device.submit(&mut gpu).unwrap();
    assert_eq!(Arc::strong_count(&device.queues().changed), 1);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn an_idle_host_can_retire_completed_charges_without_another_submission() {
    let (mut gpu, device, queue) = setup();
    let usage = || {
        device
            .dxgi_device()
            .adapter()
            .query_video_memory_info(device.process(), 0, 0)
            .unwrap()
            .current_usage
    };
    clear(&queue, 1.);
    device.submit(&mut gpu).unwrap();
    device.retire_completed();
    assert_eq!(usage(), 4);
    gpu.markers[0].complete();
    device.retire_completed();
    assert_eq!(usage(), 0);
    assert_eq!(gpu.markers.len(), 1);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn remapping_does_not_retire_the_previous_heap_before_gpu_completion() {
    use crate::{
        direct3d::d3d12::{Reserved, TextureHeap, TileHeap},
        graphics::tiled::{TILE_BYTES, TileCoordinate, TileRange, TileRangeKind, TileRegion},
    };
    let (mut gpu, device, queue) = setup();
    let texture = device
        .create_reserved_texture_2d(
            [128, 128],
            PixelFormat::Abgr8888,
            1,
            ResourceState::RENDER_TARGET,
        )
        .unwrap();
    let resource = Reserved::Texture(&texture);
    let bytes = u64::from(TILE_BYTES);
    let usage = || {
        device
            .dxgi_device()
            .adapter()
            .query_video_memory_info(device.process(), 0, 0)
            .unwrap()
            .current_usage
    };
    let region = [(
        TileCoordinate::default(),
        TileRegion {
            tiles: 1,
            box_size: None,
        },
    )];
    let heap = TextureHeap::new(&device, bytes, bytes, 0x84).unwrap();
    queue
        .update_tile_mappings(
            resource,
            &region,
            Some(TileHeap::Textures(&heap)),
            vec![TileRange {
                count: 1,
                kind: TileRangeKind::Sequential { first_tile: 0 },
            }],
        )
        .unwrap();
    let allocator = device.create_command_allocator(QueueType::Direct).unwrap();
    let mut list = device.create_command_list(0, &allocator).unwrap();
    list.clear_render_target(&texture, [1., 0., 0., 1.]);
    list.close().unwrap();
    queue.execute_command_lists(&[&list]).unwrap();
    queue
        .update_tile_mappings(
            resource,
            &region,
            None,
            vec![TileRange {
                count: 1,
                kind: TileRangeKind::Null,
            }],
        )
        .unwrap();
    drop(heap);
    device.submit(&mut gpu).unwrap();
    assert_eq!(gpu.colors, [1.]);
    assert_eq!(usage(), bytes);
    gpu.markers[0].complete();
    device.retire_completed();
    assert_eq!(usage(), 0);
}

#[test]
fn fence_barriers_commit_only_after_group_preflight_and_gpu_retirement() {
    use crate::direct3d::d3d12::Barriers;
    let (mut gpu, device, q) = setup();
    let local = Rc::new(device.create_fence(0, 8).unwrap());
    let external = device.create_fence(0, 24).unwrap();
    let consumer = device
        .create_command_queue(QueueType::Direct, 0, 0)
        .unwrap();
    assert_eq!(local.completed_value(), u64::MAX);
    assert_eq!(q.wait(&local, 1), Err(Error::INVALID_ARGUMENT));
    assert_eq!(q.signal(&local, 1), Err(Error::INVALID_ARGUMENT));
    assert!(local.wait(1).is_err());
    assert!(device.wait_multiple(&[(&local, 1)], 0).is_err());
    for flags in [9, 16, 25] {
        assert!(matches!(
            device.create_fence(0, flags),
            Err(Error::INVALID_ARGUMENT)
        ));
    }
    local.signal(2).unwrap();
    let high = 0x1234_5678_9abc_def0;
    let allocator = device.create_command_allocator(QueueType::Direct).unwrap();
    let list = |value| {
        let mut l = device.create_command_list(0, &allocator).unwrap();
        l.wait_barrier(Barriers::default(), &[(local.clone(), 2)])
            .unwrap();
        l.signal_barrier(Barriers::default(), &local, high).unwrap();
        l.signal_barrier(Barriers::default(), &external, high)
            .unwrap();
        l.signal_barrier(Barriers::default(), &local, value)
            .unwrap();
        l.wait_barrier(Barriers::default(), &[(local.clone(), high)])
            .unwrap();
        l.close().unwrap();
        l
    };
    consumer.wait(&external, high).unwrap();
    clear(&consumer, 0.5);
    q.execute_command_lists(&[&list(1)]).unwrap();
    assert_eq!(device.submit(&mut gpu), Err(Error::INVALID_ARGUMENT));
    assert_eq!(external.completed_value(), 0);
    assert!(gpu.markers.is_empty());
    q.execute_command_lists(&[&list(high)]).unwrap();
    device.submit(&mut gpu).unwrap();
    assert_eq!(local.signal(0), Err(Error::INVALID_ARGUMENT));
    assert_eq!(external.completed_value(), 0);
    assert!(gpu.colors.is_empty());
    gpu.markers[0].complete();
    assert_eq!(external.completed_value(), high);
    local.signal(1).unwrap();
    device.submit(&mut gpu).unwrap();
    assert_eq!(gpu.colors, [0.5]);
}

#[test]
fn video_list_rejects_graphics_and_publishes_frames_before_signals() {
    use crate::{
        direct3d::d3d12::Transition,
        graphics::{Rect, VideoField, VideoTransform},
    };
    use ResourceState as S;
    let (mut gpu, device, graphics) = setup();
    let video = device
        .create_command_queue(QueueType::VideoProcess, 0, 0)
        .unwrap();
    let alloc = device
        .create_command_allocator(QueueType::VideoProcess)
        .unwrap();
    let src = device
        .create_render_target(4, 4, PixelFormat::Abgr8888, S::COMMON)
        .unwrap();
    let dst = device
        .create_render_target(4, 4, PixelFormat::Abgr8888, S::COMMON)
        .unwrap();
    let mut wrong = device.create_command_list(0, &alloc).unwrap();
    wrong.clear_render_target(&dst, [0.; 4]);
    assert_eq!(wrong.close(), Err(Error::INVALID_ARGUMENT));
    let mut list = device.create_command_list(0, &alloc).unwrap();
    list.transition_texture(&src, S::COMMON, S::VIDEO_PROCESS_READ, Transition::Full);
    list.transition_texture(&dst, S::COMMON, S::VIDEO_PROCESS_WRITE, Transition::Full);
    let rect = Rect {
        left: 0,
        top: 0,
        right: 4,
        bottom: 4,
    };
    for frame in [11, 12] {
        list.process_video(
            &src,
            &dst,
            VideoTransform {
                source: rect,
                destination: rect,
                frame,
                field: VideoField::Progressive,
                bt709: false,
                limited: false,
                alpha: 1.,
                background: [0.; 4],
            },
        );
    }
    list.transition_texture(&dst, S::VIDEO_PROCESS_WRITE, S::COMMON, Transition::Full);
    list.close().unwrap();
    assert_eq!(
        graphics.execute_command_lists(&[&list]),
        Err(Error::INVALID_ARGUMENT)
    );
    let done = device.create_fence(0, 0).unwrap();
    video.execute_command_lists(&[&list]).unwrap();
    video.signal(&done, 1).unwrap();
    assert!(gpu.video.is_empty());
    device.submit(&mut gpu).unwrap();
    assert_eq!(gpu.video, [11, 12]);
    assert_eq!(dst.state(), S::COMMON);
    assert_eq!(done.completed_value(), 0);
    gpu.markers[0].complete();
    assert_eq!(done.completed_value(), 1);
}
