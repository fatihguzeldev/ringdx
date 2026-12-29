use super::*;

#[test]
fn device8_and_resource2_preserve_inherited_call_frames() {
    use Interface::{Device12_3, Device12_8, Resource12, Resource12_2};
    assert!(Device12_8.derives(Device12_3));
    assert!(Resource12_2.derives(Resource12));
    for (interface, slot, words, result) in [
        (Device12_8, 50, 7, ReturnValue::HResult(0)),
        (Device12_8, 51, 6, ReturnValue::HResult(0)),
        (Device12_8, 56, 6, ReturnValue::Pointer(0)),
        (Device12_8, 58, 1, ReturnValue::Void),
        (Device12_8, 68, 6, ReturnValue::Pointer(0)),
        (Device12_8, 69, 9, ReturnValue::HResult(0)),
        (Device12_8, 70, 9, ReturnValue::HResult(0)),
        (Device12_8, 71, 4, ReturnValue::Void),
        (Device12_8, 72, 10, ReturnValue::Void),
        (Resource12_2, 10, 2, ReturnValue::Pointer(0)),
        (Resource12_2, 15, 3, ReturnValue::HResult(0)),
        (Resource12_2, 16, 2, ReturnValue::Pointer(0)),
    ] {
        let sig = interface.signature(slot).unwrap();
        let done = sig
            .complete(Frame::X86 { stack_pointer: 0 }, Ok(0))
            .unwrap();
        assert_eq!(done.x86_stack_argument_bytes, words * 4);
        assert_eq!(done.value, result);
    }
    assert!(Device12_8.signature(73).is_none());
    assert!(Resource12_2.signature(17).is_none());
}

#[test]
fn device8_returns_closed_lists_and_removes_only_its_device() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut guest = Guest::new(width);
        let mut process = Process::new(factory());
        let output = guest.base + 64;
        let iid = guest.store(96, &Interface::Device12_8.iid());
        let allocator_iid = guest.store(112, &Interface::CommandAllocator12.iid());
        let list_iid = guest.store(128, &Interface::GraphicsCommandList12.iid());
        process
            .bind_d3d12_device(&mut guest, &Backend, 0, output)
            .unwrap();
        let base = memory::pointer(&guest, output).unwrap();
        macro_rules! call {
            ($object:expr, $slot:expr, $args:expr) => {
                ready(process.invoke(&mut guest, &mut Backend, $object, $slot, $args))
            };
        }
        call!(base, 0, &[iid, output]).unwrap();
        let device = memory::pointer(&guest, output).unwrap();
        assert_eq!(
            guest.interface(base).unwrap().id,
            guest.interface(device).unwrap().id
        );
        call!(device, 9, &[0, allocator_iid, output]).unwrap();
        let allocator = memory::pointer(&guest, output).unwrap();
        assert!(call!(device, 51, &[0, 0, 1, list_iid, output]).is_err());
        call!(device, 51, &[0, 0, 0, list_iid, output]).unwrap();
        let list = memory::pointer(&guest, output).unwrap();
        assert!(call!(list, 9, &[]).is_err());
        call!(list, 10, &[allocator, 0]).unwrap();
        call!(list, 9, &[]).unwrap();
        let count = guest.store(152, &99u32.to_le_bytes());
        call!(device, 59, &[count, 0]).unwrap();
        assert_eq!(memory::read::<4>(&guest, count).unwrap(), [0; 4]);
        process
            .bind_d3d12_device(&mut guest, &Backend, 0, output)
            .unwrap();
        let same = memory::pointer(&guest, output).unwrap();
        assert_eq!(guest.interface(same), guest.interface(base));
        let mut separate = Process::new(factory());
        let mut other_guest = Guest::new(width);
        let address = other_guest.base + 64;
        separate
            .bind_d3d12_device(&mut other_guest, &Backend, 0, address)
            .unwrap();
        let other = memory::pointer(&other_guest, address).unwrap();
        call!(device, 58, &[]).unwrap();
        assert_eq!(call!(base, 37, &[]), Err(Error::DEVICE_REMOVED));
        assert_eq!(call!(same, 37, &[]), Err(Error::DEVICE_REMOVED));
        ready(separate.invoke(&mut other_guest, &mut Backend, other, 37, &[])).unwrap();
    }
}

#[test]
fn explicit_queue_and_fence_keep_parent_identity_and_full_width() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut guest = Guest::new(width);
        let mut process = Process::new(factory());
        let output = guest.base + 64;
        let dev_iid = guest.store(96, &Interface::Device12.iid());
        let queue_iid = guest.store(128, &Interface::CommandQueue12.iid());
        let fence_iid = guest.store(144, &Interface::Fence12.iid());
        let desc = guest.store(192, &[0; 16]);
        let f = frame(&mut guest, 800, &[0, 0xb000, dev_iid, output], None);
        assert_eq!(
            ready(process.invoke_export(&mut guest, &mut Backend, Export::D3D12CreateDevice, f))
                .unwrap()
                .value,
            ReturnValue::HResult(Error::UNSUPPORTED.0)
        );
        process
            .bind_d3d12_device(&mut guest, &Backend, 0, output)
            .unwrap();
        let device = memory::pointer(&guest, output).unwrap();
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(process.invoke(&mut guest, &mut Backend, $o, $s, $a))
            };
        }
        call!(device, 8, &[desc, queue_iid, output]).unwrap();
        let queue = memory::pointer(&guest, output).unwrap();
        call!(queue, 7, &[dev_iid, output]).unwrap();
        let parent = memory::pointer(&guest, output).unwrap();
        assert_eq!(
            guest.interface(parent).unwrap(),
            guest.interface(device).unwrap()
        );
        call!(device, 36, &[0, 0, fence_iid, output]).unwrap();
        let fence = memory::pointer(&guest, output).unwrap();
        let high = (1u64 << 59) + 123;
        let words = if width == PointerWidth::Bits32 {
            vec![queue, fence, high as u32 as u64, high >> 32]
        } else {
            vec![queue, fence, high]
        };
        let f = frame(&mut guest, 800, &words, None);
        let complete = ready(process.invoke_frame(&mut guest, &mut Backend, 14, f)).unwrap();
        assert_eq!(complete.value, ReturnValue::HResult(0));
        assert_eq!(
            complete.x86_stack_argument_bytes,
            if width == PointerWidth::Bits32 { 16 } else { 0 }
        );
        assert_eq!(call!(fence, 8, &[]), Ok(high));
    }
}

