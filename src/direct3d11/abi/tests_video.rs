use super::*;
use crate::{
    direct3d11::{Texture2DDesc, TextureBind, TextureUsage},
    graphics::{PixelFormat, VideoField, VideoFormat, VideoProcess, VideoSupport},
};

#[derive(Default)]
struct VideoBackend(Vec<VideoProcess>);

impl Renderer for VideoBackend {
    fn video_support(&self) -> VideoSupport {
        VideoSupport {
            rgb: true,
            nv12: true,
            p010: false,
        }
    }
    fn process_video(&mut self, op: &VideoProcess) -> std::result::Result<(), RenderError> {
        self.0.push(op.clone());
        Ok(())
    }
    fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }
    fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }
}

#[test]
fn video_iids_share_identity_and_blt_snapshots_only_valid_progressive_or_bob_streams() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        let mut backend = VideoBackend::default();
        let f = factory();
        let device = Device::new(f.enum_adapter(0).unwrap(), &backend);
        let mut p = Process::new(f);
        let out = h.base + 64;
        let mut project = |obj: Object, iid: Interface| {
            p.output(&mut h, out, obj, iid).unwrap();
            memory::pointer(&h, out).unwrap()
        };
        let d = project(Object::Device(device.clone()), Interface::Device);
        let c = project(
            Object::Immediate(device.immediate_context()),
            Interface::DeviceContext,
        );
        let mut texture = |format, bind| {
            let t = device
                .create_texture_2d(
                    Texture2DDesc {
                        width: 4,
                        height: 4,
                        mip_levels: 1,
                        format,
                        bind,
                        usage: TextureUsage::Default,
                    },
                    None,
                )
                .unwrap();
            project(Object::Texture2D(t), Interface::Texture2D)
        };
        let input = texture(
            PixelFormat::Video(VideoFormat::Nv12),
            TextureBind::SHADER_RESOURCE,
        );
        let output = texture(PixelFormat::Abgr8888, TextureBind::RENDER_TARGET);
        let mut query = |object, iid: Interface| {
            let i = h.store(96, &iid.iid());
            ready(p.invoke(&mut h, &mut backend, object, 0, &[i, out])).unwrap();
            let v = memory::pointer(&h, out).unwrap();
            assert_eq!(h.interface(object).unwrap().id, h.interface(v).unwrap().id);
            v
        };
        let dev = query(d, Interface::VideoDevice2);
        let ctx = query(c, Interface::VideoContext3);
        let desc = h.store(
            160,
            [1u32, 30, 1, 4, 4, 30, 1, 4, 4, 0]
                .map(u32::to_le_bytes)
                .as_flattened(),
        );
        let src = h.store(224, [0u32, 1, 0, 0].map(u32::to_le_bytes).as_flattened());
        let dst = h.store(240, [1u32, 0, 0, 0].map(u32::to_le_bytes).as_flattened());
        let mut make = |slot, args: &[u64]| {
            ready(p.invoke(&mut h, &mut backend, dev, slot, args)).unwrap();
            memory::pointer(&h, out).unwrap()
        };
        let en = make(10, &[desc, out]);
        let vp = make(4, &[en, 0, out]);
        let i = make(8, &[input, en, src, out]);
        let o = make(9, &[output, en, dst, out]);
        assert_eq!(ready(p.invoke(&mut h, &mut backend, dev, 11, &[])), Ok(0));
        assert_eq!(
            ready(p.invoke(&mut h, &mut backend, dev, 3, &[0, 0, out])),
            Err(Error::UNSUPPORTED)
        );
        ready(p.invoke(
            &mut h,
            &mut backend,
            ctx,
            32,
            &[vp, 0, 1, 0.25f32.to_bits().into()],
        ))
        .unwrap();
        for space in [0, 6, 7, 8, 9] {
            ready(p.invoke(&mut h, &mut backend, ctx, 74, &[vp, 0, space])).unwrap();
            ready(p.invoke(&mut h, &mut backend, ctx, 76, &[vp, 0, out])).unwrap();
            assert_eq!(memory::at_u32(&h.memory, 64) as u64, space);
        }
        let size = memory::pointer_bytes(&h);
        let stream = h.store(320, [1u32, 0, 1, 0, 0].map(u32::to_le_bytes).as_flattened());
        h.store(
            320 + 20usize.next_multiple_of(size) + size,
            &i.to_le_bytes()[..size],
        );
        let args = [vp, o, 7, 1, stream];
        ready(p.invoke(&mut h, &mut backend, ctx, 53, &args)).unwrap();
        h.store(332, &[1]);
        assert_eq!(
            ready(p.invoke(&mut h, &mut backend, ctx, 53, &args)),
            Err(Error::UNSUPPORTED)
        );
        assert_eq!(backend.0.len(), 1);
        let op = &backend.0[0];
        assert_eq!(op.transform.field, VideoField::Bottom);
        assert_eq!(op.transform.alpha, 0.25);
        assert!(op.transform.bt709 && !op.transform.limited);
        assert_eq!(op.transform.frame, 7);
        assert_eq!(op.chroma.as_ref().unwrap().height(), 2);
    }
}

