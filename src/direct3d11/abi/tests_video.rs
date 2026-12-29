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
        assert_eq!(op.transform.frame, 7);
        assert_eq!(op.chroma.as_ref().unwrap().height(), 2);
    }
}