use crate::{
    direct3d::d3d12 as api,
    graphics::{BlitCompletion, modern::BufferMemory},
};
#[derive(Default)]
struct Pinned(RefCell<[u8; 8]>);
impl api::BufferLease for Pinned {
    fn read(&self, offset: u32, dst: &mut [u8]) -> api::Result<()> {
        dst.copy_from_slice(&self.0.borrow()[offset as usize..][..dst.len()]);
        Ok(())
    }
    fn write(&self, offset: u32, src: &[u8]) -> api::Result<()> {
        self.0.borrow_mut()[offset as usize..][..src.len()].copy_from_slice(src);
        Ok(())
    }
}
struct MappedGuest {
    guest: Guest,
    upload: Rc<Pinned>,
    result: Rc<Pinned>,
    grants: u32,
}
impl Host for MappedGuest {
    fn pointer_width(&self) -> PointerWidth {
        self.guest.width
    }
    fn validate_read(&self, p: u64, n: usize) -> Result<()> {
        self.guest.validate_read(p, n)
    }
    fn validate_write(&self, p: u64, n: usize) -> Result<()> {
        self.guest.validate_write(p, n)
    }
    fn read(&self, p: u64, dst: &mut [u8]) -> Result<()> {
        self.guest.read(p, dst)
    }
    fn interface(&self, p: u64) -> Result<InterfaceRef> {
        self.guest.interface(p)
    }
    fn publish(&mut self, writes: &[Write<'_>]) -> Result<()> {
        self.guest.publish(writes)
    }
    fn d3d12_buffer_mapping(&mut self, size: u32, writable: bool) -> Result<BufferMapping12> {
        assert_eq!(size, 8);
        self.grants += 1;
        Ok(BufferMapping12 {
            address: self.guest.base + if writable { 600 } else { 620 },
            lease: if writable {
                self.upload.clone()
            } else {
                self.result.clone()
            },
        })
    }
}
#[derive(Default)]
struct Copies(std::collections::VecDeque<Box<dyn FnOnce()>>);
impl Renderer for Copies {
    fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }
    fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }
    fn copy_modern_buffer(
        &mut self,
        src: &BufferMemory,
        from: u32,
        dst: &BufferMemory,
        to: u32,
        len: u32,
    ) -> std::result::Result<(), RenderError> {
        dst.write_upload(
            to as usize,
            &src.cpu_contents().unwrap()[from as usize..][..len as usize],
        )
    }
    fn publish_buffer_range(
        &mut self,
        b: &BufferMemory,
        r: std::ops::Range<u32>,
        after: Option<BlitCompletion>,
        deliver: impl FnOnce(std::result::Result<&[u8], RenderError>) + 'static,
    ) -> std::result::Result<BlitCompletion, RenderError> {
        let bytes = b.cpu_contents().unwrap();
        let done = BlitCompletion::default();
        let receipt = done.clone();
        self.0.push_back(Box::new(move || {
            assert!(after.is_none_or(|x| x.is_complete()));
            deliver(Ok(&bytes[r.start as usize..r.end as usize]));
            done.complete()
        }));
        Ok(receipt)
    }
}

#[test]
fn guest_lists_reuse_the_same_pointer_across_two_fenced_publications() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut guest = Guest::new(width);
        let out = guest.base + 64;
        let qiid = guest.store(96, &Interface::CommandQueue12.iid());
        let aiid = guest.store(112, &Interface::CommandAllocator12.iid());
        let liid = guest.store(128, &Interface::GraphicsCommandList12.iid());
        let riid = guest.store(144, &Interface::Resource12.iid());
        let fiid = guest.store(160, &Interface::Fence12.iid());
        let empty = guest.store(176, &[0; 16]);
        let upload = guest.store(192, &2u32.to_le_bytes());
        let readback = guest.store(216, &3u32.to_le_bytes());
        let desc = guest.base + 240;
        for (off, v) in [(0, 1u32), (16, 8), (24, 1), (28, 0x10001), (36, 1), (44, 1)] {
            guest.store(240 + off, &v.to_le_bytes());
        }
        let mut host = MappedGuest {
            guest,
            upload: Default::default(),
            result: Default::default(),
            grants: 0,
        };
        let mut process = Process::new(factory());
        let mut gpu = Copies::default();
        process.bind_d3d12_device(&mut host, &gpu, 0, out).unwrap();
        let device = memory::pointer(&host, out).unwrap();
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(process.invoke(&mut host, &mut gpu, $o, $s, $a)).unwrap()
            };
        }
        macro_rules! create {
            ($s:expr,$a:expr) => {{
                call!(device, $s, $a);
                memory::pointer(&host, out).unwrap()
            }};
        }
        let queue = create!(8, &[empty, qiid, out]);
        let alloc = create!(9, &[0, aiid, out]);
        let list = create!(12, &[0, 0, alloc, 0, liid, out]);
        let fence = create!(36, &[0, 0, fiid, out]);
        let src = create!(27, &[upload, 0, desc, 0xac3, 0, riid, out]);
        let dst = create!(27, &[readback, 0, desc, 0x400, 0, riid, out]);
        for _ in 0..2 {
            call!(src, 8, &[0, empty, out]);
            assert_eq!(memory::pointer(&host, out).unwrap(), host.guest.base + 600);
        }
        call!(src, 9, &[0, empty]);
        call!(dst, 8, &[0, 0, out]);
        assert_eq!(memory::pointer(&host, out).unwrap(), host.guest.base + 620);
        assert_eq!(host.grants, 2);
        let args = if width == PointerWidth::Bits32 {
            vec![list, dst, 0, 0, src, 0, 0, 8, 0]
        } else {
            vec![list, dst, 0, src, 0, 8]
        };
        let f = frame(&mut host.guest, 800, &args, None);
        ready(process.invoke_frame(&mut host, &mut gpu, 15, f)).unwrap();
        call!(list, 9, &[]);
        let lists = host.guest.store(320, &list.to_le_bytes());
        for value in 1..=2 {
            host.upload.0.borrow_mut().fill(value as u8);
            call!(queue, 10, &[1, lists]);
            call!(queue, 14, &[fence, value]);
        }
        assert_eq!(call!(fence, 8, &[]), 0);
        assert_eq!(*host.result.0.borrow(), [0; 8]);
        for value in 1..=2 {
            gpu.0.pop_front().unwrap()();
            assert_eq!(call!(fence, 8, &[]), value);
            assert_eq!(*host.result.0.borrow(), [value as u8; 8]);
        }
        call!(src, 9, &[0, empty]);
        call!(dst, 9, &[0, empty]);
        assert_eq!(Rc::strong_count(&host.result), 1);
    }
}