#[test]
fn video12_feature_queries_and_guest_list_use_the_process_queue_only() {
    use crate::direct3d::d3d12::ResourceState as S;
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        let w = memory::pointer_bytes(&h);
        let mut renderer = VideoBackend::default();
        let mut p = Process::new(factory());
        let out = h.base + 16;
        p.bind_d3d12_device(&mut h, &renderer, 0, out).unwrap();
        let d = memory::pointer(&h, out).unwrap();
        let Object::D3d12(d3d12::Object::Device(device)) =
            p.get(&h, d, Interface::Device12).unwrap()
        else {
            panic!()
        };
        macro_rules! call {
            ($obj:expr,$slot:expr,$args:expr) => {
                ready(p.invoke(&mut h, &mut renderer, $obj, $slot, $args))
            };
        }
        let iid = h.store(32, &Interface::VideoDevice12.iid());
        call!(d, 0, &[iid, out]).unwrap();
        let v = memory::pointer(&h, out).unwrap();
        assert_eq!(h.interface(d).unwrap().id, h.interface(v).unwrap().id);
        let support = h.store(128, &[0u8; 608]);
        call!(v, 3, &[19, support, 16]).unwrap();
        assert_eq!(
            memory::read::<16>(&h, support).unwrap().as_slice(),
            [0u32, 0, 1, 0].map(u32::to_le_bytes).as_flattened()
        );
        h.store(
            128,
            [0u32, 4, 4, 28, 0, 0, 0, 30, 1, 28, 0, 0, 30, 1]
                .map(u32::to_le_bytes)
                .as_flattened(),
        );
        call!(v, 3, &[5, support, 608]).unwrap();
        assert_eq!(memory::at_u32(&h.memory, 128 + 56), 1);
        h.store(128 + 12, &103u32.to_le_bytes());
        call!(v, 3, &[5, support, 608]).unwrap();
        assert_eq!(memory::at_u32(&h.memory, 128 + 56), 0);
        let q_desc = h.store(64, [5u32, 0, 0, 0].map(u32::to_le_bytes).as_flattened());
        let iid = h.store(32, &Interface::CommandQueue12.iid());
        call!(d, 8, &[q_desc, iid, out]).unwrap();
        let queue = memory::pointer(&h, out).unwrap();
        h.store(32, &Interface::CommandAllocator12.iid());
        assert_eq!(call!(d, 9, &[4, iid, out]), Err(Error::UNSUPPORTED));
        assert_eq!(call!(d, 9, &[6, iid, out]), Err(Error::UNSUPPORTED));
        call!(d, 9, &[5, iid, out]).unwrap();
        let allocator = memory::pointer(&h, out).unwrap();
        h.store(32, &Interface::VideoProcessCommandList12.iid());
        call!(d, 12, &[0, 5, allocator, 0, iid, out]).unwrap();
        let list = memory::pointer(&h, out).unwrap();
        assert_eq!(call!(list, 8, &[]), Ok(5));
        h.store(32, &Interface::VideoProcessor12.iid());
        let desc = h.store(
            128,
            [
                28u32, 0, 1, 1, 1, 1, 30, 1, 4, 4, 1, 1, 4, 4, 1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0,
                0, 0,
            ]
            .map(u32::to_le_bytes)
            .as_flattened(),
        );
        let od = h.store(
            256,
            [28u32, 0, 0, 0, 0, 0, 0, 0, 30, 1, 0]
                .map(u32::to_le_bytes)
                .as_flattened(),
        );
        call!(v, 6, &[0, od, 1, desc, iid, out]).unwrap();
        let processor = memory::pointer(&h, out).unwrap();
        let mut texture = |state| {
            let t = device
                .create_render_target(4, 4, PixelFormat::Abgr8888, state)
                .unwrap();
            p.output(
                &mut h,
                out,
                Object::D3d12(d3d12::Object::Texture(t)),
                Interface::Resource12,
            )
            .unwrap();
            memory::pointer(&h, out).unwrap()
        };
        let src = texture(S::VIDEO_PROCESS_READ);
        let dst = texture(S::VIDEO_PROCESS_WRITE);
        let input = h.store(320, &[0; 312]);
        let output = h.store(720, &[0; 48]);
        h.store(320, &src.to_le_bytes()[..w]);
        h.store(720, &dst.to_le_bytes()[..w]);
        h.store(
            320 + 16 * w,
            [0u32, 0, 4, 4, 0, 0, 4, 4, 0, 0, 0, 77]
                .map(u32::to_le_bytes)
                .as_flattened(),
        );
        h.store(
            720 + 4 * w,
            [0u32, 0, 4, 4].map(u32::to_le_bytes).as_flattened(),
        );
        call!(list, 21, &[processor, output, 1, input]).unwrap();
        h.store(320, &[0; 312]);
        call!(list, 9, &[]).unwrap();
        assert!(renderer.0.is_empty());
        let lists = h.store(128, &list.to_le_bytes()[..w]);
        call!(queue, 10, &[1, lists]).unwrap();
        assert_eq!(renderer.0.len(), 1);
        assert_eq!(renderer.0[0].transform.frame, 77);
        call!(list, 10, &[allocator]).unwrap();
        call!(list, 21, &[processor, output, 2, input]).unwrap();
        assert_eq!(call!(list, 9, &[]), Err(Error::UNSUPPORTED));
    }
}