#[test]
fn device1_multifence_retains_events_and_reads_values_at_u64_stride() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let mut process = Process::new(factory());
        let out = host.base + 64;
        let fiid = host.store(96, &Interface::Fence12.iid());
        let diid = host.store(112, &Interface::Device12_1.iid());
        process
            .bind_d3d12_device(&mut host, &Backend, 0, out)
            .unwrap();
        let dev = memory::pointer(&host, out).unwrap();
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(process.invoke(&mut host, &mut Backend, $o, $s, $a)).unwrap()
            };
        }
        call!(dev, 0, &[diid, out]);
        let d = memory::pointer(&host, out).unwrap();
        call!(d, 36, &[0, 0, fiid, out]);
        let f = memory::pointer(&host, out).unwrap();
        call!(d, 36, &[0, 0, fiid, out]);
        let g = memory::pointer(&host, out).unwrap();
        let ptrs = host.store(144, &f.to_le_bytes());
        host.store(144 + memory::pointer_bytes(&host), &g.to_le_bytes());
        let high = (1u64 << 40) + 1;
        let values = host.store(176, &high.to_le_bytes());
        host.store(184, &5u64.to_le_bytes());
        let hits = Arc::new(AtomicUsize::new(0));
        let x = hits.clone();
        host.event = Some(Arc::new(move || {
            x.fetch_add(1, Ordering::Relaxed);
        }));
        call!(d, 45, &[ptrs, values, 2, 0, 75]);
        call!(d, 45, &[ptrs, values, 2, 1, 75]);
        host.event = None;
        call!(f, 10, &[1]);
        assert_eq!(hits.load(Ordering::Relaxed), 0);
        call!(g, 10, &[5]);
        assert_eq!(hits.load(Ordering::Relaxed), 1);
        call!(f, 10, &[high]);
        assert_eq!(hits.load(Ordering::Relaxed), 2);
        call!(d, 45, &[ptrs, values, 2, 0, 0]);

        // Admission captures both pointer-sized references and full-width values.
        // A later guest write or fence rewind must not change the pending call.
        host.store(176, &(high + 1).to_le_bytes());
        host.store(184, &6u64.to_le_bytes());
        let frame_all = frame(&mut host, 640, &[d, ptrs, values, 2, 0, 0], None);
        let frame_any = frame(&mut host, 800, &[d, ptrs, values, 2, 1, 0], None);
        let mut all = pin!(
            process
                .prepare_multiple_fence_wait(&host, frame_all)
                .unwrap()
                .wait()
        );
        let mut any = pin!(
            process
                .prepare_multiple_fence_wait(&host, frame_any)
                .unwrap()
                .wait()
        );
        host.store(176, &u64::MAX.to_le_bytes());
        host.store(184, &u64::MAX.to_le_bytes());
        let mut cx = Context::from_waker(Waker::noop());
        assert!(all.as_mut().poll(&mut cx).is_pending());
        assert!(any.as_mut().poll(&mut cx).is_pending());
        call!(g, 10, &[6]);
        call!(g, 10, &[0]);
        assert_eq!(ready(any).unwrap().value, ReturnValue::HResult(0));
        assert!(all.as_mut().poll(&mut cx).is_pending());
        call!(f, 10, &[high + 1]);
        let complete = ready(all).unwrap();
        assert_eq!(complete.value, ReturnValue::HResult(0));
        assert_eq!(
            complete.x86_stack_argument_bytes,
            if width == PointerWidth::Bits32 { 24 } else { 0 }
        );

        let mut cancel = pin!(
            process
                .prepare_multiple_fence_wait(&host, frame_all)
                .unwrap()
                .wait()
        );
        assert!(cancel.as_mut().poll(&mut cx).is_pending());
        drop(process);
        assert_eq!(
            ready(cancel).unwrap().value,
            ReturnValue::HResult(Error::DEVICE_REMOVED.0)
        );
    }
}

#[test]
fn cpu_descriptor_stride_and_release_do_not_pin_guest_resources() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let mut process = Process::new(factory());
        let out = host.base + 64;
        let hiid = host.store(96, &Interface::DescriptorHeap12.iid());
        let riid = host.store(112, &Interface::Resource12.iid());
        let heap = host.store(128, &1u32.to_le_bytes());
        let desc = host.base + 160;
        for (off, v) in [
            (0, 3u32),
            (16, 4),
            (24, 4),
            (28, 0x10001),
            (32, 28),
            (36, 1),
            (48, 1),
        ] {
            host.store(160 + off, &v.to_le_bytes());
        }
        let heap_desc = host.store(240, &2u32.to_le_bytes());
        host.store(244, &2u32.to_le_bytes());
        process
            .bind_d3d12_device(&mut host, &Backend, 0, out)
            .unwrap();
        let dev = memory::pointer(&host, out).unwrap();
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(process.invoke(&mut host, &mut Backend, $o, $s, $a))
            };
        }
        call!(dev, 14, &[heap_desc, hiid, out]).unwrap();
        let rtvs = memory::pointer(&host, out).unwrap();
        let stride = call!(dev, 15, &[2]).unwrap();
        call!(rtvs, 9, &[out]).unwrap();
        let base = memory::pointer(&host, out).unwrap();
        call!(dev, 27, &[heap, 0, desc, 4, 0, riid, out]).unwrap();
        let t = memory::pointer(&host, out).unwrap();
        let addr = base + stride;
        for bad in [base + 1, addr + stride] {
            assert_eq!(call!(dev, 20, &[t, 0, bad]), Err(Error::INVALID_ARGUMENT));
        }
        call!(dev, 20, &[t, 0, addr]).unwrap();
        assert_eq!(process.render_target12(addr).unwrap().extent(), [4, 4]);
        assert_eq!(call!(t, 2, &[]).unwrap(), 0);
        assert!(process.render_target12(addr).is_err());
        assert_eq!(process.explicit.descriptor_heap_count(), 1);
        assert_eq!(call!(rtvs, 1, &[]).unwrap(), 2);
        assert_eq!(call!(rtvs, 2, &[]).unwrap(), 1);
        assert_eq!(process.explicit.descriptor_heap_count(), 1);
        assert_eq!(call!(rtvs, 2, &[]).unwrap(), 0);
        assert_eq!(process.explicit.descriptor_heap_count(), 0);
        assert!(process.render_target12(addr).is_err());
    }
}

#[derive(Default)]
struct ComputePackets(Vec<(u32, u32, bool)>);

impl Renderer for ComputePackets {
    fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }
    fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }
    fn dispatch_modern(
        &mut self,
        packet: &crate::graphics::modern::Dispatch<'_>,
    ) -> std::result::Result<(), RenderError> {
        use crate::graphics::modern::DispatchGroups;
        let out = packet.unordered_access[0].as_ref().unwrap();
        let indirect = match packet.groups {
            DispatchGroups::Indirect { offset, .. } => {
                assert_eq!(offset, 4);
                true
            }
            DispatchGroups::Direct(groups) => {
                assert_eq!(groups, [1; 3]);
                false
            }
        };
        self.0.push((out.offset, out.size, indirect));
        Ok(())
    }
}

#[test]
fn guest_compute_pso_freezes_root_addresses_for_direct_and_indirect_dispatches() {
    for (width, streamed) in stream::cases() {
        let mut h = Guest::new(width);
        let mut process = Process::new(factory());
        let mut gpu = ComputePackets::default();
        let out = h.base + 64;
        let qiid = h.store(96, &Interface::CommandQueue12.iid());
        let aiid = h.store(112, &Interface::CommandAllocator12.iid());
        let liid = h.store(128, &Interface::GraphicsCommandList12.iid());
        let riid = h.store(144, &Interface::Resource12.iid());
        let root_iid = h.store(160, &Interface::RootSignature12.iid());
        let pso_iid = h.store(176, &Interface::PipelineState12.iid());
        let sig_iid = h.store(192, &Interface::CommandSignature12.iid());
        let queue_desc = h.store(208, &2u32.to_le_bytes());
        let heap = h.store(224, &1u32.to_le_bytes());
        let desc = h.base + 256;
        for (off, v) in [
            (0, 1u32),
            (16, 32),
            (24, 1),
            (28, 0x10001),
            (36, 1),
            (44, 1),
            (48, 4),
        ] {
            h.store(256 + off, &v.to_le_bytes());
        }
        // DXBC with a version 1.0 RTS0 containing one root UAV at u0.
        let words = [
            u32::from_le_bytes(*b"DXBC"),
            0,
            0,
            0,
            0,
            1,
            88,
            1,
            36,
            u32::from_le_bytes(*b"RTS0"),
            44,
            1,
            1,
            24,
            0,
            44,
            0,
            4,
            0,
            36,
            0,
            0,
        ];
        let rts = h.store(
            320,
            &words
                .iter()
                .flat_map(|w| w.to_le_bytes())
                .collect::<Vec<_>>(),
        );
        let shader = crate::test_dxbc::compute_fill_shader();
        let code = h.store(416, &shader);
        let stride = memory::pointer_bytes(&h);
        let arg = h.store(640, &2u32.to_le_bytes());
        let sig_desc = h.store(660, &12u32.to_le_bytes());
        h.store(664, &1u32.to_le_bytes());
        h.store(668, &arg.to_le_bytes()[..stride]);
        process.bind_d3d12_device(&mut h, &gpu, 0, out).unwrap();
        let device = memory::pointer(&h, out).unwrap();
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(process.invoke(&mut h, &mut gpu, $o, $s, $a))
            };
        }
        macro_rules! create {
            ($s:expr,$a:expr) => {{
                call!(device, $s, $a).unwrap();
                memory::pointer(&h, out).unwrap()
            }};
        }
        let root = create!(16, &[0, rts, 88, root_iid, out]);
        let pso_desc = h.base + 704;
        for (i, field) in [root, code, shader.len() as u64].into_iter().enumerate() {
            h.store(704 + i * stride, &field.to_le_bytes()[..stride]);
        }
        let pso = if streamed {
            let extended = stream::device2(&mut h, &mut process, &mut gpu, device);
            let stream = stream::store(
                &mut h,
                &[
                    (6, &[code, shader.len() as u64]),
                    (1, &[0, 0]),  // null VS does not select a graphics pipeline
                    (8, &[0; 82]), // irrelevant graphics state
                    (29, &[rts, 88]),
                ],
            );
            assert_eq!(call!(extended, 47, &[stream, pso_iid, 0]), Ok(1));
            call!(extended, 47, &[stream, pso_iid, out]).unwrap();
            memory::pointer(&h, out).unwrap()
        } else {
            create!(11, &[pso_desc, pso_iid, out])
        };
        let queue = create!(8, &[queue_desc, qiid, out]);
        let alloc = create!(9, &[2, aiid, out]);
        let list = create!(12, &[0, 2, alloc, pso, liid, out]);
        let signature = create!(41, &[sig_desc, 0, sig_iid, out]);
        let resource = create!(27, &[heap, 0, desc, 0, 0, riid, out]);
        let args = create!(27, &[heap, 0, desc, 0, 0, riid, out]);
        let address = call!(resource, 11, &[]).unwrap();
        call!(list, 29, &[root]).unwrap();
        let words = if stride == 4 {
            vec![list, 0, address, 0]
        } else {
            vec![list, 0, address]
        };
        let f = frame(&mut h, 800, &words, None);
        let done = ready(process.invoke_frame(&mut h, &mut gpu, 41, f)).unwrap();
        assert_eq!(
            done.x86_stack_argument_bytes,
            if stride == 4 { 16 } else { 0 }
        );
        call!(list, 14, &[1, 1, 1]).unwrap();
        call!(list, 41, &[0, address + 16]).unwrap();
        call!(list, 29, &[root]).unwrap();
        call!(list, 59, &[signature, 1, args, 4, 0, 0]).unwrap();
        call!(list, 9, &[]).unwrap();
        let lists = h.store(784, &list.to_le_bytes());
        call!(queue, 10, &[1, lists]).unwrap();
        assert_eq!(gpu.0, [(0, 32, false), (16, 16, true)]);
        call!(list, 10, &[alloc, 0]).unwrap();
        call!(list, 25, &[pso]).unwrap();
        call!(list, 29, &[root]).unwrap();
        call!(list, 41, &[0, address + 32]).unwrap();
        assert_eq!(call!(list, 9, &[]), Err(Error::INVALID_ARGUMENT));
    }
}