#[test]
fn video_output_follows_presentation_rotation_and_excludes_leased_images() {
    use crate::graphics::{Rect, VideoTransform};
    let mut backend = VideoBackend::default();
    let f = factory();
    let d = Device::new(f.enum_adapter(0).unwrap(), &backend);
    let mut window = WindowBackend::default();
    let mut chain = ready(f.create_swap_chain(
        d.dxgi_device(),
        &mut window,
        dxgi::SwapChainDesc {
            width: 4,
            height: 4,
            format: PixelFormat::Abgr8888,
            buffer_count: 2,
            effect: dxgi::SwapEffect::Sequential,
            output: dxgi::Output::Window {
                handle: 17,
                extent: [4, 4],
            },
        },
    ))
    .unwrap();
    let back = chain.get_buffer(0).unwrap();
    let view = d
        .texture_from_back_buffer(back.clone())
        .unwrap()
        .video_view(true, 0, 0)
        .unwrap();
    let src = d
        .create_texture_2d(
            Texture2DDesc {
                width: 4,
                height: 4,
                mip_levels: 1,
                format: PixelFormat::Abgr8888,
                bind: TextureBind::SHADER_RESOURCE,
                usage: TextureUsage::Default,
            },
            None,
        )
        .unwrap()
        .video_view(false, 0, 0)
        .unwrap();
    let rect = Rect {
        left: 0,
        top: 0,
        right: 4,
        bottom: 4,
    };
    let transform = VideoTransform {
        source: rect,
        destination: rect,
        field: VideoField::Progressive,
        frame: 0,
        bt709: false,
        limited: false,
        alpha: 1.,
        background: [0.; 4],
    };
    let c = d.immediate_context();
    let initial = back.storage_id();
    c.process_video(&mut backend, &src, &view, transform)
        .unwrap();
    assert_eq!(backend.0[0].output.id(), initial);
    ready(chain.present(&mut window, 0, 0)).unwrap();
    assert_ne!(back.storage_id(), initial);
    let held = back.image().lock_region(rect, true).unwrap();
    assert!(
        c.process_video(&mut backend, &src, &view, transform)
            .is_err()
    );
    assert_eq!(backend.0.len(), 1);
    drop(held);
    c.process_video(&mut backend, &src, &view, transform)
        .unwrap();
    assert_eq!(backend.0[1].output.id(), back.storage_id());
}