#[derive(Default)]
struct RasterPackets(Vec<(bool, Option<u32>)>);

impl Renderer for RasterPackets {
    fn supports_color_sample_positions(&self) -> bool {
        true
    }
    fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }
    fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }
    fn draw_modern(
        &mut self,
        packet: &crate::graphics::modern::Draw<'_>,
    ) -> std::result::Result<(), RenderError> {
        use crate::graphics::modern::BufferData;
        assert_eq!(packet.targets[0].unwrap().width(), 16);
        assert_eq!(packet.range, 0..3);
        assert_eq!(packet.viewport.width, 12.);
        assert_eq!(packet.scissor.unwrap().left, 3);
        let locations = packet.raster_regions.sample_positions().map(|p| p.packed());
        assert_eq!(locations, self.0.is_empty().then_some([0x78, 0, 0, 0]));
        assert_eq!(packet.streams[0].as_ref().unwrap().byte_offset, 32);
        assert_eq!(packet.pipeline.inputs()[0].attributes[1].offset, 16);
        if let Some(indices) = packet.indices {
            assert_eq!(indices.byte_offset, 506);
            assert_eq!(packet.base_vertex, -1);
        }
        let first = match packet.constants[0][1].as_ref().unwrap() {
            BufferData::Host(bytes) => Some(memory::at_u32(bytes, 0)),
            BufferData::Device(view) => {
                assert_eq!(view.size(), 16);
                None
            }
        };
        self.0.push((packet.indices.is_some(), first));
        Ok(())
    }
}

#[test]
fn guest_graphics_pipeline_routes_native_layout_rtv_constants_and_indexed_draws() {
    for (width, streamed) in stream::cases() {
        let mut h = Guest::new(width);
        h.memory.resize(4096, 0);
        let w = memory::pointer_bytes(&h);
        let mut process = Process::new(factory());
        let mut gpu = RasterPackets::default();
        let out = h.base + 64;
        let qiid = h.store(96, &Interface::CommandQueue12.iid());
        let aiid = h.store(112, &Interface::CommandAllocator12.iid());
        let liid = h.store(128, &Interface::GraphicsCommandList12_1.iid());
        let riid = h.store(144, &Interface::Resource12.iid());
        let root_iid = h.store(160, &Interface::RootSignature12.iid());
        let pso_iid = h.store(176, &Interface::PipelineState12.iid());
        let hiid = h.store(192, &Interface::DescriptorHeap12.iid());
        let queue_desc = h.base + 208;
        let heap = h.store(224, &1u32.to_le_bytes());
        let upload = h.store(248, &2u32.to_le_bytes());
        let rtv_desc = h.store(272, &2u32.to_le_bytes());
        h.store(276, &1u32.to_le_bytes());
        let desc = h.base + 288;
        for (off, value) in [
            (0, 3u32),
            (16, 16),
            (24, 16),
            (28, 0x10001),
            (32, 28),
            (36, 1),
            (48, 1),
        ] {
            h.store(288 + off, &value.to_le_bytes());
        }
        let vs = crate::test_dxbc::constant_vertex_shader();
        let ps = crate::test_dxbc::pixel_shader();
        let vs_ptr = h.store(384, &vs);
        let ps_ptr = h.store(832, &ps);
        let position = h.store(1200, b"POSITION\0");
        let color = h.store(1216, b"COLOR\0");
        let inputs = h.base + 1232;
        for (i, name) in [position, color].into_iter().enumerate() {
            let base = 1232 + i * (24 + w);
            h.store(base, &name.to_le_bytes()[..w]);
            h.store(base + w + 4, &2u32.to_le_bytes());
            h.store(base + w + 12, &u32::MAX.to_le_bytes());
        }
        let viewport = h.store(
            1312,
            &[1f32, 2., 12., 12., 0., 1.]
                .into_iter()
                .flat_map(f32::to_le_bytes)
                .collect::<Vec<_>>(),
        );
        let scissor = h.store(
            1344,
            &[3i32, 4, 15, 16]
                .into_iter()
                .flat_map(i32::to_le_bytes)
                .collect::<Vec<_>>(),
        );
        let values = h.store(
            1360,
            &[12u32, 13, 14, 15]
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect::<Vec<_>>(),
        );
        let pso_desc = h.base + 2560;
        // SDK x86 and x64 offsets of BlendState, RasterizerState, InputLayout,
        // and IBStripCutValue. Deliberately independent of the descriptor reader.
        let (blend, raster, layout, strip) = if w == 4 {
            (64, 396, 492, 500)
        } else {
            (120, 452, 552, 568)
        };
        for (off, value) in [
            (blend + 44, 15u32),
            (raster - 4, u32::MAX),
            (raster, 3),
            (raster + 4, 1),
            (raster + 24, 1),
            (layout + w, 2),
            (strip + 4, 3),
            (strip + 8, 1),
            (strip + 12, 28),
            (strip + 48, 1),
        ] {
            h.store(2560 + off, &value.to_le_bytes());
        }
        h.store(2560 + layout, &inputs.to_le_bytes()[..w]);
        for (i, value) in [vs_ptr, vs.len() as u64, ps_ptr, ps.len() as u64]
            .into_iter()
            .enumerate()
        {
            h.store(2560 + (i + 1) * w, &value.to_le_bytes()[..w]);
        }
        process.bind_d3d12_device(&mut h, &gpu, 0, out).unwrap();
        let device = memory::pointer(&h, out).unwrap();
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(process.invoke(&mut h, &mut gpu, $o, $s, $a)).unwrap()
            };
        }
        macro_rules! create {
            ($s:expr,$a:expr) => {{
                call!(device, $s, $a);
                memory::pointer(&h, out).unwrap()
            }};
        }
        let queue = create!(8, &[queue_desc, qiid, out]);
        let alloc = create!(9, &[0, aiid, out]);
        let list = create!(12, &[0, 0, alloc, 0, liid, out]);
        let rtvs = create!(14, &[rtv_desc, hiid, out]);
        let texture = create!(27, &[heap, 0, desc, 4, 0, riid, out]);
        let rtv = h.base + 1408;
        call!(rtvs, 9, &[rtv]);
        let cpu = memory::pointer(&h, rtv).unwrap();
        call!(device, 20, &[texture, 0, cpu]);
        for (off, value) in [(0, 1u32), (16, 512), (24, 1), (32, 0), (44, 1), (48, 0)] {
            h.store(288 + off, &value.to_le_bytes());
        }
        let buffer = create!(27, &[upload, 0, desc, 0xac3, 0, riid, out]);
        let address = call!(buffer, 11, &[]);
        let vb = h.store(1424, &(address + 32).to_le_bytes());
        h.store(1432, &480u32.to_le_bytes());
        h.store(1436, &32u32.to_le_bytes());
        let ib = h.store(1440, &(address + 506).to_le_bytes());
        h.store(1448, &6u32.to_le_bytes());
        h.store(1452, &57u32.to_le_bytes());
        call!(list, 46, &[1, rtv, 0, 0]);
        call!(list, 20, &[4]);
        call!(list, 21, &[1, viewport]);
        call!(list, 22, &[1, scissor]);
        call!(list, 44, &[0, 1, vb]);
        call!(list, 43, &[ib]);
        for kind in [1, 2] {
            // Root signature 1.1, vertex-visible b1, input assembly enabled.
            let words = [
                u32::from_le_bytes(*b"DXBC"),
                0,
                0,
                0,
                0,
                1,
                92,
                1,
                36,
                u32::from_le_bytes(*b"RTS0"),
                48,
                2,
                1,
                24,
                0,
                48,
                1,
                kind,
                1,
                36,
                1,
                0,
                4,
            ];
            let blob = h.store(
                1472,
                &words
                    .iter()
                    .flat_map(|x| x.to_le_bytes())
                    .collect::<Vec<_>>(),
            );
            let root = create!(16, &[0, blob, 92, root_iid, out]);
            h.store(2560, &root.to_le_bytes()[..w]);
            let pso = if streamed {
                let extended = stream::device2(&mut h, &mut process, &mut gpu, device);
                let raster = [3, 3, 0, (-2f32).to_bits() as u64, 0, 0, 1, 0, 0, 0, 0];
                let stream = stream::store(
                    &mut h,
                    &[
                        (29, &[blob, 92]),
                        (2, &[ps_ptr, ps.len() as u64]),
                        (14, &[3]),
                        (1, &[vs_ptr, vs.len() as u64]),
                        (12, &[inputs, 2]),
                        (15, &[28, 0, 0, 0, 0, 0, 0, 0, 1]),
                        if kind == 1 {
                            (21, &[0; 14])
                        } else {
                            (26, &[0; 15])
                        },
                        if kind == 1 {
                            (27, &raster)
                        } else {
                            (28, &raster[..10])
                        },
                        (6, &[0, 0]),
                    ],
                );
                call!(extended, 47, &[stream, pso_iid, out]);
                memory::pointer(&h, out).unwrap()
            } else {
                create!(10, &[pso_desc, pso_iid, out])
            };
            if kind == 1 {
                let mesh_iid = h.store(1616, &Interface::GraphicsCommandList12_6.iid());
                let other_alloc = create!(9, &[0, aiid, out]);
                let bad = create!(12, &[0, 0, other_alloc, pso, mesh_iid, out]);
                call!(bad, 30, &[root]);
                call!(bad, 36, &[0, 4, values, 0]);
                call!(bad, 79, &[1, 1, 1]);
                assert_eq!(
                    ready(process.invoke(&mut h, &mut gpu, bad, 9, &[])),
                    Err(Error::INVALID_ARGUMENT)
                );
            }
            call!(list, 25, &[pso]);
            call!(list, 30, &[root]);
            if kind == 1 {
                call!(list, 36, &[0, 4, values, 0]);
                let pattern = h.store(4094, &[0xf8, 7]);
                call!(list, 63, &[1, 1, pattern]);
                h.store(4094, &[8, 8]); // invalid after call; recording already owns its copy
                call!(list, 12, &[3, 1, 0, 0]);
                call!(list, 63, &[0, 0, 0]);
                call!(list, 34, &[0, 42, 0]);
            } else {
                call!(list, 38, &[0, address + 256]);
            }
            call!(list, 13, &[3, 1, 0, u32::MAX as u64, 0]);
        }
        call!(list, 9, &[]);
        let lists = h.store(1600, &list.to_le_bytes());
        call!(queue, 10, &[1, lists]);
        assert_eq!(gpu.0, [(false, Some(12)), (true, Some(42)), (true, None)]);
        let invalid = h.base + 4094;
        for args in [
            [1, 1, invalid],
            [4, 8, 0],
            [u32::MAX as u64, 4, 0],
            [0, 0, invalid],
        ] {
            let bad = create!(12, &[0, 0, alloc, 0, liid, out]);
            call!(bad, 63, &args);
            assert_eq!(
                ready(process.invoke(&mut h, &mut gpu, bad, 9, &[])),
                Err(Error::INVALID_ARGUMENT)
            );
        }
        let bad = create!(12, &[0, 0, alloc, 0, liid, out]);
        assert_eq!(
            ready(process.invoke(&mut h, &mut gpu, bad, 63, &[1, 1, 0])),
            Err(POINTER)
        );
    }
}