#[test]
fn on12_video_uses_one_intermediate_and_rotates_indexed_present_targets() {
    use crate::{
        direct3d::d3d12::{Devices, QueueType, ResourceState as S, Transition},
        direct3d11::{TextureData, TextureResource},
        graphics::VideoTransform,
    };
    let mut r = VideoBackend::default();
    let factory = factory();
    let d = Devices::default()
        .create(5, factory.enum_adapter(0).unwrap(), &r)
        .unwrap();
    let direct = d.create_command_queue(QueueType::Direct, 0, 0).unwrap();
    let video = d
        .create_command_queue(QueueType::VideoProcess, 0, 0)
        .unwrap();
    let device = Device::bind_on12(&d, &r, std::slice::from_ref(&direct), 0).unwrap();
    let context = device.immediate_context();
    let mut window = WindowBackend::default();
    let mut chain = ready(factory.create_swap_chain_for_queue(
        &direct,
        &mut window,
        dxgi::SwapChainDesc {
            width: 4,
            height: 4,
            format: PixelFormat::Abgr8888,
            buffer_count: 2,
            effect: dxgi::SwapEffect::FlipSequential,
            output: dxgi::Output::Window {
                handle: 17,
                extent: [4, 4],
            },
        },
    ))
    .unwrap();
    let shared = d
        .create_render_target(4, 4, PixelFormat::Abgr8888, S::COMMON)
        .unwrap();
    let wrapped = device
        .create_wrapped_texture(&shared, Default::default(), S::RENDER_TARGET, S::COMMON)
        .unwrap();
    let rgb = wrapped.video_view(true, 0, 0).unwrap();
    let resources = [TextureResource::Texture2D(wrapped)];
    let done = d.create_fence(0, 0).unwrap();
    for i in 0..3 {
        let input = device
            .create_texture_2d(
                Texture2DDesc {
                    width: 4,
                    height: 4,
                    mip_levels: 1,
                    usage: TextureUsage::Default,
                    format: PixelFormat::Video(VideoFormat::Nv12),
                    bind: TextureBind::SHADER_RESOURCE,
                },
                Some(&[TextureData {
                    bytes: &[i as u8; 48],
                    row_pitch: 8,
                }]),
            )
            .unwrap();
        if i != 0 {
            device.acquire_wrapped_resources(&resources).unwrap();
        }
        let src = input.video_view(false, 0, 0).unwrap();
        let bounds = shared.interop_image().bounds();
        let op = VideoTransform {
            source: bounds,
            destination: bounds,
            field: VideoField::Progressive,
            frame: i,
            bt709: false,
            limited: true,
            alpha: 1.,
            background: [0.; 4],
        };
        context.process_video(&mut r, &src, &rgb, op).unwrap();
        device.release_wrapped_resources(Some(&resources)).unwrap();
        context.flush(&mut r).unwrap();
        direct.signal(&done, 2 * i + 1).unwrap();
        video.wait(&done, 2 * i + 1).unwrap();
        let slot = chain.current_back_buffer_index();
        assert_eq!(slot, i as u32 % 2);
        let output = d
            .texture_from_back_buffer(chain.get_buffer(slot).unwrap())
            .unwrap();
        let alloc = d.create_command_allocator(QueueType::VideoProcess).unwrap();
        let mut list = d.create_command_list(0, &alloc).unwrap();
        list.transition_texture(&shared, S::COMMON, S::VIDEO_PROCESS_READ, Transition::Full);
        list.transition_texture(
            &output,
            S::PRESENT,
            S::VIDEO_PROCESS_WRITE,
            Transition::Full,
        );
        list.process_video(
            &shared,
            &output,
            VideoTransform {
                alpha: 0.5,
                limited: false,
                ..op
            },
        );
        list.transition_texture(&shared, S::VIDEO_PROCESS_READ, S::COMMON, Transition::Full);
        list.transition_texture(
            &output,
            S::VIDEO_PROCESS_WRITE,
            S::PRESENT,
            Transition::Full,
        );
        list.close().unwrap();
        video.execute_command_lists(&[&list]).unwrap();
        video.signal(&done, 2 * i + 2).unwrap();
        d.submit(&mut r).unwrap();
        assert_eq!(done.completed_value(), 2 * i + 2);
        let [first, second] = r.0.as_slice() else {
            panic!("missing a video pass")
        };
        assert_eq!(first.output.id(), shared.interop_image().id());
        assert_eq!(first.output.id(), second.luma_or_rgb.id());
        assert_eq!(
            second.output.id(),
            chain.get_buffer(slot).unwrap().storage_id()
        );
        assert_eq!(second.transform.frame, i);
        r.0.clear();
        ready(chain.present(&mut window, 0, 0)).unwrap();
    }
}