#[path = "tests_descriptors12.rs"]
mod descriptors;

#[path = "tests_queries12.rs"]
mod queries;

#[path = "tests_heap12.rs"]
mod heap;

#[path = "tests_volume12.rs"]
mod volume;

#[path = "tests_root12.rs"]
mod root_serialization;

#[path = "tests_tiled12.rs"]
mod tiled;

#[path = "tests_stream12.rs"]
mod stream;

#[path = "tests_buffer_rtv12.rs"]
mod buffer_target;

#[test]
fn resolve_region_decodes_signed_rectangles_offsets_and_stencil_planes() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut guest = Guest::new(width);
        let mut process = Process::new(factory());
        let out = guest.base + 64;
        process
            .bind_d3d12_device(&mut guest, &Backend, 0, out)
            .unwrap();
        let device = memory::pointer(&guest, out).unwrap();
        let alloc_iid = guest.store(96, &Interface::CommandAllocator12.iid());
        let list_iid = guest.store(112, &Interface::GraphicsCommandList12_1.iid());
        let texture_iid = guest.store(128, &Interface::Resource12.iid());
        let heap = guest.store(144, &1u32.to_le_bytes());
        let desc = guest.base + 176;
        for (off, value) in [
            (0, 3u32),
            (16, 8),
            (24, 8),
            (28, 0x10001),
            (32, 45),
            (36, 4),
            (48, 2),
        ] {
            guest.store(176 + off, &value.to_le_bytes());
        }
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(process.invoke(&mut guest, &mut Backend, $o, $s, $a))
            };
        }
        macro_rules! create {
            ($s:expr,$a:expr) => {{
                call!(device, $s, $a).unwrap();
                memory::pointer(&guest, out).unwrap()
            }};
        }
        let source = create!(27, &[heap, 0, desc, 0x2000, 0, texture_iid, out]);
        guest.store(212, &1u32.to_le_bytes());
        let dest = create!(27, &[heap, 0, desc, 0x1000, 0, texture_iid, out]);
        let rect = guest.store(248, [2i32, 1, 7, 6].map(i32::to_le_bytes).as_flattened());
        for (plane, x, mode, left, valid) in [
            (1, 3, 1, 2i32, true),
            (1, 0, 3, 2, false),
            (0, 3, 3, 2, true),
            (1, 4, 1, 2, false),
            (2, 3, 1, 2, false),
            (0, 0, 2, -1, false),
        ] {
            guest.store(248, &left.to_le_bytes());
            let alloc = create!(9, &[0, alloc_iid, out]);
            let list = create!(12, &[0, 0, alloc, 0, list_iid, out]);
            let f = frame(
                &mut guest,
                800,
                &[list, dest, plane, x, 2, source, plane, rect, 45, mode],
                None,
            );
            let done = ready(process.invoke_frame(&mut guest, &mut Backend, 64, f)).unwrap();
            assert_eq!(
                done.x86_stack_argument_bytes,
                if width == PointerWidth::Bits32 { 40 } else { 0 }
            );
            assert_eq!(
                call!(list, 9, &[]),
                if valid {
                    Ok(0)
                } else {
                    Err(Error::INVALID_ARGUMENT)
                }
            );
        }
    }
}

#[path = "tests_pass12.rs"]
mod pass;

#[test]
fn device9_queue_accepts_an_opaque_creator_and_preserves_parent_identity() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let out = host.base + 64;
        let mut process = Process::new(factory());
        process
            .bind_d3d12_device(&mut host, &Backend, 0, out)
            .unwrap();
        let base = memory::pointer(&host, out).unwrap();
        let device_iid = host.store(96, &Interface::Device12_9.iid());
        let queue_iid = host.store(112, &Interface::CommandQueue12.iid());
        let tag = host.store(128, &[0xb7; 16]);
        let desc = host.store(144, &[0; 16]);
        macro_rules! call {
            ($o:expr,$s:expr,$args:expr) => {
                ready(process.invoke(&mut host, &mut Backend, $o, $s, $args))
            };
        }
        call!(base, 0, &[device_iid, out]).unwrap();
        let d = memory::pointer(&host, out).unwrap();
        assert_eq!(call!(d, 73, &[0, 0, 0]), Err(Error::UNSUPPORTED));
        assert_eq!(call!(d, 74, &[1, 1]), Err(Error::UNSUPPORTED));
        let f = frame(&mut host, 800, &[d, desc, tag, queue_iid, out], None);
        let ret = ready(process.invoke_frame(&mut host, &mut Backend, 75, f)).unwrap();
        assert_eq!(
            ret.x86_stack_argument_bytes,
            if width == PointerWidth::Bits32 { 20 } else { 0 }
        );
        let q = memory::pointer(&host, out).unwrap();
        call!(q, 7, &[device_iid, out]).unwrap();
        assert_eq!(memory::pointer(&host, out).unwrap(), d);
    }
}

#[test]
fn guest_command_signatures_decode_unpadded_arguments_on_both_abis() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        let mut process = Process::new(factory());
        let out = h.base + 64;
        let iid = h.store(96, &Interface::CommandSignature12.iid());
        process.bind_d3d12_device(&mut h, &Backend, 0, out).unwrap();
        let device = memory::pointer(&h, out).unwrap();
        let p = memory::pointer_bytes(&h);
        let args = h.base + 192;
        for (stride, first, last, slot, valid) in [
            (16u32, 0u32, None, 0u32, true),
            (32, 0, None, 0, true),
            (32, 3, Some(0u32), 31, true),
            (28, 3, Some(0), 0, false),
            (32, 3, Some(0), 32, false),
            (36, 4, Some(1), 0, true),
            (32, 4, Some(0), 0, false),
            (32, 0, Some(0), 0, false),
            (32, 3, Some(2), 0, false),
            (16, 3, None, 0, false),
        ] {
            let desc = h.store(128, &stride.to_le_bytes());
            h.store(132, &(1 + u32::from(last.is_some())).to_le_bytes());
            h.store(136, &args.to_le_bytes()[..p]);
            h.store(192, &first.to_le_bytes());
            h.store(196, &slot.to_le_bytes());
            h.store(208, &last.unwrap_or(0).to_le_bytes());
            h.store(64, &[0; 8]);
            let result =
                ready(process.invoke(&mut h, &mut Backend, device, 41, &[desc, 0, iid, out]));
            if valid {
                result.unwrap();
            } else {
                assert_eq!(result, Err(Error::INVALID_ARGUMENT));
            }
            assert_eq!(memory::pointer(&h, out).unwrap() != 0, valid);
        }
    }
}

#[test]
fn indirect_root_layout_checks_words_types_and_padding_on_both_abis() {
    let words = |input: &[u32]| {
        input
            .iter()
            .flat_map(|x| x.to_le_bytes())
            .collect::<Vec<_>>()
    };
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        let mut p = Process::new(factory());
        let out = h.base + 64;
        p.bind_d3d12_device(&mut h, &Backend, 0, out).unwrap();
        let dev = memory::pointer(&h, out).unwrap();
        let iid = h.store(96, &Interface::RootSignature12.iid());
        #[rustfmt::skip]
        let root=h.store(128,&words(&[
            u32::from_le_bytes(*b"DXBC"),0,0,0,0,1,112,1,36,u32::from_le_bytes(*b"RTS0"),68,
            1,2,24,0,68,0, 1,0,48, 4,0,60, 0,0,4, 0,0,
        ]));
        ready(p.invoke(&mut h, &mut Backend, dev, 16, &[0, root, 112, iid, out])).unwrap();
        let root = memory::pointer(&h, out).unwrap();
        let sig = h.store(96, &Interface::CommandSignature12.iid());
        let d = h.base + 256;
        let a = h.base + 304;
        let n = memory::pointer_bytes(&h);
        h.store(264, &a.to_le_bytes()[..n]);
        for (stride, first, count, kind, rs, valid) in [
            (24u32, 3u32, 1u32, 8u32, root, true),
            (28, 2, 2, 8, root, true),
            (20, 0, 1, 8, root, false),
            (32, 3, 2, 8, root, false),
            (24, 0, 0, 8, root, false),
            (24, u32::MAX, 1, 8, root, false),
            (24, 0, u32::MAX, 8, root, false),
            (24, 0, 1, 6, root, false),
            (24, 0, 1, 7, root, false),
            (24, 0, 1, 8, 0, false),
        ] {
            h.store(256, &words(&[stride, 3]));
            h.store(
                304,
                &words(&[5, 0, first, count, kind, 1, 0, 0, 2, 0, 0, 0]),
            );
            h.store(64, &[0; 8]);
            let status = ready(p.invoke(&mut h, &mut Backend, dev, 41, &[d, rs, sig, out]));
            if valid {
                status.unwrap();
            } else {
                assert_eq!(status, Err(Error::INVALID_ARGUMENT));
            }
            assert_eq!(memory::pointer(&h, out).unwrap() != 0, valid);
        }
    }
}