// A complete VP8 access unit is not a DXVA picture with explicit DPB
// entries, segmentation, entropy tables, and slices.
const VP8: [u8; 16] = [
    0xea, 0x99, 0xb8, 0x90, 0x62, 0x3a, 0x05, 0x47, 0x88, 0xb3, 0x8d, 0xf0, 0x4b, 0x27, 0x44, 0xe7,
];

#[test]
fn webcodecs_does_not_admit_explicit_decoder_or_encoder_controls() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        let w = memory::pointer_bytes(&h);
        let mut renderer = VideoBackend::default();
        let f = factory();
        let device = Device::new(f.enum_adapter(0).unwrap(), &renderer);
        let mut p = Process::new(f);
        let out = h.base + 64;
        macro_rules! call {
            ($obj:expr,$slot:expr,$args:expr) => {
                ready(p.invoke(&mut h, &mut renderer, $obj, $slot, $args))
            };
        }
        p.output(&mut h, out, Object::Device(device), Interface::Device)
            .unwrap();
        let d = memory::pointer(&h, out).unwrap();
        let iid = h.store(32, &Interface::VideoDevice2.iid());
        call!(d, 0, &[iid, out]).unwrap();
        let v = memory::pointer(&h, out).unwrap();
        let profile = h.store(160, &VP8);
        h.store(176, [32u32, 32, 103].map(u32::to_le_bytes).as_flattened());
        let rate = h.store(192, [30u32, 1].map(u32::to_le_bytes).as_flattened());
        assert_eq!(call!(v, 11, &[]), Ok(0));
        assert_eq!(call!(v, 12, &[0, out]), Err(Error::INVALID_ARGUMENT));
        call!(v, 13, &[profile, 103, out]).unwrap();
        assert_eq!(memory::at_u32(&h.memory, 64), 0);
        h.store(64, &[0xff; 4]);
        call!(v, 14, &[profile, out]).unwrap();
        assert_eq!(memory::at_u32(&h.memory, 64), 0);
        for crypto in [0, profile] {
            call!(v, 21, &[profile, 32, 32, rate, 250_000, crypto, out]).unwrap();
            assert_eq!(memory::at_u32(&h.memory, 64), 0x10);
        }
        p.bind_d3d12_device(&mut h, &renderer, 0, out).unwrap();
        let d = memory::pointer(&h, out).unwrap();
        let iid = h.store(32, &Interface::VideoDevice12.iid());
        call!(d, 0, &[iid, out]).unwrap();
        let v = memory::pointer(&h, out).unwrap();
        for (feature, bytes, offset) in [
            (0, 64, 52),
            (3, 88, 64),
            (10, 8, 4),
            (11, 32, 28),
            (18, 44, 32),
            (20, 32, 8),
            (28, 32, 28),
            (29, 8, 4),
            (30, 8, 4),
            (33, 12, 8),
            (35, 12, 8),
            (38, 16, 12),
        ] {
            let mut data = vec![0; bytes];
            if matches!(feature, 0 | 3 | 11 | 18 | 28) {
                data[4..20].copy_from_slice(&VP8);
            }
            if feature == 0 {
                data[28..52].copy_from_slice(
                    [32u32, 32, 103, 30, 1, 250_000]
                        .map(u32::to_le_bytes)
                        .as_flattened(),
                );
            }
            if matches!(feature, 33 | 35 | 38) {
                data[4] = 2; // AV1
            }
            if feature == 38 {
                data[8] = 3;
            } // VBR
            data[offset..].fill(0xa5);
            let ptr = h.store(128, &data);
            assert_eq!(
                call!(v, 3, &[feature, ptr, bytes as u64 - 1]),
                Err(Error::INVALID_ARGUMENT)
            );
            assert_eq!(&h.memory[128..128 + bytes], data.as_slice());
            call!(v, 3, &[feature, ptr, bytes as u64]).unwrap();
            data[offset..].fill(0);
            assert_eq!(
                &h.memory[128..128 + bytes],
                data.as_slice(),
                "feature {feature}"
            );
        }
        for (feature, count) in [(1, 4), (2, 28)] {
            let size = count + 4 + w;
            let ptr = h.store(128, &vec![0; size]);
            call!(v, 3, &[feature, ptr, size as u64]).unwrap();
            h.store(128 + count, &1u32.to_le_bytes());
            assert_eq!(
                call!(v, 3, &[feature, ptr, size as u64]),
                Err(Error::INVALID_ARGUMENT)
            );
        }
        assert!(renderer.0.is_empty());
    }
}
