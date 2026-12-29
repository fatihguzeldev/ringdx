use super::*;

#[test]
fn analyzer_frames_decode_the_full_placement_signature_and_stack_size() {
    let sig = Interface::WriteTextAnalyzer.signature(9).unwrap();
    assert_eq!(sig.args, 22);
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let len = memory::pointer_bytes(&host);
        let mut stack = vec![0; 23 * len];
        for i in 0..22 {
            stack[(i + 1) * len..][..len].copy_from_slice(&((i + 1) as u64).to_le_bytes()[..len]);
        }
        let base = host.store(512, &stack);
        let call = if width == PointerWidth::Bits32 {
            Frame::X86 {
                stack_pointer: base as u32,
            }
        } else {
            Frame::X64 {
                stack_pointer: base,
                integer: [1, 2, 3, 4],
                xmm_low_word: [0; 4],
            }
        };
        let words = call.args(&host, sig, Some(1)).unwrap();
        assert_eq!(&words[..], &(1u64..=22).collect::<Vec<_>>());
        assert_eq!(
            sig.complete(call, Ok(0)).unwrap().x86_stack_argument_bytes,
            if len == 4 { 88 } else { 0 }
        );
    }
}

#[test]
fn factory_exports_keep_shared_write_identity_and_reject_unavailable_revisions() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let mut process = Process::new(factory());
        let out = host.base + 32;
        let iid = host.store(80, &Interface::WriteFactory.iid());
        let mut create = |kind| {
            let call = frame(&mut host, 512, &[kind, iid, out], None);
            let result = ready(process.invoke_export(
                &mut host,
                &mut Backend,
                Export::DWriteCreateFactory,
                call,
            ))
            .unwrap();
            assert_eq!(result.value, ReturnValue::HResult(0));
            let pointer = memory::pointer(&host, out).unwrap();
            host.interface(pointer).unwrap()
        };
        let a = create(0);
        assert_eq!(a, create(0));
        assert_ne!(a, create(1));
        let call = frame(&mut host, 512, &[0, iid, 0, out], None);
        let bad =
            ready(process.invoke_export(&mut host, &mut Backend, Export::D2D1CreateFactory, call))
                .unwrap();
        assert_eq!(bad.value, ReturnValue::HResult(NO_INTERFACE.0));
        assert_eq!(memory::pointer(&host, out).unwrap(), 0);
        let iid = host.store(80, &Interface::D2dFactory.iid());
        let call = frame(&mut host, 512, &[1, iid, 0, out], None);
        let result =
            ready(process.invoke_export(&mut host, &mut Backend, Export::D2D1CreateFactory, call))
                .unwrap();
        assert_eq!(result.value, ReturnValue::HResult(0));
        let ptr = memory::pointer(&host, out).unwrap();
        ready(process.invoke(&mut host, &mut Backend, ptr, 4, &[out, out + 4])).unwrap();
        assert_eq!(
            memory::read::<8>(&host, out).unwrap(),
            [96f32; 2].map(f32::to_le_bytes).as_flattened()
        );
    }
}

fn writing(width: PointerWidth) -> (Guest, Process, u64) {
    use crate::directwrite::{Font, FontCollection, FontFace};
    let mut host = Guest::new(width);
    let mut process = Process::new(factory());
    let face = FontFace::from_bytes(font_test_data::NOTOSERIF_AUTOHINT_SHAPING, 0).unwrap();
    process.refresh_system_fonts(
        FontCollection::new(vec![Font::new("Sample", face).unwrap()]).unwrap(),
    );
    let iid = host.store(96, &Interface::WriteFactory.iid());
    let out = host.base + 64;
    let call = frame(&mut host, 512, &[0, iid, out], None);
    let completion =
        ready(process.invoke_export(&mut host, &mut Backend, Export::DWriteCreateFactory, call))
            .unwrap();
    assert_eq!(completion.value, ReturnValue::HResult(0));
    let factory = memory::pointer(&host, out).unwrap();
    (host, process, factory)
}

fn wide(host: &mut Guest, offset: usize, s: &str) -> u64 {
    host.store(
        offset,
        &s.encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>(),
    )
}

#[test]
fn font_collection_snapshot_survives_refresh_and_localized_lengths_exclude_the_nul() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, f) = writing(width);
        let out = h.base + 64;
        let name = wide(&mut h, 128, "Sample");
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut Backend, $o, $s, $a))
            };
        }
        call!(f, 3, &[out, 0]).unwrap();
        let collection = memory::pointer(&h, out).unwrap();
        p.refresh_system_fonts(Default::default());
        assert_eq!(call!(collection, 3, &[]), Ok(1));
        call!(collection, 5, &[name, out, out + 4]).unwrap();
        assert_eq!(
            memory::read::<8>(&h, out).unwrap(),
            [0, 0, 0, 0, 1, 0, 0, 0]
        );
        call!(collection, 4, &[0, out]).unwrap();
        let family = memory::pointer(&h, out).unwrap();
        call!(family, 6, &[out]).unwrap();
        let strings = memory::pointer(&h, out).unwrap();
        call!(strings, 7, &[0, out]).unwrap();
        assert_eq!(u32::from_le_bytes(memory::read(&h, out).unwrap()), 6);
        assert_eq!(
            call!(strings, 8, &[0, out, 6]),
            Err(crate::directwrite::Error::INSUFFICIENT_BUFFER.into())
        );
        call!(strings, 8, &[0, out, 7]).unwrap();
        assert_eq!(
            memory::read::<14>(&h, out).unwrap(),
            memory::read::<14>(&h, name).unwrap()
        );
        call!(family, 7, &[400, 5, 0, out]).unwrap();
        let font = memory::pointer(&h, out).unwrap();
        call!(font, 13, &[out]).unwrap();
        let face = memory::pointer(&h, out).unwrap();
        let chars = h.store(180, &u32::from('H').to_le_bytes());
        call!(face, 11, &[chars, 1, out]).unwrap();
        assert_ne!(u16::from_le_bytes(memory::read(&h, out).unwrap()), 0);
    }
}

pub(super) struct ApplicationObject(pub(super) Rc<std::cell::Cell<u32>>);
impl Drop for ApplicationObject {
    fn drop(&mut self) {
        self.0.set(self.0.get() - 1);
    }
}
impl DwriteObject for ApplicationObject {
    fn inline_metrics(&self) -> Result<[f32; 3]> {
        Ok([8., 12., 9.])
    }
}

pub(super) struct Capture<'a>(
    pub(super) u64,
    pub(super) &'a mut Vec<(u64, Vec<u16>)>,
    pub(super) &'a mut Vec<(u64, Option<u64>)>,
);
impl crate::directwrite::TextRenderer for Capture<'_> {
    fn draw_inline_object(
        &mut self,
        _: [f32; 2],
        object: &crate::directwrite::InlineObject,
        effect: Option<u64>,
    ) -> crate::directwrite::Result<()> {
        self.2.push((object.id, effect));
        Ok(())
    }
    fn draw_glyph_run(
        &mut self,
        _: [f32; 2],
        _: &crate::directwrite::GlyphRun,
        desc: &crate::directwrite::RunDescription<'_>,
    ) -> crate::directwrite::Result<()> {
        self.1.push((self.0, desc.text.to_vec()));
        Ok(())
    }
}

#[test]
fn guest_layout_passes_utf16_runs_checks_ranges_and_publishes_complete_metrics() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, f) = writing(width);
        let out = h.base + 64;
        let name = wide(&mut h, 128, "Sample");
        let locale = wide(&mut h, 160, "en-US");
        let text = wide(&mut h, 192, "Hfi");
        let bits = |x: f32| u64::from(x.to_bits());
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut Backend, $o, $s, $a))
            };
        }
        call!(f, 15, &[name, 0, 400, 0, 5, bits(16.), locale, out]).unwrap();
        let format = memory::pointer(&h, out).unwrap();
        call!(f, 18, &[text, 3, format, bits(100.), bits(40.), out]).unwrap();
        let layout = memory::pointer(&h, out).unwrap();
        call!(layout, 60, &[out]).unwrap();
        let metrics = memory::read::<36>(&h, out).unwrap();
        assert_eq!(memory::at_u32(&metrics, 20), 100f32.to_bits());
        assert_eq!(memory::at_u32(&metrics, 32), 1);
        assert!(f32::from_bits(memory::at_u32(&metrics, 8)) > 0.);
        assert_eq!(
            call!(layout, 59, &[0, 0, out]),
            Err(crate::directwrite::Error::INSUFFICIENT_BUFFER.into())
        );
        assert_eq!(memory::at_u32(&memory::read::<4>(&h, out).unwrap(), 0), 1);
        call!(layout, 58, &[name, 53, bits(0.), bits(0.)]).unwrap();
        assert_eq!(h.text_runs, [(name, "Hfi".encode_utf16().collect())]);
        let raw = h.base + 384;
        call!(layout, 62, &[raw, 2, out]).unwrap();
        assert_eq!(u32::from_le_bytes(memory::read(&h, out).unwrap()), 2);
        assert_eq!(u16::from_le_bytes(memory::read(&h, raw + 12).unwrap()), 2);
        assert_eq!(
            u16::from_le_bytes(memory::read(&h, raw + 14).unwrap()) & 1,
            1
        );
        call!(layout, 63, &[out]).unwrap();
        assert_eq!(
            u32::from_le_bytes(memory::read(&h, out).unwrap()),
            memory::at_u32(&metrics, 8)
        );
        assert_eq!(call!(layout, 74, &[0]), Ok(0));
        assert_eq!(call!(layout, 75, &[]), Ok(0));
        assert_eq!(call!(layout, 76, &[1]), Ok(0));
        assert_eq!(call!(layout, 77, &[]), Ok(1));
        assert_eq!(call!(format, 31, &[]), Ok(1));
        assert_eq!(
            call!(layout, 36, &[1, u64::MAX]),
            Err(Error::INVALID_ARGUMENT)
        );
        call!(layout, 36, &[1, 1 | (2u64 << 32)]).unwrap();
        call!(layout, 51, &[2, out, out + 4]).unwrap();
        assert_eq!(
            memory::read::<12>(&h, out).unwrap(),
            [1u32, 1, 2].map(u32::to_le_bytes).as_flattened()
        );
        let previous = memory::read::<48>(&h, out).unwrap();
        for slot in [64, 65] {
            assert_eq!(
                call!(layout, slot, &[0, 0, out, out + 4, out + 6]),
                Err(Error::INVALID_ARGUMENT)
            );
            assert_eq!(memory::read::<48>(&h, out).unwrap(), previous);
        }
        call!(layout, 65, &[1, 0, out, out + 4, out + 8]).unwrap();
        assert_eq!(
            memory::at_u32(&memory::read::<36>(&h, out + 8).unwrap(), 4),
            2
        );
    }
}

#[derive(Default)]
struct OverlayBackend(Vec<crate::graphics::overlay::Quad>, Vec<[u32; 6]>);
impl Renderer for OverlayBackend {
    fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }
    fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }
    fn overlay(
        &mut self,
        frame: &crate::graphics::overlay::Overlay,
    ) -> std::result::Result<(), RenderError> {
        self.0.extend_from_slice(&frame.quads);
        Ok(())
    }
    fn copy_rect(
        &mut self,
        source: &crate::graphics::Image,
        region: crate::graphics::Rect,
        dest: &crate::graphics::Image,
        x: u32,
        y: u32,
    ) -> std::result::Result<(), RenderError> {
        assert_ne!(source.id(), dest.id());
        self.1
            .push([region.left, region.top, region.right, region.bottom, x, y]);
        Ok(())
    }
}

#[test]
fn guest_device_context_maps_bitmap_aliases_snapshots_brush_and_retires_with_tags() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        let mut gpu = OverlayBackend::default();
        let factory = factory();
        let mut p = Process::new(factory.clone());
        let out = h.base + 64;
        let device = Device::new(factory.enum_adapter(0).unwrap(), &gpu);
        p.output(&mut h, out, Object::Device(device), Interface::DxgiDevice)
            .unwrap();
        let dxgi = memory::pointer(&h, out).unwrap();
        let create = frame(&mut h, 512, &[dxgi, 0, out], None);
        let result =
            ready(p.invoke_export(&mut h, &mut gpu, Export::D2D1CreateDevice, create)).unwrap();
        assert_eq!(result.value, ReturnValue::HResult(0));
        let device = memory::pointer(&h, out).unwrap();
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut gpu, $o, $s, $a))
            };
        }
        call!(device, 4, &[0, out]).unwrap();
        let ctx = memory::pointer(&h, out).unwrap();
        let props = h.store(
            192,
            [87u32, 1, 0, 0, 1, 0, 0, 0]
                .map(u32::to_le_bytes)
                .as_flattened(),
        );
        call!(ctx, 57, &[16 | 12u64 << 32, 0, 0, props, out]).unwrap();
        let bitmap = memory::pointer(&h, out).unwrap();
        call!(ctx, 74, &[bitmap]).unwrap();
        call!(ctx, 75, &[out]).unwrap();
        assert_eq!(
            h.interface(bitmap).unwrap(),
            h.interface(memory::pointer(&h, out).unwrap()).unwrap()
        );
        let color = h.store(256, [1f32, 0., 0., 1.].map(f32::to_le_bytes).as_flattened());
        let rect = h.store(288, [1f32, 1., 7., 8.].map(f32::to_le_bytes).as_flattened());
        call!(ctx, 8, &[color, 0, out]).unwrap();
        let brush = memory::pointer(&h, out).unwrap();
        call!(ctx, 48, &[]).unwrap();
        call!(ctx, 17, &[rect, brush]).unwrap();
        call!(brush, 4, &[u64::from(0.5f32.to_bits())]).unwrap();
        call!(ctx, 17, &[rect, brush]).unwrap();
        call!(ctx, 38, &[u64::MAX, 1 << 53]).unwrap();
        call!(ctx, 46, &[]).unwrap();
        assert_eq!(
            call!(ctx, 49, &[out, out + 8]),
            Err(crate::direct2d::Error::PUSH_POP_UNBALANCED.into())
        );
        assert_eq!(
            memory::read::<16>(&h, out).unwrap(),
            [u64::MAX, 1 << 53].map(u64::to_le_bytes).as_flattened()
        );
        assert_eq!(gpu.0.len(), 2);
        assert_eq!(gpu.0[0].color, [1., 0., 0., 1.]);
        assert_eq!(gpu.0[1].color, [0.5, 0., 0., 0.5]);
    }
}

#[test]
fn glyph_run_outline_validates_before_calls_and_leaves_the_geometry_sink_open() {
    use crate::directwrite::{FontFace, OutlineSegment::*};
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, _) = writing(width);
        let out = h.base + 64;
        let font = FontFace::from_bytes(font_test_data::NOTOSERIF_AUTOHINT_SHAPING, 0).unwrap();
        let id = font.glyph_index('H');
        let ids = h.store(140, [id, u16::MAX].map(u16::to_le_bytes).as_flattened());
        let advances = h.store(160, &16f32.to_le_bytes());
        let offsets = h.store(176, [2f32, 3.].map(f32::to_le_bytes).as_flattened());
        p.output(
            &mut h,
            out,
            Object::Canvas(Rc::new(super::super::canvas::Canvas::Face(font))),
            Interface::WriteFontFace,
        )
        .unwrap();
        let face = memory::pointer(&h, out).unwrap();
        let em = u64::from(16f32.to_bits());
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut Backend, $o, $s, $a))
            };
        }
        assert_eq!(
            call!(face, 14, &[em, ids, 0, 0, 2, 0, 0, 47]),
            Err(Error::INVALID_ARGUMENT)
        );
        assert_eq!(
            call!(face, 14, &[em, ids, 0, 0, 1, 0, 0, face]),
            Err(NO_INTERFACE)
        );
        assert_eq!(call!(face, 14, &[em, ids, 0, 0, 1, 0, 0, 0]), Err(POINTER));
        assert!(h.outlines.is_empty());
        call!(face, 14, &[em, ids, 0, 0, 1, 0, 0, 47]).unwrap();
        call!(face, 14, &[em, ids, advances, offsets, 1, 0, 1, 47]).unwrap();
        let Begin([x, y]) = h.outlines[0][0] else {
            panic!()
        };
        assert_eq!(h.outlines[1][0], Begin([x - 18., y - 3.]));
        assert!(h.outlines[0].iter().any(|s| matches!(s, Cubic(_))));
        let iid = h.store(96, &Interface::D2dFactory.iid());
        let call = frame(&mut h, 512, &[0, iid, 0, out], None);
        ready(p.invoke_export(&mut h, &mut Backend, Export::D2D1CreateFactory, call)).unwrap();
        let factory = memory::pointer(&h, out).unwrap();
        call!(factory, 10, &[out]).unwrap();
        let shape = memory::pointer(&h, out).unwrap();
        call!(shape, 17, &[out]).unwrap();
        let sink = memory::pointer(&h, out).unwrap();
        assert_eq!(
            call!(face, 14, &[em, ids, 0, 0, 2, 0, 0, sink]),
            Err(Error::INVALID_ARGUMENT)
        );
        call!(face, 14, &[em, ids, 0, 0, 1, 0, 0, sink]).unwrap();
        call!(sink, 9, &[]).unwrap();
        call!(shape, 13, &[0, u64::from(0.25f32.to_bits()), out]).unwrap();
        assert!(f32::from_le_bytes(memory::read(&h, out).unwrap()) > 0.);
    }
}

#[test]
fn geometry_sink_consumes_packed_points_and_closes_once() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        let mut p = Process::new(factory());
        let out = h.base + 64;
        let iid = h.store(96, &Interface::D2dFactory.iid());
        let call = frame(&mut h, 512, &[0, iid, 0, out], None);
        ready(p.invoke_export(&mut h, &mut Backend, Export::D2D1CreateFactory, call)).unwrap();
        let factory = memory::pointer(&h, out).unwrap();
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut Backend, $o, $s, $a))
            };
        }
        call!(factory, 10, &[out]).unwrap();
        let shape = memory::pointer(&h, out).unwrap();
        call!(shape, 17, &[out]).unwrap();
        let sink = memory::pointer(&h, out).unwrap();
        call!(sink, 5, &[0, 0]).unwrap();
        for (x, y) in [(8f32, 0f32), (0., 4.)] {
            let packed = u64::from(x.to_bits()) | (u64::from(y.to_bits()) << 32);
            let args = if width == PointerWidth::Bits32 {
                vec![sink, packed, packed >> 32]
            } else {
                vec![sink, packed]
            };
            let add = frame(&mut h, 512, &args, None);
            let done = ready(p.invoke_frame(&mut h, &mut Backend, 10, add)).unwrap();
            assert_eq!(
                done.x86_stack_argument_bytes,
                if width == PointerWidth::Bits32 { 12 } else { 0 }
            );
        }
        call!(sink, 8, &[1]).unwrap();
        call!(sink, 9, &[]).unwrap();
        assert_eq!(
            call!(sink, 9, &[]),
            Err(crate::direct2d::Error::WRONG_STATE.into())
        );
        call!(shape, 13, &[0, u64::from(0.25f32.to_bits()), out]).unwrap();
        assert_eq!(f32::from_le_bytes(memory::read(&h, out).unwrap()), 16.);
    }
}

#[test]
fn surface_bitmap_options_and_rejected_aliases_survive_guest_target_changes() {
    use crate::{
        direct2d as d2,
        dxgi::{Output, SwapChainDesc, SwapEffect},
        graphics::PixelFormat,
    };
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        let mut gpu = Backend;
        let factory = factory();
        let mut p = Process::new(factory.clone());
        let out = h.base + 64;
        let device = Device::new(factory.enum_adapter(0).unwrap(), &gpu);
        let chain = ready(factory.create_swap_chain(
            device.dxgi_device(),
            &mut gpu,
            SwapChainDesc {
                width: 8,
                height: 8,
                format: PixelFormat::Abgr8888,
                output: Output::Headless,
                buffer_count: 2,
                effect: SwapEffect::Sequential,
            },
        ))
        .unwrap();
        let texture = device
            .texture_from_back_buffer(chain.get_buffer(0).unwrap())
            .unwrap();
        p.output(
            &mut h,
            out,
            Object::Texture2D(texture),
            Interface::DxgiSurface,
        )
        .unwrap();
        let surface = memory::pointer(&h, out).unwrap();
        let create = frame(&mut h, 512, &[surface, 0, out], None);
        let result =
            ready(p.invoke_export(&mut h, &mut gpu, Export::D2D1CreateDeviceContext, create))
                .unwrap();
        assert_eq!(result.value, ReturnValue::HResult(0));
        let ctx = memory::pointer(&h, out).unwrap();
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut gpu, $o, $s, $a))
            };
        }
        let props = h.store(
            192,
            [28u32, 1, 0, 0, 1, 0, 0, 0]
                .map(u32::to_le_bytes)
                .as_flattened(),
        );
        // A render-only back buffer cannot acquire a shader-readable view.
        assert_eq!(
            call!(ctx, 62, &[surface, props, out]),
            Err(Error::INVALID_ARGUMENT)
        );
        h.store(208, &3u32.to_le_bytes());
        call!(ctx, 62, &[surface, props, out]).unwrap();
        let alias = memory::pointer(&h, out).unwrap();
        assert_eq!(call!(alias, 12, &[]), Ok(3));
        call!(alias, 13, &[out]).unwrap();
        assert_eq!(memory::pointer(&h, out).unwrap(), surface);
        call!(surface, 2, &[]).unwrap();
        call!(ctx, 75, &[out]).unwrap();
        let previous = memory::pointer(&h, out).unwrap();
        assert_ne!(h.interface(previous).unwrap(), h.interface(alias).unwrap());
        let rect = h.store(288, [1f32, 1., 7., 8.].map(f32::to_le_bytes).as_flattened());
        call!(ctx, 48, &[]).unwrap();
        call!(ctx, 45, &[rect, 0]).unwrap();
        call!(ctx, 74, &[alias]).unwrap();
        call!(ctx, 75, &[out]).unwrap();
        assert_eq!(memory::pointer(&h, out).unwrap(), previous);
        call!(ctx, 46, &[]).unwrap();
        assert_eq!(call!(ctx, 49, &[0, 0]), Err(d2::Error::WRONG_STATE.into()));
        call!(ctx, 48, &[]).unwrap();
        call!(ctx, 26, &[alias, 0, u64::from(1f32.to_bits()), 1, 0]).unwrap();
        assert_eq!(
            call!(ctx, 49, &[0, 0]),
            Err(d2::Error::BITMAP_CANNOT_DRAW.into())
        );
    }
}

#[test]
fn effect_images_keep_com_identity_and_defer_only_draw_errors() {
    use crate::direct2d::{self as d2, effects::Kind};
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        let mut gpu = OverlayBackend::default();
        let factory = factory();
        let mut p = Process::new(factory.clone());
        let out = h.base + 64;
        let device = Device::new(factory.enum_adapter(0).unwrap(), &gpu);
        p.output(&mut h, out, Object::Device(device), Interface::DxgiDevice)
            .unwrap();
        let dxgi = memory::pointer(&h, out).unwrap();
        let create = frame(&mut h, 512, &[dxgi, 0, out], None);
        let result =
            ready(p.invoke_export(&mut h, &mut gpu, Export::D2D1CreateDevice, create)).unwrap();
        assert_eq!(result.value, ReturnValue::HResult(0));
        let device = memory::pointer(&h, out).unwrap();
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut gpu, $o, $s, $a))
            };
        }
        call!(device, 4, &[0, out]).unwrap();
        let ctx = memory::pointer(&h, out).unwrap();
        let props = h.store(
            192,
            [87u32, 1, 0, 0, 1, 0, 0, 0]
                .map(u32::to_le_bytes)
                .as_flattened(),
        );
        call!(ctx, 57, &[16 | 12u64 << 32, 0, 0, props, out]).unwrap();
        let bitmap = memory::pointer(&h, out).unwrap();
        call!(ctx, 74, &[bitmap]).unwrap();
        call!(ctx, 75, &[out]).unwrap();
        assert_eq!(
            h.interface(bitmap).unwrap(),
            h.interface(memory::pointer(&h, out).unwrap()).unwrap()
        );
        let clsid = h.store(256, &Kind::Opacity.clsid());
        call!(ctx, 63, &[clsid, out]).unwrap();
        let opacity = memory::pointer(&h, out).unwrap();
        let property = wide(&mut h, 320, "Opacity");
        let half = h.store(384, &0.5f32.to_le_bytes());
        call!(opacity, 8, &[property, 5, half, 4]).unwrap();
        call!(opacity, 11, &[0, 0, out, 4]).unwrap();
        assert_eq!(memory::read::<4>(&h, out).unwrap(), 0.5f32.to_le_bytes());
        call!(opacity, 18, &[out]).unwrap();
        let image = memory::pointer(&h, out).unwrap();
        call!(opacity, 14, &[0, image, 1]).unwrap();
        call!(opacity, 16, &[0, out]).unwrap();
        assert_eq!(
            h.interface(image).unwrap(),
            h.interface(memory::pointer(&h, out).unwrap()).unwrap()
        );
        call!(ctx, 48, &[]).unwrap();
        call!(ctx, 38, &[41, 42]).unwrap();
        call!(ctx, 83, &[image, 0, 0, 1, 0]).unwrap();
        assert_eq!(
            call!(ctx, 49, &[out, out + 8]),
            Err(d2::Error::CYCLIC_GRAPH.into())
        );
        assert_eq!(
            memory::read::<16>(&h, out).unwrap(),
            [41u64, 42].map(u64::to_le_bytes).as_flattened()
        );
        call!(ctx, 59, &[2, 0, 0, out]).unwrap();
        let color = memory::pointer(&h, out).unwrap();
        if width == PointerWidth::Bits32 {
            h.store(212, &(color as u32).to_le_bytes());
        } else {
            h.store(216, &color.to_le_bytes());
        }
        call!(ctx, 57, &[8 | (8u64 << 32), 0, 0, props, out]).unwrap();
        let bitmap = memory::pointer(&h, out).unwrap();
        call!(bitmap, 11, &[out]).unwrap();
        assert_eq!(
            h.interface(color).unwrap(),
            h.interface(memory::pointer(&h, out).unwrap()).unwrap()
        );
        call!(opacity, 14, &[0, bitmap, 1]).unwrap();
        call!(ctx, 70, &[image, out]).unwrap();
        assert_eq!(
            memory::read::<16>(&h, out).unwrap(),
            [0f32, 0., 8., 8.].map(f32::to_le_bytes).as_flattened()
        );
        call!(ctx, 48, &[]).unwrap();
        call!(ctx, 83, &[image, 0, 0, 1, 0]).unwrap();
        call!(ctx, 49, &[out, out + 8]).unwrap();
        assert_eq!(gpu.0.len(), 1);
        h.store(256, &[0; 16]);
        assert_eq!(
            call!(ctx, 63, &[clsid, out]),
            Err(d2::Error::EFFECT_IS_NOT_REGISTERED.into())
        );
        assert_eq!(memory::pointer(&h, out).unwrap(), 0);
    }
}

#[test]
fn analyzer_placements_and_glyph_masks_share_one_validated_guest_run() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, factory) = writing(width);
        h.memory.resize(8192, 0);
        let out = h.base + 32;
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut Backend, $o, $s, $a))
            };
        }
        call!(factory, 3, &[out, 0]).unwrap();
        let collection = memory::pointer(&h, out).unwrap();
        call!(collection, 4, &[0, out]).unwrap();
        let family = memory::pointer(&h, out).unwrap();
        call!(family, 7, &[400, 5, 0, out]).unwrap();
        let font = memory::pointer(&h, out).unwrap();
        call!(font, 13, &[out]).unwrap();
        let face = memory::pointer(&h, out).unwrap();
        call!(factory, 21, &[out]).unwrap();
        let analyzer = memory::pointer(&h, out).unwrap();
        let latin = icu_properties::PropertyParser::<icu_properties::props::Script>::new()
            .get_strict_u16("Latn")
            .unwrap() as u64;
        assert_eq!(
            call!(analyzer, 20, &[face, latin, 0, 0, out, 0]),
            Err(crate::directwrite::Error::INSUFFICIENT_BUFFER.into())
        );
        let count = u32::from_le_bytes(memory::read(&h, out).unwrap());
        let tags = h.base + 768;
        call!(analyzer, 20, &[face, latin, 0, count.into(), out, tags]).unwrap();
        assert!(
            memory::read_vec(&h, tags, count as usize * 4)
                .unwrap()
                .chunks_exact(4)
                .any(|t| t == b"liga")
        );
        let text = wide(&mut h, 128, "Hi");
        let script = h.store(160, &[0; 4]);
        let map = h.store(192, &[0xcc; 4]);
        let props = map + 8;
        let ids = props + 8;
        let flags = ids + 8;
        let advances = flags + 8;
        let offsets = advances + 8;
        let mut glyphs = [
            text, 2, face, 0, 0, script, 0, 0, 0, 0, 0, 1, map, props, ids, flags, out,
        ];
        assert_eq!(
            call!(analyzer, 7, &glyphs),
            Err(crate::directwrite::Error::INSUFFICIENT_BUFFER.into())
        );
        assert_eq!(memory::read::<4>(&h, map).unwrap(), [0xcc; 4]);
        glyphs[11] = 2;
        call!(analyzer, 7, &glyphs).unwrap();
        assert_eq!(memory::read::<4>(&h, map).unwrap(), [0, 0, 1, 0]);
        assert_eq!(memory::read::<4>(&h, out).unwrap(), [2, 0, 0, 0]);
        call!(
            analyzer,
            21,
            &[
                face,
                latin,
                0,
                u32::from_le_bytes(*b"liga").into(),
                2,
                ids,
                out
            ]
        )
        .unwrap();
        assert_eq!(memory::read::<2>(&h, out).unwrap(), [0, 0]);
        let em = u64::from(18f32.to_bits());
        let args = [
            text, map, props, 2, ids, flags, 2, face, em, 0, 0, script, 0, 0, 0, 0, advances,
            offsets,
        ];
        call!(analyzer, 8, &args).unwrap();
        assert!(f32::from_le_bytes(memory::read(&h, advances).unwrap()) > 0.);
        let n = memory::pointer_bytes(&h);
        let mut bytes = face.to_le_bytes()[..n].to_vec();
        bytes.extend((em as u32).to_le_bytes());
        bytes.extend(2u32.to_le_bytes());
        for ptr in [ids, advances, offsets] {
            bytes.extend(&ptr.to_le_bytes()[..n]);
        }
        bytes.extend([0u8; 8]);
        let run = h.store(320, &bytes);
        call!(
            factory,
            23,
            &[run, u64::from(1f32.to_bits()), 0, 1, 0, 0, 0, out]
        )
        .unwrap();
        let analysis = memory::pointer(&h, out).unwrap();
        let bounds = h.base + 448;
        call!(analysis, 3, &[0, bounds]).unwrap();
        let rect = memory::read::<16>(&h, bounds).unwrap();
        let [l, t, r, b] = std::array::from_fn(|i| memory::at_u32(&rect, i * 4) as i32);
        assert!(r > l && b > t);
        let count = ((r - l) * (b - t)) as u64;
        let data = h.base + 1024;
        assert_eq!(
            call!(analysis, 4, &[0, bounds, data, count - 1]),
            Err(crate::directwrite::Error::INSUFFICIENT_BUFFER.into())
        );
        call!(analysis, 4, &[0, bounds, data, count]).unwrap();
        assert!(
            memory::read_vec(&h, data, count as usize)
                .unwrap()
                .contains(&255)
        );
        let bits = |v: f32| u64::from(v.to_bits());
        let mut args = [bits(2.), bits(0.75), bits(1.5), bits(0.25), 1, 4, 2, out];
        call!(factory, 29, &args).unwrap();
        let params = memory::pointer(&h, out).unwrap();
        assert_eq!(call!(params, 8, &[]), Ok(bits(1.5)));
        assert_eq!(call!(params, 9, &[]), Ok(2));
        args[6] = 3;
        assert_eq!(call!(factory, 29, &args), Err(Error::INVALID_ARGUMENT));
        assert_eq!(memory::pointer(&h, out).unwrap(), params);
        assert_eq!(
            call!(factory, 30, &[run, 0, 4, 0, 0, 1, 0, 0, out]),
            Err(Error::INVALID_ARGUMENT)
        );
        call!(factory, 30, &[run, 0, 4, 0, 1, 1, 0, 0, out]).unwrap();
        let gray = memory::pointer(&h, out).unwrap();
        call!(gray, 5, &[params, out, out + 4, out + 8]).unwrap();
        assert_eq!(
            memory::read::<12>(&h, out).unwrap(),
            [2f32, 1.5, 0.].map(f32::to_le_bytes).as_flattened()
        );
        call!(gray, 3, &[0, bounds]).unwrap();
        call!(gray, 4, &[0, bounds, data, count]).unwrap();
        assert!(
            memory::read_vec(&h, data, count as usize)
                .unwrap()
                .iter()
                .any(|&c| c > 0 && c < 255)
        );
        call!(factory, 24, &[out, 0]).unwrap();
        let eudc = memory::pointer(&h, out).unwrap();
        assert_eq!(call!(eudc, 3, &[]), Ok(0));
    }
}

#[test]
fn color_enumerator_holds_face_and_borrows_each_run_only_until_move_or_release() {
    use crate::directwrite::FontFace;
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, factory) = writing(width);
        let n = memory::pointer_bytes(&h);
        let out = h.base + 32;
        let face = FontFace::from_bytes(font_test_data::COLRV0V1, 0).unwrap();
        let layers = face.color_layers(168).unwrap();
        assert!(layers.len() >= 2);
        let first = layers[0];
        let expected = face.palette_entries(0, 0, 1).unwrap()[0];
        p.output(
            &mut h,
            out,
            Object::Canvas(Rc::new(super::super::canvas::Canvas::Face(face))),
            Interface::WriteFontFace2,
        )
        .unwrap();
        let face = memory::pointer(&h, out).unwrap();
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut Backend, $o, $s, $a))
            };
        }
        call!(face, 33, &[0, 0, 1, out]).unwrap();
        assert_eq!(
            memory::read::<16>(&h, out).unwrap(),
            expected.map(f32::to_le_bytes).as_flattened()
        );
        let ids = h.store(128, &168u16.to_le_bytes());
        let mut run = face.to_le_bytes()[..n].to_vec();
        run.extend(18f32.to_le_bytes());
        run.extend(1u32.to_le_bytes());
        run.extend(&ids.to_le_bytes()[..n]);
        run.resize(4 * n + 16, 0);
        let run = h.store(192, &run);
        call!(factory, 28, &[0, 0, run, 0, 0, 0, 0, out]).unwrap();
        let enumerator = memory::pointer(&h, out).unwrap();
        assert_eq!(call!(face, 2, &[]), Ok(1));
        assert!(call!(enumerator, 4, &[out]).is_err());
        call!(enumerator, 3, &[out]).unwrap();
        assert_eq!(memory::read::<4>(&h, out).unwrap(), 1u32.to_le_bytes());
        call!(enumerator, 4, &[out]).unwrap();
        let current = memory::pointer(&h, out).unwrap();
        assert_eq!(memory::pointer(&h, current).unwrap(), face);
        let gid = memory::pointer(&h, current + n as u64 + 8).unwrap();
        assert_eq!(
            memory::read::<2>(&h, gid).unwrap(),
            first.glyph.to_le_bytes()
        );
        call!(enumerator, 4, &[out]).unwrap();
        assert_eq!(memory::pointer(&h, out).unwrap(), current);
        assert!(h.mapped);
        call!(enumerator, 3, &[out]).unwrap();
        assert!(!h.mapped);
        call!(enumerator, 4, &[out]).unwrap();
        assert!(h.mapped);
        assert_eq!(call!(enumerator, 2, &[]), Ok(0));
        assert!(!h.mapped);
        assert!(call!(face, 30, &[]).is_err());
    }
}

#[test]
fn text_direction_and_flow_round_trip_in_both_layout_axes() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, f) = writing(width);
        let out = h.base + 64;
        let name = wide(&mut h, 128, "Sample");
        let locale = wide(&mut h, 160, "en-US");
        let text = wide(&mut h, 192, "Hfi");
        let bits = |x: f32| u64::from(x.to_bits());
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut Backend, $o, $s, $a))
            };
        }
        call!(f, 15, &[name, 0, 400, 0, 5, bits(16.), locale, out]).unwrap();
        let format = memory::pointer(&h, out).unwrap();
        call!(format, 6, &[3]).unwrap();
        call!(format, 7, &[2]).unwrap();
        call!(f, 18, &[text, 3, format, bits(100.), bits(80.), out]).unwrap();
        let layout = memory::pointer(&h, out).unwrap();
        assert_eq!(call!(layout, 14, &[]), Ok(3));
        assert_eq!(call!(layout, 15, &[]), Ok(2));
        call!(layout, 65, &[0, 0, out, out + 4, out + 8]).unwrap();
        let y = f32::from_le_bytes(memory::read(&h, out + 4).unwrap());
        assert!((y - 80.).abs() < 0.0001);
        call!(layout, 7, &[1]).unwrap();
        assert_eq!(call!(layout, 6, &[4]), Err(Error::INVALID_ARGUMENT));
        assert_eq!(call!(layout, 14, &[]), Ok(0));
        assert_eq!(call!(layout, 15, &[]), Ok(1));
        assert_eq!(call!(format, 14, &[]), Ok(3));
    }
}

#[test]
fn factory_effect_metadata_matches_the_graph_and_checks_optional_output_spans() {
    use crate::direct2d::{self as d2, effects::Kind};
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        let mut p = Process::new(factory());
        let out = h.base + 64;
        let iid = h.store(160, &Interface::D2dFactory1.iid());
        let create = frame(&mut h, 512, &[0, iid, 0, out], None);
        let result =
            ready(p.invoke_export(&mut h, &mut Backend, Export::D2D1CreateFactory, create))
                .unwrap();
        assert_eq!(result.value, ReturnValue::HResult(0));
        let factory = memory::pointer(&h, out).unwrap();
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut Backend, $o, $s, $a))
            };
        }
        call!(factory, 25, &[0, 0, 0, out]).unwrap();
        assert_eq!(
            u32::from_le_bytes(memory::read(&h, out).unwrap()),
            Kind::REGISTERED.len() as u32
        );
        let saved = memory::read::<24>(&h, out).unwrap();
        assert_eq!(
            call!(factory, 25, &[out, 1, out + 4, out + 16]),
            Err(Error::INVALID_ARGUMENT)
        );
        assert_eq!(memory::read::<24>(&h, out).unwrap(), saved);
        call!(factory, 25, &[out, 1, out + 16, 0]).unwrap();
        assert_eq!(
            memory::read::<16>(&h, out).unwrap(),
            Kind::REGISTERED[0].0.clsid()
        );
        assert_eq!(u32::from_le_bytes(memory::read(&h, out + 16).unwrap()), 1);
        let blur = h.store(256, &Kind::GaussianBlur.clsid());
        call!(factory, 26, &[blur, out]).unwrap();
        let metadata = memory::pointer(&h, out).unwrap();
        assert_eq!(call!(metadata, 3, &[]), Ok(3));
        call!(metadata, 11, &[0x80000000, 13, out, 16]).unwrap();
        assert_eq!(
            memory::read::<16>(&h, out).unwrap(),
            Kind::GaussianBlur.clsid()
        );
        call!(metadata, 11, &[0, 5, out, 4]).unwrap();
        assert_eq!(f32::from_le_bytes(memory::read(&h, out).unwrap()), 3.);
        assert_eq!(
            call!(metadata, 9, &[0, 5, out, 4]),
            Err(d2::Error::INVALID_PROPERTY.into())
        );
        call!(metadata, 13, &[0, out]).unwrap();
        let sub = memory::pointer(&h, out).unwrap();
        call!(sub, 11, &[0x80000003, 5, out, 4]).unwrap();
        assert_eq!(f32::from_le_bytes(memory::read(&h, out).unwrap()), 250.);
    }
}

#[test]
fn fallback_builder_pins_a_collection_and_maps_only_the_matching_utf16_prefix() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, f) = writing(width);
        let out = h.base + 32;
        let family = wide(&mut h, 96, "Sample");
        let locale = wide(&mut h, 120, "en-US");
        let names = h.store(
            160,
            &family.to_le_bytes()[..if width == PointerWidth::Bits32 { 4 } else { 8 }],
        );
        let ranges = h.store(200, [72u32, 72].map(u32::to_le_bytes).as_flattened());
        let bits = |v: f32| u64::from(v.to_bits());
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut Backend, $o, $s, $a))
            };
        }
        call!(f, 15, &[family, 0, 400, 0, 5, bits(12.), locale, out]).unwrap();
        let format = memory::pointer(&h, out).unwrap();
        call!(f, 27, &[out]).unwrap();
        let builder = memory::pointer(&h, out).unwrap();
        call!(builder, 3, &[ranges, 1, names, 1, 0, locale, 0, bits(1.25)]).unwrap();
        call!(builder, 5, &[out]).unwrap();
        let fallback = memory::pointer(&h, out).unwrap();
        call!(format, 34, &[fallback]).unwrap();
        call!(format, 35, &[out]).unwrap();
        assert_eq!(memory::pointer(&h, out).unwrap(), fallback);
        p.refresh_system_fonts(Default::default());
        let map = [57, 5, 3, 0, 0, 400, 0, 5, out, out + 8, out + 16];
        call!(fallback, 3, &map).unwrap();
        assert_eq!(u32::from_le_bytes(memory::read(&h, out).unwrap()), 2);
        assert_eq!(
            f32::from_le_bytes(memory::read(&h, out + 16).unwrap()),
            1.25
        );
        let font = memory::pointer(&h, out + 8).unwrap();
        assert_eq!(call!(font, 4, &[]), Ok(400));
        let mut overlap = map;
        overlap[10] = out + 8;
        assert_eq!(call!(fallback, 3, &overlap), Err(Error::INVALID_ARGUMENT));
        assert_eq!(memory::pointer(&h, out + 8).unwrap(), font);
        let values = h.store(232, [*b"wght", 600f32.to_le_bytes()].as_flattened());
        call!(
            fallback,
            4,
            &[57, 5, 3, 0, 0, values, 1, out, out + 4, out + 8]
        )
        .unwrap();
        assert_eq!(u32::from_le_bytes(memory::read(&h, out).unwrap()), 2);
        assert_eq!(f32::from_le_bytes(memory::read(&h, out + 4).unwrap()), 1.25);
        let face = memory::pointer(&h, out + 8).unwrap();
        assert_eq!(call!(face, 43, &[72]), Ok(1));
        assert!(call!(face, 53, &[]).unwrap() > 0);
    }
}

#[test]
fn selection_edits_preserve_requested_fonts_and_publish_ranges_atomically() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, f) = writing(width);
        let out = h.base + 64;
        let name = wide(&mut h, 128, "Sample");
        let locale = wide(&mut h, 160, "en-US");
        let text = wide(&mut h, 192, "HHH");
        let family = wide(&mut h, 216, "Absent");
        let bits = |x: f32| u64::from(x.to_bits());
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut Backend, $o, $s, $a))
            };
        }
        call!(f, 15, &[name, 0, 400, 0, 5, bits(12.), locale, out]).unwrap();
        let format = memory::pointer(&h, out).unwrap();
        call!(f, 18, &[text, 3, format, bits(120.), bits(40.), out]).unwrap();
        let layout = memory::pointer(&h, out).unwrap();
        let range = 1 | (2u64 << 32);
        call!(layout, 44, &[0, out, out + 8]).unwrap();
        let collection = memory::pointer(&h, out).unwrap();
        call!(layout, 30, &[collection, range]).unwrap();
        call!(layout, 31, &[family, range]).unwrap();
        for (setter, value) in [(32, 750), (33, 2), (34, 7)] {
            call!(layout, setter, &[value, range]).unwrap();
        }
        assert_eq!(
            call!(layout, 32, &[1000, range]),
            Err(Error::INVALID_ARGUMENT)
        );
        for (position, slot, expected) in [
            (0, 47, 400),
            (2, 47, 750),
            (1, 48, 2),
            (2, 49, 7),
            (1, 45, 6),
        ] {
            call!(layout, slot, &[position, out, out + 4]).unwrap();
            let (start, length) = if position == 0 { (0, 1) } else { (1, 2) };
            assert_eq!(
                memory::read::<12>(&h, out).unwrap(),
                [expected as u32, start, length]
                    .map(u32::to_le_bytes)
                    .as_flattened()
            );
        }
        let before = memory::read::<24>(&h, out).unwrap();
        assert_eq!(
            call!(layout, 46, &[1, out, 6, 0]),
            Err(crate::directwrite::Error::INSUFFICIENT_BUFFER.into())
        );
        assert_eq!(
            call!(layout, 46, &[1, out, 7, out + 8]),
            Err(Error::INVALID_ARGUMENT)
        );
        assert_eq!(memory::read::<24>(&h, out).unwrap(), before);
        call!(layout, 46, &[1, out, 7, out + 16]).unwrap();
        assert_eq!(
            memory::read::<14>(&h, out).unwrap(),
            memory::read::<14>(&h, family).unwrap()
        );
        call!(layout, 57, &[1, out, 6, 0]).unwrap();
        assert_eq!(
            memory::read::<12>(&h, out).unwrap(),
            memory::read::<12>(&h, locale).unwrap()
        );
        call!(f, 16, &[out]).unwrap();
        let typography = memory::pointer(&h, out).unwrap();
        call!(typography, 3, &[u64::from(u32::from_le_bytes(*b"liga"))]).unwrap();
        call!(layout, 40, &[typography, range]).unwrap();
        call!(layout, 55, &[1, out, out + 8]).unwrap();
        let saved = memory::pointer(&h, out).unwrap();
        assert_eq!(call!(saved, 4, &[]), Ok(1));
        call!(layout, 55, &[0, out, 0]).unwrap();
        assert_eq!(memory::pointer(&h, out).unwrap(), 0);
    }
}

#[test]
fn analyzer_orientations_preserve_origin_and_spacing_allows_in_place_clusters() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, f) = writing(width);
        let out = h.base + 48;
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut Backend, $o, $s, $a))
            };
        }
        call!(f, 21, &[out]).unwrap();
        let analyzer = memory::pointer(&h, out).unwrap();
        let b = |v: f32| u64::from(v.to_bits());
        call!(analyzer, 13, &[0, 1, out]).unwrap();
        assert_eq!(
            memory::read::<24>(&h, out).unwrap(),
            [0., 1., -1., 0., 0., 0.]
                .map(f32::to_le_bytes)
                .as_flattened()
        );
        call!(analyzer, 19, &[3, 0, b(3.), b(7.), out]).unwrap();
        assert_eq!(
            memory::read::<24>(&h, out).unwrap(),
            [0., -1., 1., 0., -4., 10.]
                .map(f32::to_le_bytes)
                .as_flattened()
        );
        assert_eq!(
            call!(analyzer, 13, &[4, 0, out]),
            Err(Error::INVALID_ARGUMENT)
        );
        let map = h.store(128, &[0, 0, 0, 0, 2, 0]);
        let props = h.store(144, &[16, 0, 96, 0, 16, 0]);
        let adv = h.store(160, [5., 0., 7.].map(f32::to_le_bytes).as_flattened());
        let offsets = h.store(192, &[0; 24]);
        let mut args = [
            b(1.),
            b(2.),
            b(0.),
            3,
            3,
            map,
            adv,
            offsets,
            props,
            adv,
            offsets,
        ];
        call!(analyzer, 10, &args).unwrap();
        assert_eq!(
            memory::read::<12>(&h, adv).unwrap(),
            [8., 0., 10.].map(f32::to_le_bytes).as_flattened()
        );
        assert_eq!(
            memory::read::<24>(&h, offsets).unwrap(),
            [1., 0., -2., 0., 1., 0.]
                .map(f32::to_le_bytes)
                .as_flattened()
        );
        args[10] = adv + 4;
        assert_eq!(call!(analyzer, 10, &args), Err(Error::INVALID_ARGUMENT));
        assert_eq!(
            memory::read::<12>(&h, adv).unwrap(),
            [8., 0., 10.].map(f32::to_le_bytes).as_flattened()
        );
    }
}

#[test]
fn analyzer_callbacks_join_fragmented_utf16_and_propagate_the_first_sink_error() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, f) = writing(width);
        let out = h.base + 48;
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut Backend, $o, $s, $a))
            };
        }
        call!(f, 21, &[out]).unwrap();
        let analyzer = memory::pointer(&h, out).unwrap();
        for slot in [3, 4, 5, 6, 12] {
            assert_eq!(
                call!(analyzer, slot, &[64, 5, 4, 73]),
                Err(Error::UNSUPPORTED)
            );
            assert!(h.analysis_ranges.is_empty());
            call!(analyzer, slot, &[64, 5, 4, 71]).unwrap();
            let events = std::mem::take(&mut h.analysis_ranges);
            match slot {
                3 => assert_eq!(events, [(5..8, 0), (8..9, 1)]),
                4 => assert_eq!(events, [(5..9, 0)]),
                5 => assert_eq!(events, [(5..7, 5), (7..9, 5)]),
                6 => assert_eq!(events, [(5..9, 6)]),
                12 => assert_eq!(events, [(5..6, 1), (6..8, 0), (8..9, 1)]),
                _ => unreachable!(),
            }
        }
        h.substitution = Some(h.interface(analyzer).unwrap());
        assert_eq!(call!(analyzer, 5, &[57, 5, 3, 71]), Err(NO_INTERFACE));
        assert!(h.analysis_ranges.is_empty());
        let locale = wide(&mut h, 128, "ar");
        call!(f, 22, &[3, locale, 1, out]).unwrap();
        let object = memory::pointer(&h, out).unwrap();
        h.substitution = Some(h.interface(object).unwrap());
        call!(analyzer, 5, &[57, 5, 3, 71]).unwrap();
        assert_eq!(std::mem::take(&mut h.analysis_ranges), [(5..8, 5)]);
        assert_eq!(call!(object, 2, &[]), Ok(0));
        assert_eq!(call!(analyzer, 5, &[57, 5, 3, 71]), Err(POINTER));
        assert!(h.analysis_ranges.is_empty());
    }
}

#[test]
fn number_substitution_survives_release_between_shaping_and_placement() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, factory) = writing(width);
        let out = h.base + 32;
        let face = crate::directwrite::FontFace::from_bytes(font_test_data::AHEM, 0).unwrap();
        let expected = face.glyph_index('۲');
        assert_ne!(expected, face.glyph_index('2'));
        p.output(
            &mut h,
            out,
            Object::Canvas(Rc::new(super::super::canvas::Canvas::Face(face))),
            Interface::WriteFontFace2,
        )
        .unwrap();
        let face = memory::pointer(&h, out).unwrap();
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut Backend, $o, $s, $a))
            };
        }
        call!(factory, 21, &[out]).unwrap();
        let analyzer = memory::pointer(&h, out).unwrap();
        let locale = wide(&mut h, 128, "fa-IR");
        call!(factory, 22, &[3, locale, 1, out]).unwrap();
        let subst = memory::pointer(&h, out).unwrap();
        let text = wide(&mut h, 160, "2");
        let script = h.base + 184;
        let map = h.base + 200;
        let props = map + 8;
        let ids = props + 8;
        let flags = ids + 8;
        let advances = flags + 8;
        let offsets = advances + 8;
        call!(
            analyzer,
            7,
            &[
                text, 1, face, 0, 0, script, locale, subst, 0, 0, 0, 1, map, props, ids, flags, out
            ]
        )
        .unwrap();
        assert_eq!(u16::from_le_bytes(memory::read(&h, ids).unwrap()), expected);
        assert_eq!(call!(subst, 2, &[]), Ok(0));
        let args = [
            text,
            map,
            props,
            1,
            ids,
            flags,
            1,
            face,
            u64::from(16f32.to_bits()),
            0,
            0,
            script,
            locale,
            0,
            0,
            0,
            advances,
            offsets,
        ];
        call!(analyzer, 8, &args).unwrap();
        let saved = memory::read::<4>(&h, advances).unwrap();
        h.store(208, &[0xff, 0xff]);
        assert_eq!(call!(analyzer, 8, &args), Err(Error::INVALID_ARGUMENT));
        assert_eq!(memory::read::<4>(&h, advances).unwrap(), saved);
    }
}

#[test]
fn line_spacing_controls_each_line_and_failed_reflow_preserves_the_layout() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, f) = writing(width);
        let out = h.base + 64;
        let lines = h.base + 352;
        let name = wide(&mut h, 128, "Sample");
        let locale = wide(&mut h, 160, "en-US");
        let text = wide(&mut h, 192, "H\nH");
        let bits = |x: f32| u64::from(x.to_bits());
        let read = |h: &Guest, address| f32::from_le_bytes(memory::read(h, address).unwrap());
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut Backend, $o, $s, $a))
            };
        }
        call!(f, 15, &[name, 0, 400, 0, 5, bits(12.), locale, out]).unwrap();
        let format = memory::pointer(&h, out).unwrap();
        call!(format, 5, &[2]).unwrap();
        call!(format, 10, &[1, bits(30.), bits(19.)]).unwrap();
        call!(f, 18, &[text, 3, format, bits(120.), bits(200.), out]).unwrap();
        let layout = memory::pointer(&h, out).unwrap();
        assert_eq!(call!(layout, 13, &[]), Ok(2));
        call!(layout, 59, &[lines, 2, out]).unwrap();
        for line in [lines, lines + 24] {
            assert_eq!(read(&h, line + 12), 30.);
            assert_eq!(read(&h, line + 16), 19.);
        }
        call!(layout, 60, &[out]).unwrap();
        assert_eq!(read(&h, out + 16), 60.);
        call!(layout, 65, &[2, 0, out, out + 4, out + 8]).unwrap();
        assert_eq!(read(&h, out + 4), 30.);
        assert_eq!(read(&h, out + 8 + 20), 30.);
        call!(layout, 10, &[0, 0, 0]).unwrap();
        call!(layout, 59, &[lines, 2, out]).unwrap();
        let (height, baseline) = (read(&h, lines + 12), read(&h, lines + 16));
        call!(layout, 10, &[2, bits(2.), bits(0.5)]).unwrap();
        assert_eq!(
            call!(layout, 10, &[2, bits(f32::MAX), bits(1.)]),
            Err(Error::INVALID_ARGUMENT)
        );
        call!(layout, 59, &[lines, 2, out]).unwrap();
        assert_eq!(read(&h, lines + 12), height * 2.);
        assert_eq!(read(&h, lines + 16), baseline * 0.5);
        call!(layout, 18, &[out, out + 4, out + 8]).unwrap();
        let expected = [2u32, 2f32.to_bits(), 0.5f32.to_bits()].map(u32::to_le_bytes);
        assert_eq!(
            call!(format, 18, &[out, out + 4, out + 4]),
            Err(Error::INVALID_ARGUMENT)
        );
        assert_eq!(
            memory::read::<12>(&h, out).unwrap(),
            expected.as_flattened()
        );

        let options =
            [2u32, 2f32.to_bits(), 1f32.to_bits(), 0.25f32.to_bits(), 2].map(u32::to_le_bytes);
        let spacing = h.store(248, options.as_flattened());
        call!(format, 36, &[spacing]).unwrap();
        call!(format, 37, &[out]).unwrap();
        assert_eq!(memory::read::<20>(&h, out).unwrap(), options.as_flattened());
        call!(layout, 81, &[spacing]).unwrap();
        call!(layout, 80, &[]).unwrap();
        h.store(260, &1.5f32.to_le_bytes());
        assert_eq!(call!(layout, 81, &[spacing]), Err(Error::INVALID_ARGUMENT));
        call!(layout, 82, &[out]).unwrap();
        assert_eq!(memory::read::<20>(&h, out).unwrap(), options.as_flattened());
        let before = memory::read::<64>(&h, lines).unwrap();
        assert_eq!(
            call!(layout, 83, &[lines, 1, out]),
            Err(dw::Error::INSUFFICIENT_BUFFER.into())
        );
        assert_eq!(u32::from_le_bytes(memory::read(&h, out).unwrap()), 2);
        assert_eq!(memory::read::<64>(&h, lines).unwrap(), before);
        call!(layout, 83, &[lines, 2, out]).unwrap();
        for line in [lines, lines + 32] {
            assert_eq!(read(&h, line + 12), height * 2.);
            assert!((read(&h, line + 16) - (baseline + height * 0.25)).abs() < 1e-5);
            assert!((read(&h, line + 24) - height * 0.25).abs() < 1e-5);
            assert!((read(&h, line + 28) - height * 0.75).abs() < 1e-5);
        }
        call!(layout, 10, &[0, 0, 0]).unwrap();
        call!(layout, 82, &[out]).unwrap();
        assert_eq!(memory::read::<20>(&h, out).unwrap(), [0; 20]);
    }
}

#[test]
fn font_tables_share_read_only_bytes_but_expire_individual_cookies_with_the_exact_face() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, _) = writing(width);
        let face = crate::directwrite::FontFace::from_bytes(font_test_data::AHEM, 0).unwrap();
        let bytes = face.table(*b"head").unwrap();
        let out = h.base + 32;
        let [first, second] = [0, 1].map(|_| {
            p.output(
                &mut h,
                out,
                Object::Canvas(Rc::new(super::super::canvas::Canvas::Face(face.clone()))),
                Interface::WriteFontFace2,
            )
            .unwrap();
            memory::pointer(&h, out).unwrap()
        });
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut Backend, $o, $s, $a))
            };
        }
        let tag = u64::from(u32::from_le_bytes(*b"head"));
        let args = [tag, out, out + 8, out + 16, out + 24];
        let read = |h: &Guest, offset| u32::from_le_bytes(memory::read(h, out + offset).unwrap());
        let saved = memory::read::<28>(&h, out).unwrap();
        assert_eq!(
            call!(first, 12, &[tag, out, out + 8, out + 16, out + 8]),
            Err(Error::INVALID_ARGUMENT)
        );
        assert_eq!(memory::read::<28>(&h, out).unwrap(), saved);
        assert!(!h.mapped);
        call!(first, 12, &args).unwrap();
        let data = memory::pointer(&h, out).unwrap();
        let one = memory::pointer(&h, out + 16).unwrap();
        assert!(h.mapped);
        assert_ne!(one, 0);
        assert_eq!(read(&h, 24), 1);
        assert_eq!(
            memory::read_vec(&h, data, read(&h, 8) as usize).unwrap(),
            bytes.as_ref()
        );
        call!(first, 12, &args).unwrap();
        assert_eq!(memory::pointer(&h, out).unwrap(), data);
        let two = memory::pointer(&h, out + 16).unwrap();
        assert_ne!(one, two);
        p.refresh_system_fonts(Default::default());
        call!(second, 13, &[two]).unwrap();
        call!(first, 13, &[one]).unwrap();
        call!(first, 13, &[one]).unwrap();
        assert!(h.mapped);
        call!(first, 13, &[two]).unwrap();
        assert!(!h.mapped);
        call!(first, 12, &[0, out, out + 8, out + 16, out + 24]).unwrap();
        assert_eq!(memory::pointer(&h, out).unwrap(), 0);
        assert_eq!(read(&h, 8), 0);
        assert_eq!(memory::pointer(&h, out + 16).unwrap(), 0);
        assert_eq!(read(&h, 24), 0);
        assert!(!h.mapped);
        call!(first, 12, &args).unwrap();
        call!(first, 13, &[two]).unwrap();
        assert!(h.mapped);
        assert_eq!(call!(first, 2, &[]), Ok(0));
        assert!(!h.mapped);
        call!(second, 12, &args).unwrap();
        assert!(h.mapped);
        p.retire(&mut h);
        assert!(!h.mapped);
    }
}

#[test]
fn analyzer_reads_script_metadata_and_keeps_complex_glyph_outputs_untouched() {
    use icu_properties::{PropertyParser, props::Script};
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, f) = writing(width);
        let out = h.base + 64;
        let face = crate::directwrite::FontFace::from_bytes(font_test_data::AHEM, 0).unwrap();
        let em = u32::from(face.metrics().units_per_em);
        p.output(
            &mut h,
            out,
            Object::Canvas(Rc::new(super::super::canvas::Canvas::Face(face))),
            Interface::WriteFontFace2,
        )
        .unwrap();
        let face = memory::pointer(&h, out).unwrap();
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut Backend, $o, $s, $a))
            };
        }
        call!(f, 21, &[out]).unwrap();
        let analyzer = memory::pointer(&h, out).unwrap();
        let code =
            |tag: &str| u64::from(PropertyParser::<Script>::new().get_strict_u16(tag).unwrap());
        let read = |h: &Guest, offset| u32::from_le_bytes(memory::read(h, out + offset).unwrap());
        call!(analyzer, 14, &[code("Arab"), out]).unwrap();
        assert_eq!(memory::read::<4>(&h, out).unwrap(), *b"Arab");
        assert_eq!((read(&h, 4), read(&h, 12), read(&h, 16)), (160, 0x640, 98));
        assert_eq!(
            call!(analyzer, 14, &[0xffff, out]),
            Err(Error::INVALID_ARGUMENT)
        );
        assert_eq!(memory::read::<4>(&h, out).unwrap(), *b"Zzzz");
        call!(
            analyzer,
            11,
            &[face, 2, 1, 1, code("Hani"), 0, out, out + 4]
        )
        .unwrap();
        assert_eq!((read(&h, 0), read(&h, 4)), (em / 2, 0));
        let text = wide(&mut h, 192, "Ab🙂");
        call!(analyzer, 15, &[text, 4, face, out, out + 4, out + 8]).unwrap();
        assert_eq!((read(&h, 0), read(&h, 4)), (1, 2));
        let saved = read(&h, 8);
        assert_ne!(saved, 0);
        call!(analyzer, 15, &[text + 4, 2, face, out, out + 4, out + 8]).unwrap();
        assert_eq!((read(&h, 0), read(&h, 4), read(&h, 8)), (0, 2, saved));
        assert_eq!(
            call!(analyzer, 15, &[text, 4, face, out, out + 4, out]),
            Err(Error::INVALID_ARGUMENT)
        );
        assert_eq!((read(&h, 0), read(&h, 4)), (0, 2));
    }
}

// Give a test font two ordinary, equal-width outlines at beh and tatweel.
// This keeps shaping, cmap lookup and advance calculation on the real path.
fn joined_font() -> crate::directwrite::FontFace {
    use crate::directwrite::FontFace;
    let source = FontFace::from_bytes(font_test_data::AHEM, 0).unwrap();
    let mut data = font_test_data::AHEM.to_vec();
    let offset = data.len() as u32;
    let record = data[12..]
        .chunks_exact_mut(16)
        .find(|r| &r[..4] == b"cmap")
        .unwrap();
    record[8..12].copy_from_slice(&offset.to_be_bytes());
    record[12..].copy_from_slice(&52u32.to_be_bytes());
    data.extend([0u16, 1, 3, 10].into_iter().flat_map(u16::to_be_bytes));
    data.extend(
        [
            12u32,
            12 << 16,
            40,
            0,
            2,
            0x628,
            0x628,
            source.glyph_index('A').into(),
            0x640,
            0x640,
            source.glyph_index('B').into(),
        ]
        .into_iter()
        .flat_map(u32::to_be_bytes),
    );
    FontFace::from_bytes(data, 0).unwrap()
}

#[test]
fn justified_glyphs_insert_tatweel_adjust_clusters_and_preserve_aliased_inputs() {
    use icu_properties::{PropertyParser, props::Script};
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, f) = writing(width);
        let out = h.base + 32;
        let font = joined_font();
        let beh = font.glyph_index('ب');
        let tatweel = font.glyph_index('ـ');
        assert_ne!(beh, tatweel);
        p.output(
            &mut h,
            out,
            Object::Canvas(Rc::new(super::super::canvas::Canvas::Face(font))),
            Interface::WriteFontFace2,
        )
        .unwrap();
        let face = memory::pointer(&h, out).unwrap();
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut Backend, $o, $s, $a))
            };
        }
        call!(f, 21, &[out]).unwrap();
        let analyzer = memory::pointer(&h, out).unwrap();
        let script = u64::from(
            PropertyParser::<Script>::new()
                .get_strict_u16("Arab")
                .unwrap(),
        );
        let text = wide(&mut h, 96, "بب");
        let map = h.store(112, &[0, 0, 1, 0]);
        let bits = h.store(120, &[24, 0, 16, 0]);
        let ids = h.store(128, [beh, beh].map(u16::to_le_bytes).as_flattened());
        let old = h.store(144, [10., 10.].map(f32::to_le_bytes).as_flattened());
        let adv = h.store(160, [10., 10.].map(f32::to_le_bytes).as_flattened());
        let off = h.base + 192;
        let ops = h.base + 240;
        let changed = h.base + 304;
        let em = u64::from(10f32.to_bits());
        let value = |h: &Guest, a| f32::from_le_bytes(memory::read(h, a).unwrap());
        call!(
            analyzer,
            16,
            &[face, em, script, 2, 2, text, map, bits, ops]
        )
        .unwrap();
        assert_eq!(value(&h, ops), 10.);
        assert_eq!(value(&h, ops + 16), 0.);
        call!(
            analyzer,
            17,
            &[30f32.to_bits().into(), 2, ops, adv, off, adv, off]
        )
        .unwrap();
        assert_eq!((value(&h, adv), value(&h, adv + 4)), (20., 10.));
        let mut args = [
            face, em, script, 2, 2, 2, map, ids, old, adv, off, bits, out, changed, ids, adv, off,
        ];
        let previous = memory::read::<40>(&h, ids).unwrap();
        assert_eq!(
            call!(analyzer, 18, &args),
            Err(crate::directwrite::Error::INSUFFICIENT_BUFFER.into())
        );
        assert_eq!(u32::from_le_bytes(memory::read(&h, out).unwrap()), 3);
        assert_eq!(memory::read::<40>(&h, ids).unwrap(), previous);
        args[5] = 3;
        call!(analyzer, 18, &args).unwrap();
        assert_eq!(memory::read::<4>(&h, changed).unwrap(), [0, 0, 2, 0]);
        assert_eq!(
            memory::read::<6>(&h, ids).unwrap(),
            [beh, tatweel, beh].map(u16::to_le_bytes).as_flattened()
        );
        assert_eq!(
            memory::read::<12>(&h, adv).unwrap(),
            [10., 10., 10.].map(f32::to_le_bytes).as_flattened()
        );
    }
}

#[test]
fn extended_face_metrics_match_font_records_and_gdi_advances_for_both_axes() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, f) = writing(width);
        let out = h.base + 64;
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut Backend, $o, $s, $a))
            };
        }
        call!(f, 3, &[out, 0]).unwrap();
        let c = memory::pointer(&h, out).unwrap();
        call!(c, 4, &[0, out]).unwrap();
        let family = memory::pointer(&h, out).unwrap();
        call!(family, 5, &[0, out]).unwrap();
        let font = memory::pointer(&h, out).unwrap();
        call!(font, 13, &[out]).unwrap();
        let face = memory::pointer(&h, out).unwrap();
        let source =
            crate::directwrite::FontFace::from_bytes(font_test_data::NOTOSERIF_AUTOHINT_SHAPING, 0)
                .unwrap();
        call!(font, 15, &[out]).unwrap();
        let os = source.table(*b"OS/2").unwrap();
        assert_eq!(memory::read::<10>(&h, out).unwrap(), os.as_ref()[32..42]);
        call!(font, 14, &[out]).unwrap();
        let full = memory::read::<48>(&h, out).unwrap();
        call!(face, 18, &[out + 64]).unwrap();
        assert_eq!(memory::read::<48>(&h, out + 64).unwrap(), full);
        let size = i16::from_be_bytes(os.as_ref()[10..12].try_into().unwrap());
        assert_eq!(i16::from_le_bytes(full[32..34].try_into().unwrap()), size);
        call!(face, 20, &[out]).unwrap();
        let hhea = source.table(*b"hhea").unwrap();
        let caret = hhea.as_ref()[18..24]
            .chunks_exact(2)
            .flat_map(|b| [b[1], b[0]])
            .collect::<Vec<_>>();
        assert_eq!(memory::read::<6>(&h, out).unwrap().as_slice(), caret);
        let ids = h.store(224, &source.glyph_index('H').to_le_bytes());
        let (em, scale) = (u64::from(15f32.to_bits()), u64::from(1.25f32.to_bits()));
        for (metrics, advances) in [(10, 23), (17, 24)] {
            if metrics == 10 {
                call!(face, metrics, &[ids, 1, out, 0]).unwrap();
            } else {
                call!(face, metrics, &[em, scale, 0, 1, ids, 1, out, 0]).unwrap();
            }
            let m = memory::read::<28>(&h, out).unwrap();
            for axis in [0, 1] {
                if advances == 23 {
                    call!(face, advances, &[1, ids, out, axis]).unwrap();
                } else {
                    call!(face, advances, &[em, scale, 0, 1, axis, 1, ids, out]).unwrap();
                }
                assert_eq!(
                    u32::from_le_bytes(memory::read(&h, out).unwrap()),
                    memory::at_u32(&m, if axis == 0 { 4 } else { 16 })
                );
            }
        }
        let before = memory::read::<28>(&h, out).unwrap();
        h.store(224, &u16::MAX.to_le_bytes());
        assert_eq!(
            call!(face, 10, &[ids, 1, out, 0]),
            Err(Error::INVALID_ARGUMENT)
        );
        assert_eq!(memory::read::<28>(&h, out).unwrap(), before);
    }
}

#[test]
fn font_face_type_preserves_collection_membership_even_for_index_zero() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, _) = writing(width);
        let out = h.base + 64;
        for (source, index, expected) in [
            (font_test_data::ttc::TTC, 0, 2),
            (font_test_data::ttc::TTC, 1, 2),
            (font_test_data::AHEM, 0, 1),
        ] {
            let face = crate::directwrite::FontFace::from_bytes(source, index).unwrap();
            p.output(
                &mut h,
                out,
                Object::Canvas(Rc::new(super::super::canvas::Canvas::Face(face))),
                Interface::WriteFontFace2,
            )
            .unwrap();
            let ptr = memory::pointer(&h, out).unwrap();
            assert_eq!(
                ready(p.invoke(&mut h, &mut Backend, ptr, 3, &[])),
                Ok(expected)
            );
            assert_eq!(
                ready(p.invoke(&mut h, &mut Backend, ptr, 5, &[])),
                Ok(index.into())
            );
        }
    }
}

#[test]
fn localized_font_records_survive_refresh_and_report_missing_names_atomically() {
    use crate::directwrite::{Font, FontCollection, FontFace};
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, f) = writing(width);
        let face = FontFace::from_bytes(font_test_data::AHEM, 0).unwrap();
        p.refresh_system_fonts(
            FontCollection::new(vec![Font::new("Renamed", face).unwrap()]).unwrap(),
        );
        let out = h.base + 64;
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut Backend, $o, $s, $a))
            };
        }
        call!(f, 3, &[out, 0]).unwrap();
        let collection = memory::pointer(&h, out).unwrap();
        call!(collection, 4, &[0, out]).unwrap();
        let family = memory::pointer(&h, out).unwrap();
        call!(family, 8, &[400, 5, 0, out]).unwrap();
        let list = memory::pointer(&h, out).unwrap();
        p.refresh_system_fonts(Default::default());
        call!(list, 5, &[0, out]).unwrap();
        let font = memory::pointer(&h, out).unwrap();
        call!(font, 8, &[out]).unwrap();
        let names = memory::pointer(&h, out).unwrap();
        call!(names, 8, &[0, out, 8]).unwrap();
        let regular = wide(&mut h, 160, "Regular");
        assert_eq!(
            memory::read::<16>(&h, out).unwrap(),
            memory::read::<16>(&h, regular).unwrap()
        );
        assert_eq!(
            call!(font, 9, &[11, out, out]),
            Err(Error::INVALID_ARGUMENT)
        );
        call!(font, 9, &[11, out, out + 8]).unwrap();
        let names = memory::pointer(&h, out).unwrap();
        assert_eq!(u32::from_le_bytes(memory::read(&h, out + 8).unwrap()), 1);
        call!(names, 8, &[0, out, 5]).unwrap();
        let source = wide(&mut h, 160, "Ahem");
        assert_eq!(
            memory::read::<10>(&h, out).unwrap(),
            memory::read::<10>(&h, source).unwrap()
        );
        call!(font, 9, &[15, out, out + 8]).unwrap();
        assert_eq!(memory::pointer(&h, out).unwrap(), 0);
        assert_eq!(u32::from_le_bytes(memory::read(&h, out + 8).unwrap()), 0);
    }
}

#[test]
fn ellipsis_is_an_independent_inline_object_with_validated_draw_callback() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, f) = writing(width);
        let out = h.base + 64;
        let name = wide(&mut h, 128, "Sample");
        let locale = wide(&mut h, 160, "en-US");
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut Backend, $o, $s, $a))
            };
        }
        call!(
            f,
            15,
            &[name, 0, 400, 0, 5, 16f32.to_bits().into(), locale, out]
        )
        .unwrap();
        let format = memory::pointer(&h, out).unwrap();
        call!(f, 20, &[format, out]).unwrap();
        let sign = memory::pointer(&h, out).unwrap();
        call!(format, 2, &[]).unwrap();
        p.refresh_system_fonts(Default::default());
        call!(sign, 4, &[out]).unwrap();
        let metrics = memory::read::<16>(&h, out).unwrap();
        let [w, height, baseline] = [0, 4, 8].map(|i| f32::from_bits(memory::at_u32(&metrics, i)));
        assert!(w > 0. && baseline > 0. && height >= baseline);
        call!(sign, 5, &[out]).unwrap();
        call!(sign, 6, &[out, out + 4]).unwrap();
        assert_eq!(memory::read::<8>(&h, out).unwrap(), [0; 8]);
        assert_eq!(call!(sign, 3, &[0, 0, 0, 0, 0, 0, 0]), Err(POINTER));
        call!(sign, 3, &[19, 53, 0, 0, 0, 0, 0]).unwrap();
        assert_eq!(h.text_runs, [(19, vec![0x2026])]);
    }
}

#[test]
fn trimming_effects_and_inline_callbacks_are_pinned_only_while_attached() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, f) = writing(width);
        let out = h.base + 64;
        let name = wide(&mut h, 128, "Sample");
        let locale = wide(&mut h, 160, "en-US");
        let text = wide(&mut h, 196, "HHHHHHHHHHHH/H");
        let bits = |v: f32| u64::from(v.to_bits());
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut Backend, $o, $s, $a))
            };
        }
        call!(f, 15, &[name, 0, 400, 0, 5, bits(16.), locale, out]).unwrap();
        let format = memory::pointer(&h, out).unwrap();
        call!(f, 20, &[format, out]).unwrap();
        let sign = memory::pointer(&h, out).unwrap();
        call!(format, 5, &[1]).unwrap();
        let trim = h.store(240, [1u32, 47, 1].map(u32::to_le_bytes).as_flattened());
        call!(format, 9, &[trim, sign]).unwrap();
        assert_eq!(call!(format, 9, &[trim, format]), Err(NO_INTERFACE));
        assert_eq!(call!(sign, 2, &[]), Ok(1));
        call!(f, 18, &[text, 14, format, bits(74.), bits(64.), out]).unwrap();
        let layout = memory::pointer(&h, out).unwrap();
        assert_eq!(call!(format, 2, &[]), Ok(0));
        assert_eq!(call!(layout, 17, &[out, out]), Err(Error::INVALID_ARGUMENT));
        call!(layout, 17, &[out, out + 16]).unwrap();
        assert_eq!(
            memory::read::<12>(&h, out).unwrap(),
            memory::read::<12>(&h, trim).unwrap()
        );
        assert_eq!(memory::pointer(&h, out + 16).unwrap(), sign);
        assert_eq!(call!(sign, 2, &[]), Ok(1));
        call!(layout, 58, &[0, 53, 0, 0]).unwrap();
        assert_eq!(h.text_inline, [(sign, None)]);
        let none = h.store(256, &[0; 12]);
        call!(layout, 9, &[none, 0]).unwrap();
        assert_eq!(call!(sign, 4, &[out]), Err(POINTER));
        let external = h.base + 740;
        let span = 1 | 3u64 << 32;
        assert_eq!(
            call!(layout, 39, &[external, 99 | 2u64 << 32]),
            Err(Error::INVALID_ARGUMENT)
        );
        assert_eq!(h.text_refs.get(), 0);
        call!(layout, 39, &[external, span]).unwrap();
        call!(layout, 38, &[f, span]).unwrap();
        assert_eq!(call!(f, 2, &[]), Ok(1));
        assert_eq!(h.text_refs.get(), 1);
        call!(layout, 54, &[2, out, out + 8]).unwrap();
        assert_eq!(memory::pointer(&h, out).unwrap(), external);
        assert_eq!(u64::from_le_bytes(memory::read(&h, out + 8).unwrap()), span);
        assert_eq!(h.text_refs.get(), 2);
        h.text_refs.set(1);
        call!(layout, 53, &[2, out, 0]).unwrap();
        assert_eq!(memory::pointer(&h, out).unwrap(), f);
        assert_eq!(call!(f, 2, &[]), Ok(1));
        call!(layout, 36, &[1, 2 | 1u64 << 32]).unwrap();
        call!(layout, 58, &[0, 53, 0, 0]).unwrap();
        assert_eq!(h.text_inline, [(sign, None), (external, Some(f))]);
        call!(layout, 39, &[0, span]).unwrap();
        assert_eq!(h.text_refs.get(), 0);
        assert_eq!(call!(layout, 2, &[]), Ok(0));
        assert_eq!(call!(f, 3, &[out, 0]), Err(POINTER));
    }
}

#[test]
fn stroke_properties_round_trip_and_fixed_nibs_ignore_geometry_scale() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        let mut p = Process::new(factory());
        let out = h.base + 64;
        let iid = h.store(96, &Interface::D2dFactory1.iid());
        let call = frame(&mut h, 512, &[0, iid, 0, out], None);
        ready(p.invoke_export(&mut h, &mut Backend, Export::D2D1CreateFactory, call)).unwrap();
        let factory = memory::pointer(&h, out).unwrap();
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut Backend, $o, $s, $a))
            };
        }
        let desc = h.store(
            144,
            [1u32, 2, 0, 0, 4f32.to_bits(), 5, 1f32.to_bits(), 1]
                .map(u32::to_le_bytes)
                .as_flattened(),
        );
        let dashes = h.store(192, [2f32, 3.].map(f32::to_le_bytes).as_flattened());
        call!(factory, 11, &[desc, dashes, 2, out]).unwrap();
        let custom = memory::pointer(&h, out).unwrap();
        assert_eq!(call!(custom, 4, &[]), Ok(1));
        assert_eq!(call!(custom, 5, &[]), Ok(2));
        assert_eq!(call!(custom, 11, &[]), Ok(2));
        call!(custom, 12, &[out, 3]).unwrap();
        assert_eq!(
            memory::read::<12>(&h, out).unwrap(),
            [2f32, 3., 0.].map(f32::to_le_bytes).as_flattened()
        );
        h.store(164, &0u32.to_le_bytes());
        call!(factory, 18, &[desc, 0, 0, out]).unwrap();
        let fixed = memory::pointer(&h, out).unwrap();
        assert_eq!(call!(fixed, 13, &[]), Ok(1));
        let rect = h.store(200, [2f32, 2., 6., 6.].map(f32::to_le_bytes).as_flattened());
        call!(factory, 5, &[rect, out]).unwrap();
        let shape = memory::pointer(&h, out).unwrap();
        let scale = h.store(
            232,
            [3f32, 0., 0., 3., 0., 0.]
                .map(f32::to_le_bytes)
                .as_flattened(),
        );
        call!(
            shape,
            5,
            &[
                2f32.to_bits().into(),
                fixed,
                scale,
                0.25f32.to_bits().into(),
                out
            ]
        )
        .unwrap();
        assert_eq!(
            memory::read::<16>(&h, out).unwrap(),
            [5f32, 5., 19., 19.].map(f32::to_le_bytes).as_flattened()
        );
    }
}

#[test]
fn gradient_brush_properties_round_trip_and_republish_the_same_stops() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        let mut gpu = OverlayBackend::default();
        let factory = factory();
        let mut p = Process::new(factory.clone());
        let out = h.base + 64;
        let device = Device::new(factory.enum_adapter(0).unwrap(), &gpu);
        p.output(&mut h, out, Object::Device(device), Interface::DxgiDevice)
            .unwrap();
        let dxgi = memory::pointer(&h, out).unwrap();
        let create = frame(&mut h, 512, &[dxgi, 0, out], None);
        ready(p.invoke_export(&mut h, &mut gpu, Export::D2D1CreateDevice, create)).unwrap();
        let device = memory::pointer(&h, out).unwrap();
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut gpu, $o, $s, $a))
            };
        }
        call!(device, 4, &[0, out]).unwrap();
        let ctx = memory::pointer(&h, out).unwrap();
        let data = h.store(
            192,
            [0f32, 0., 0., 0., 1., 1., 1., 1., 1., 1.]
                .map(f32::to_le_bytes)
                .as_flattened(),
        );
        call!(ctx, 9, &[data, 2, 1, 2, out]).unwrap();
        let stops = memory::pointer(&h, out).unwrap();
        assert_eq!(call!(stops, 4, &[]), Ok(2));
        assert_eq!(call!(stops, 6, &[]), Ok(1));
        assert_eq!(call!(stops, 7, &[]), Ok(2));
        call!(stops, 5, &[out, 2]).unwrap();
        assert_eq!(
            memory::read::<40>(&h, out).unwrap(),
            memory::read::<40>(&h, data).unwrap()
        );
        let points = h.store(240, [0f32, 0., 8., 0.].map(f32::to_le_bytes).as_flattened());
        call!(ctx, 10, &[points, 0, stops, out]).unwrap();
        let brush = memory::pointer(&h, out).unwrap();
        call!(brush, 12, &[out]).unwrap();
        assert_eq!(memory::pointer(&h, out).unwrap(), stops);
        let end = u64::from(16f32.to_bits()) | (u64::from(9f32.to_bits()) << 32);
        call!(brush, 9, &[end]).unwrap();
        call!(brush, 11, &[out]).unwrap();
        assert_eq!(u64::from_le_bytes(memory::read(&h, out).unwrap()), end);
        let props = h.store(
            256,
            [3f32, 4., -2., 1., 8., 7.]
                .map(f32::to_le_bytes)
                .as_flattened(),
        );
        call!(ctx, 11, &[props, 0, stops, out]).unwrap();
        let radial = memory::pointer(&h, out).unwrap();
        for i in 0..2 {
            call!(radial, 12 + i, &[out]).unwrap();
            assert_eq!(
                memory::read::<8>(&h, out).unwrap(),
                memory::read::<8>(&h, props + 8 * u64::from(i)).unwrap()
            );
            let point = end + u64::from(i);
            call!(radial, 8 + i, &[point]).unwrap();
            call!(radial, 12 + i, &[out]).unwrap();
            assert_eq!(u64::from_le_bytes(memory::read(&h, out).unwrap()), point);
            assert_eq!(
                call!(radial, 14 + i, &[]),
                Ok((8. - i as f32).to_bits().into())
            );
            let radius = (5.25 + i as f32).to_bits().into();
            call!(radial, 10 + i, &[radius]).unwrap();
            assert_eq!(call!(radial, 14 + i, &[]), Ok(radius));
        }
        call!(radial, 16, &[out]).unwrap();
        assert_eq!(memory::pointer(&h, out).unwrap(), stops);
        h.store(272, &(-1f32).to_le_bytes());
        assert_eq!(
            call!(ctx, 11, &[props, 0, stops, out]),
            Err(Error::INVALID_ARGUMENT)
        );
        assert_eq!(
            call!(ctx, 9, &[data, 2, 2, 2, out]),
            Err(Error::INVALID_ARGUMENT)
        );
    }
}

pub(super) struct Sink<'a>(pub(super) &'a mut Vec<&'static str>, pub(super) bool);
impl crate::direct2d::CommandSink for Sink<'_> {
    fn begin_draw(&mut self) -> crate::direct2d::Result<()> {
        self.0.push("begin");
        Ok(())
    }
    fn command(&mut self, command: &crate::direct2d::Command) -> crate::direct2d::Result<()> {
        if let crate::direct2d::Command::Fill(_, _, brush) = command {
            assert_eq!(brush.opacity(), 1.);
            self.0.push("fill");
            brush.set_opacity(0.);
            if self.1 {
                return Err(crate::direct2d::Error::INVALID_ARGUMENT);
            }
        }
        Ok(())
    }
    fn end_draw(&mut self) -> crate::direct2d::Result<()> {
        self.0.push("end");
        Ok(())
    }
}

fn drawable(width: PointerWidth) -> (Guest, Process, OverlayBackend, u64, u64) {
    drawable_profile(width, true, false)
}

fn drawable_profile(
    width: PointerWidth,
    images: bool,
    svg: bool,
) -> (Guest, Process, OverlayBackend, u64, u64) {
    let mut h = Guest::new(width);
    h.image_services = images;
    h.svg_stream = svg.then(Vec::new);
    let mut gpu = OverlayBackend::default();
    let factory = factory();
    let mut p = Process::new(factory.clone());
    let out = h.base + 64;
    let device = Device::new(factory.enum_adapter(0).unwrap(), &gpu);
    p.output(&mut h, out, Object::Device(device), Interface::DxgiDevice)
        .unwrap();
    let dxgi = memory::pointer(&h, out).unwrap();
    let create = frame(&mut h, 512, &[dxgi, 0, out], None);
    ready(p.invoke_export(&mut h, &mut gpu, Export::D2D1CreateDevice, create)).unwrap();
    let device = memory::pointer(&h, out).unwrap();
    macro_rules! call {
        ($o:expr,$s:expr,$a:expr) => {
            ready(p.invoke(&mut h, &mut gpu, $o, $s, $a))
        };
    }
    call!(device, 4, &[0, out]).unwrap();
    let ctx = memory::pointer(&h, out).unwrap();
    let props = h.store(
        192,
        [87u32, 1, 0, 0, 1, 0, 0, 0]
            .map(u32::to_le_bytes)
            .as_flattened(),
    );
    call!(ctx, 57, &[16 | 12u64 << 32, 0, 0, props, out]).unwrap();
    let bitmap = memory::pointer(&h, out).unwrap();
    (h, p, gpu, ctx, bitmap)
}

#[test]
fn command_list_stream_is_scoped_and_replay_uses_the_frozen_brush() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, mut gpu, ctx, bitmap) = drawable(width);
        let out = h.base + 64;
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut gpu, $o, $s, $a))
            };
        }
        call!(ctx, 67, &[out]).unwrap();
        let list = memory::pointer(&h, out).unwrap();
        let wrong: Error = crate::direct2d::Error::WRONG_STATE.into();
        assert_eq!(call!(list, 4, &[19]), Err(wrong));
        assert!(h.d2d_commands.is_empty());
        call!(ctx, 74, &[list]).unwrap();
        call!(ctx, 75, &[out]).unwrap();
        assert_eq!(
            h.interface(memory::pointer(&h, out).unwrap()).unwrap().id,
            h.interface(list).unwrap().id
        );
        let color = h.store(256, [1f32, 0., 0., 1.].map(f32::to_le_bytes).as_flattened());
        let rect = h.store(288, [1f32, 1., 7., 8.].map(f32::to_le_bytes).as_flattened());
        call!(ctx, 8, &[color, 0, out]).unwrap();
        let brush = memory::pointer(&h, out).unwrap();
        call!(ctx, 48, &[]).unwrap();
        call!(ctx, 17, &[rect, brush]).unwrap();
        call!(brush, 4, &[0]).unwrap();
        call!(brush, 2, &[]).unwrap();
        call!(ctx, 74, &[bitmap]).unwrap();
        assert_eq!(call!(list, 5, &[]), Err(wrong));
        call!(ctx, 49, &[0, 0]).unwrap();
        call!(list, 5, &[]).unwrap();
        assert_eq!(call!(list, 5, &[]), Err(wrong));
        assert!(gpu.0.is_empty());
        assert_eq!(call!(list, 4, &[20]), Err(Error::INVALID_ARGUMENT));
        call!(list, 4, &[19]).unwrap();
        assert_eq!(h.d2d_commands, ["begin", "fill", "begin", "fill", "end"]);
        let offset = h.store(336, [2f32, 3.].map(f32::to_le_bytes).as_flattened());
        call!(ctx, 48, &[]).unwrap();
        call!(ctx, 83, &[list, offset, 0, 1, 0]).unwrap();
        call!(ctx, 49, &[0, 0]).unwrap();
        assert_eq!(gpu.0.len(), 1);
        assert_eq!(gpu.0[0].bounds, [3., 4., 9., 11.]);
        assert_eq!(gpu.0[0].color, [1., 0., 0., 1.]);
        call!(ctx, 48, &[]).unwrap();
        call!(ctx, 74, &[list]).unwrap();
        call!(ctx, 75, &[out]).unwrap();
        assert_eq!(
            h.interface(memory::pointer(&h, out).unwrap()).unwrap().id,
            h.interface(bitmap).unwrap().id
        );
        assert_eq!(
            call!(ctx, 49, &[0, 0]),
            Err(crate::direct2d::Error::INVALID_TARGET.into())
        );
    }
}

#[test]
fn both_layer_revisions_read_aligned_masks_and_report_deferred_errors() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, mut gpu, ctx, bitmap) = drawable(width);
        let out = h.base + 64;
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut gpu, $o, $s, $a))
            };
        }

        call!(ctx, 74, &[bitmap]).unwrap();
        call!(ctx, 13, &[0, out]).unwrap();
        let layer = memory::pointer(&h, out).unwrap();
        call!(layer, 3, &[out]).unwrap();
        let factory = memory::pointer(&h, out).unwrap();
        let rect = h.store(224, [1f32, 1., 6., 8.].map(f32::to_le_bytes).as_flattened());
        call!(factory, 5, &[rect, out]).unwrap();
        let geometry = memory::pointer(&h, out).unwrap();
        let color = h.store(
            248,
            [1f32, 1., 0., 0.5].map(f32::to_le_bytes).as_flattened(),
        );
        call!(ctx, 8, &[color, 0, out]).unwrap();
        let brush = memory::pointer(&h, out).unwrap();
        let n = memory::pointer_bytes(&h);
        let params = h.store(
            320,
            [0f32, 0., 16., 12.].map(f32::to_le_bytes).as_flattened(),
        );
        h.store(336, &geometry.to_le_bytes()[..n]);
        h.store(336 + n, &1u32.to_le_bytes());
        h.store(
            340 + n,
            [1f32, 0., 0., 1., 2., 3., 0.5]
                .map(f32::to_le_bytes)
                .as_flattened(),
        );
        h.store(368 + n, &brush.to_le_bytes()[..n]);
        h.store(368 + n * 2, &0u32.to_le_bytes());
        call!(ctx, 48, &[]).unwrap();
        for (slot, handle) in [(40, layer), (86, 0)] {
            call!(ctx, slot, &[params, handle]).unwrap();
            call!(ctx, 47, &[color]).unwrap();
            call!(ctx, 41, &[]).unwrap();
        }
        call!(ctx, 49, &[0, 0]).unwrap();
        assert_eq!(gpu.0.len(), 6);
        for q in [&gpu.0[2], &gpu.0[5]] {
            assert_eq!(q.bounds, [3., 4., 8., 11.]);
            assert_eq!(q.params[2], 65.);
            assert_eq!(q.color, [0.25; 4]);
        }
        call!(layer, 4, &[out]).unwrap();
        assert_eq!(
            memory::read::<8>(&h, out).unwrap().as_slice(),
            [5f32, 7.].map(f32::to_le_bytes).as_flattened()
        );
        call!(ctx, 48, &[]).unwrap();
        call!(ctx, 38, &[13, 17]).unwrap();
        call!(ctx, 40, &[params, layer]).unwrap();
        call!(ctx, 86, &[params, layer]).unwrap();
        call!(ctx, 38, &[1, 1]).unwrap();
        assert_eq!(
            call!(ctx, 49, &[out, out + 8]),
            Err(crate::direct2d::Error::LAYER_ALREADY_IN_USE.into())
        );
        assert_eq!(u64::from_le_bytes(memory::read(&h, out).unwrap()), 13);
        assert_eq!(u64::from_le_bytes(memory::read(&h, out + 8).unwrap()), 17);

        for (slot, flags) in [(40, 1u32), (86, 3)] {
            h.store(368 + n * 2, &flags.to_le_bytes());
            call!(ctx, 48, &[]).unwrap();
            call!(ctx, slot, &[params, layer]).unwrap();
            call!(ctx, 41, &[]).unwrap();
            call!(ctx, 49, &[0, 0]).unwrap();
            h.store(368 + n * 2, &(flags + 1).to_le_bytes());
            call!(ctx, 48, &[]).unwrap();
            call!(ctx, slot, &[params, layer]).unwrap();
            assert_eq!(call!(ctx, 49, &[0, 0]), Err(Error::INVALID_ARGUMENT));
        }
    }
}

pub(super) struct Loader;
use crate::directwrite as dw;
impl dw::FileLoader for Loader {
    fn open(&self, key: &[u8]) -> dw::Result<Rc<dyn dw::FontStream>> {
        if key != [7, 0, 8] {
            return Err(dw::Error::FILE_NOT_FOUND);
        }
        Ok(Rc::new(Loader))
    }
}
impl dw::FontStream for Loader {
    fn file_size(&self) -> dw::Result<u64> {
        Ok(font_test_data::AHEM.len() as u64)
    }
    fn revision(&self) -> dw::Result<u64> {
        Ok(8)
    }
    fn read_fragment(&self, offset: u64, len: usize) -> dw::Result<Box<dyn AsRef<[u8]> + '_>> {
        assert_eq!((offset, len), (0, font_test_data::AHEM.len()));
        Ok(Box::new(font_test_data::AHEM))
    }
}
impl dw::CollectionLoader for Loader {
    fn enumerate(
        &self,
        factory: &dw::Factory,
        key: &[u8],
        emit: &mut dyn FnMut(dw::Font) -> dw::Result<()>,
    ) -> dw::Result<()> {
        assert_eq!(key, [7, 0, 8]);
        assert!(factory.system_collection().families().is_empty());
        emit(dw::Font::new(
            "Private",
            dw::FontFace::from_bytes(font_test_data::AHEM, 0)?,
        )?)
    }
}

#[test]
fn file_keys_streams_and_faces_keep_the_same_snapshot_after_release() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, f) = writing(width);
        let out = h.base + 32;
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut Backend, $o, $s, $a))
            };
        }
        let path = wide(&mut h, 144, "local.ttf");
        let time = h.store(184, &0x123456789u64.to_le_bytes());
        call!(f, 7, &[path, time, out]).unwrap();
        let file = memory::pointer(&h, out).unwrap();
        call!(file, 5, &[out, out + 4, out + 8, out + 12]).unwrap();
        assert_eq!(
            memory::read::<16>(&h, out).unwrap().as_slice(),
            [1u32, 2, 1, 1].map(u32::to_le_bytes).as_flattened()
        );
        call!(file, 4, &[out]).unwrap();
        let loader = memory::pointer(&h, out).unwrap();
        call!(file, 3, &[out, out + 8]).unwrap();
        let key = memory::pointer(&h, out).unwrap();
        call!(file, 3, &[out, out + 8]).unwrap();
        assert_eq!(memory::pointer(&h, out).unwrap(), key);
        let len = u32::from_le_bytes(memory::read(&h, out + 8).unwrap()) as u64;
        call!(loader, 3, &[key, len, out]).unwrap();
        let stream = memory::pointer(&h, out).unwrap();
        let n = memory::pointer_bytes(&h);
        let input = h.store(208, &file.to_le_bytes()[..n]);
        call!(f, 9, &[1, 1, input, 0, 0, out]).unwrap();
        let face = memory::pointer(&h, out).unwrap();
        call!(face, 4, &[out, 0]).unwrap();
        assert_eq!(u32::from_le_bytes(memory::read(&h, out).unwrap()), 1);
        call!(face, 4, &[out, out + 8]).unwrap();
        assert_eq!(memory::pointer(&h, out + 8).unwrap(), file);
        assert_eq!(call!(file, 2, &[]), Ok(1));
        assert!(h.mapped);
        assert_eq!(call!(file, 2, &[]), Ok(0));
        assert!(!h.mapped);
        assert_eq!(call!(face, 3, &[]), Ok(1));
        call!(stream, 6, &[out]).unwrap();
        assert_eq!(
            u64::from_le_bytes(memory::read(&h, out).unwrap()),
            0x123456789
        );
        assert_eq!(
            call!(stream, 3, &[out, u64::MAX, 4, out + 8]),
            Err(Error::INVALID_ARGUMENT)
        );
        assert!(!h.mapped);
        call!(stream, 3, &[out, 9, 17, out + 8]).unwrap();
        let map = memory::pointer(&h, out).unwrap();
        let token = memory::pointer(&h, out + 8).unwrap();
        assert_eq!(
            memory::read::<17>(&h, map).unwrap(),
            font_test_data::AHEM[9..26]
        );
        call!(stream, 4, &[token]).unwrap();
        assert!(!h.mapped);
        call!(stream, 3, &[out, 9, 17, out + 8]).unwrap();
        call!(stream, 4, &[token]).unwrap();
        assert!(h.mapped);
        call!(stream, 2, &[]).unwrap();
        assert!(!h.mapped);
    }
}

#[test]
fn loader_callbacks_are_factory_scoped_and_keys_survive_unregistration() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, f) = writing(width);
        let out = h.base + 32;
        let key = h.store(144, &[7, 0, 8]);
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut Backend, $o, $s, $a))
            };
        }
        assert_eq!(
            call!(f, 8, &[key, 3, 93, out]),
            Err(Error::INVALID_ARGUMENT)
        );
        call!(f, 13, &[93]).unwrap();
        assert_eq!(
            call!(f, 13, &[93]),
            Err(dw::Error::ALREADY_REGISTERED.into())
        );
        p.refresh_system_fonts(Default::default());
        call!(f, 5, &[94]).unwrap();
        call!(f, 4, &[94, key, 3, out]).unwrap();
        let collection = memory::pointer(&h, out).unwrap();
        call!(f, 6, &[94]).unwrap();
        assert_eq!(call!(collection, 3, &[]), Ok(1));
        call!(f, 8, &[key, 3, 93, out]).unwrap();
        let file = memory::pointer(&h, out).unwrap();
        call!(f, 14, &[93]).unwrap();
        h.store(144, &[1, 2, 3]);
        call!(file, 4, &[out]).unwrap();
        assert_eq!(memory::pointer(&h, out).unwrap(), 93);
        call!(file, 3, &[out, out + 8]).unwrap();
        let copy = memory::pointer(&h, out).unwrap();
        assert_eq!(memory::read::<3>(&h, copy).unwrap(), [7, 0, 8]);
        call!(file, 2, &[]).unwrap();
        assert_eq!(Rc::strong_count(&h.font_loader), 1);
        assert!(!h.mapped);
    }
}

#[path = "tests_canvas_gdi.rs"]
mod gdi;

#[path = "tests_canvas_sets.rs"]
mod sets;

#[test]
fn factory4_selects_bitmap_runs_and_releases_only_matching_image_cookies() {
    use crate::directwrite::FontFace;
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, factory) = writing(width);
        let n = memory::pointer_bytes(&h);
        let out = h.base + 32;
        h.memory.resize(65536, 0);
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut Backend, $o, $s, $a))
            };
        }
        let iid = h.store(96, &Interface::WriteFactory4.iid());
        call!(factory, 0, &[iid, out]).unwrap();
        let f = memory::pointer(&h, out).unwrap();
        let face = FontFace::from_bytes(font_test_data::NOTO_HANDWRITING_SBIX, 0).unwrap();
        p.output(
            &mut h,
            out,
            Object::Canvas(Rc::new(super::super::canvas::Canvas::Face(face))),
            Interface::WriteFontFace4,
        )
        .unwrap();
        let face = memory::pointer(&h, out).unwrap();
        let ids = h.store(128, &7u16.to_le_bytes());
        let mut run = face.to_le_bytes()[..n].to_vec();
        run.extend(80f32.to_le_bytes());
        run.extend(1u32.to_le_bytes());
        run.extend(&ids.to_le_bytes()[..n]);
        run.resize(4 * n + 16, 0);
        let run = h.store(192, &run);
        let origin = u64::from(1.75f32.to_bits()) | (u64::from(8f32.to_bits()) << 32);
        call!(f, 41, &[run, origin, out]).unwrap();
        assert_eq!(memory::read::<8>(&h, out).unwrap(), origin.to_le_bytes());
        call!(f, 42, &[run, 1, origin, 0, out]).unwrap();
        assert_eq!(memory::read::<4>(&h, out).unwrap(), 2f32.to_le_bytes());
        assert_eq!(
            call!(f, 40, &[origin, run, 0, 7, 0, 0, 0, out]),
            Err(crate::directwrite::Error::NO_COLOR.into())
        );
        assert_eq!(memory::pointer(&h, out).unwrap(), 0);
        call!(f, 40, &[origin, run, 0, 16, 1, 0, 0, out]).unwrap();
        let e = memory::pointer(&h, out).unwrap();
        call!(e, 3, &[out]).unwrap();
        call!(e, 5, &[out]).unwrap();
        let current = memory::pointer(&h, out).unwrap();
        let offset = if n == 4 { 64 } else { 88 };
        assert_eq!(
            memory::read::<8>(&h, current + offset).unwrap(),
            [16, 0, 0, 0, 1, 0, 0, 0]
        );
        call!(e, 4, &[out]).unwrap();
        assert_eq!(memory::pointer(&h, out).unwrap(), current);
        call!(e, 2, &[]).unwrap();
        assert_ne!(call!(face, 50, &[]).unwrap() & 16, 0);
        call!(face, 49, &[7, 109, 109, out]).unwrap();
        assert_ne!(u32::from_le_bytes(memory::read(&h, out).unwrap()) & 16, 0);
        let cookie = out + 64;
        call!(face, 51, &[7, 80, 8, out, cookie]).unwrap();
        assert_eq!(memory::pointer(&h, cookie).unwrap(), 0);
        assert!(call!(face, 51, &[7, 80, 16, out, out]).is_err());
        assert!(!h.mapped);
        call!(face, 51, &[7, 80, 16, out, cookie]).unwrap();
        let data = memory::pointer(&h, out).unwrap();
        assert_eq!(&memory::read::<4>(&h, data).unwrap(), b"\x89PNG");
        assert_eq!(
            memory::read::<4>(&h, out + n as u64 + 8).unwrap(),
            109u32.to_le_bytes()
        );
        let token = memory::pointer(&h, cookie).unwrap();
        call!(face, 13, &[token]).unwrap();
        assert!(h.mapped);
        call!(face, 52, &[token]).unwrap();
        assert!(!h.mapped);
    }
}

#[test]
fn factory5_memory_loader_retains_owner_across_file_stream_and_registration_lifetimes() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, f) = writing(width);
        let out = h.base + 32;
        let bytes = h.store(128, b"wOFFabcdefgh");
        let owner = h.base + 740;
        let iid = h.store(96, &Interface::WriteFactory5.iid());
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut Backend, $o, $s, $a))
            };
        }
        call!(f, 0, &[iid, out]).unwrap();
        let f = memory::pointer(&h, out).unwrap();
        assert_eq!(call!(f, 46, &[bytes, 12]), Ok(1));
        assert_eq!(
            call!(f, 47, &[0, bytes, 12, out]),
            Err(Error::INVALID_ARGUMENT)
        );
        assert_eq!(
            call!(f, 47, &[1, bytes, 12, out]),
            Err(crate::directwrite::Error::FILE_FORMAT.into())
        );
        call!(f, 44, &[out]).unwrap();
        let loader = memory::pointer(&h, out).unwrap();
        let create = [f, bytes, 12, owner, out];
        assert_eq!(call!(loader, 4, &create), Err(Error::INVALID_ARGUMENT));
        call!(f, 13, &[loader]).unwrap();
        assert_eq!(call!(loader, 5, &[]), Ok(0));
        call!(loader, 4, &create).unwrap();
        let file = memory::pointer(&h, out).unwrap();
        assert_eq!(call!(loader, 5, &[]), Ok(1));
        assert_eq!(h.text_refs.get(), 1);
        call!(file, 4, &[out]).unwrap();
        assert_eq!(memory::pointer(&h, out).unwrap(), loader);
        call!(loader, 2, &[]).unwrap();
        call!(file, 3, &[out, out + 8]).unwrap();
        let key = memory::pointer(&h, out).unwrap();
        call!(f, 8, &[key, 4, loader, out]).unwrap();
        assert_eq!(memory::pointer(&h, out).unwrap(), file);
        call!(file, 2, &[]).unwrap();
        call!(loader, 3, &[key, 4, out]).unwrap();
        let stream = memory::pointer(&h, out).unwrap();
        call!(f, 14, &[loader]).unwrap();
        assert_eq!(call!(loader, 4, &create), Err(Error::INVALID_ARGUMENT));
        call!(loader, 2, &[]).unwrap();
        call!(file, 2, &[]).unwrap();
        assert_eq!(h.text_refs.get(), 1);
        call!(stream, 3, &[out, 4, 4, out + 8]).unwrap();
        let region = memory::pointer(&h, out).unwrap();
        assert_eq!(&memory::read::<4>(&h, region).unwrap(), b"abcd");
        call!(stream, 2, &[]).unwrap();
        assert_eq!(h.text_refs.get(), 0);
        assert!(!h.mapped);
    }
}

#[path = "tests_canvas_downloads.rs"]
pub(super) mod downloads;

#[test]
fn device_context1_reuses_realizations_after_releasing_geometry_and_frozen_inputs() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, mut gpu, ctx, bitmap) = drawable(width);
        let out = h.base + 64;
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut gpu, $o, $s, $a))
            };
        }
        macro_rules! object {
            ($o:expr,$s:expr,$a:expr) => {{
                call!($o, $s, $a).unwrap();
                memory::pointer(&h, out).unwrap()
            }};
        }
        let device = object!(ctx, 73, &[out]);
        let factory = object!(ctx, 3, &[out]);
        for (addr, revision) in [
            (ctx, Interface::D2dDeviceContext1),
            (device, Interface::D2dDevice1),
            (factory, Interface::D2dFactory2),
        ] {
            let iid = h.store(144, &revision.iid());
            let view = object!(addr, 0, &[iid, out]);
            assert_eq!(h.interface(view).unwrap().id, h.interface(addr).unwrap().id);
            call!(view, 2, &[]).unwrap();
        }
        assert_eq!(call!(device, 9, &[]), Ok(0));
        call!(device, 10, &[1]).unwrap();
        assert_eq!(call!(device, 9, &[]), Ok(1));
        let other = object!(device, 11, &[0, out]);
        let rect = h.store(224, [2f32, 2., 7., 8.].map(f32::to_le_bytes).as_flattened());
        let geometry = object!(factory, 5, &[rect, out]);
        let tolerance = u64::from(0.25f32.to_bits());
        assert_eq!(
            call!(ctx, 92, &[geometry, 0, out]),
            Err(Error::INVALID_ARGUMENT)
        );
        let create = frame(&mut h, 512, &[ctx, geometry, tolerance, out], Some(2));
        let result = ready(p.invoke_frame(&mut h, &mut gpu, 92, create)).unwrap();
        assert_eq!(result.value, ReturnValue::HResult(0));
        let fill = memory::pointer(&h, out).unwrap();
        let stroke = object!(
            other,
            93,
            &[geometry, tolerance, 2f32.to_bits().into(), 0, out]
        );
        call!(geometry, 2, &[]).unwrap();
        let original = object!(stroke, 3, &[out]);
        assert_eq!(
            h.interface(original).unwrap().id,
            h.interface(factory).unwrap().id
        );
        let color = h.store(248, [1f32, 0., 0., 1.].map(f32::to_le_bytes).as_flattened());
        let brush = object!(ctx, 8, &[color, 0, out]);
        call!(ctx, 74, &[bitmap]).unwrap();
        call!(ctx, 48, &[]).unwrap();
        for shape in [fill, stroke] {
            call!(ctx, 94, &[shape, brush]).unwrap();
            call!(shape, 2, &[]).unwrap();
        }
        call!(brush, 2, &[]).unwrap();
        call!(ctx, 49, &[0, 0]).unwrap();
        assert_eq!(gpu.0.len(), 2);
        assert_eq!(gpu.0[0].bounds, [2., 2., 7., 8.]);
        assert_eq!(gpu.0[1].bounds, [1., 1., 8., 9.]);
        let matrix = h.store(
            224,
            [0f32, -4., 3., 0., 99., 5.]
                .map(f32::to_le_bytes)
                .as_flattened(),
        );
        let compute = frame(&mut h, 512, &[matrix], None);
        let result = ready(p.invoke_export(
            &mut h,
            &mut gpu,
            Export::D2D1ComputeMaximumScaleFactor,
            compute,
        ))
        .unwrap();
        assert_eq!(result.value, ReturnValue::Float(4.));
        assert_eq!(
            result.x86_stack_argument_bytes,
            if width == PointerWidth::Bits32 { 4 } else { 0 }
        );
    }
}

#[test]
fn matrix_exports_read_packed_pivots_and_leave_singular_inputs_untouched() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        let mut p = Process::new(factory());
        let out = h.base + 256;
        let pivot = [3f32, 5.].map(f32::to_bits);
        for (export, angles) in [
            (Export::D2D1MakeRotateMatrix, &[90f32][..]),
            (Export::D2D1MakeSkewMatrix, &[45f32, -45.][..]),
        ] {
            let mut args = angles
                .iter()
                .map(|a| u64::from(a.to_bits()))
                .collect::<Vec<_>>();
            if width == PointerWidth::Bits32 {
                args.extend(pivot.map(u64::from));
            } else {
                args.push(u64::from(pivot[0]) | u64::from(pivot[1]) << 32);
            }
            args.push(out);
            let mut call = frame(&mut h, 512, &args, None);
            if let Frame::X64 {
                xmm_low_word,
                integer,
                ..
            } = &mut call
            {
                for (i, a) in angles.iter().enumerate() {
                    xmm_low_word[i] = a.to_bits();
                    integer[i] = 0;
                }
            }
            let result = ready(p.invoke_export(&mut h, &mut Backend, export, call)).unwrap();
            assert_eq!(result.value, ReturnValue::Void);
            assert_eq!(
                result.x86_stack_argument_bytes,
                if width == PointerWidth::Bits32 {
                    (args.len() * 4) as u32
                } else {
                    0
                }
            );
            let matrix = crate::direct2d::Matrix(super::super::canvas::floats(&h, out).unwrap());
            let [x, y] = matrix.point([5., 5.]);
            let expected = if angles.len() == 1 {
                [3., 7.]
            } else {
                [5., 3.]
            };
            assert!((x - expected[0]).abs() < 1e-5 && (y - expected[1]).abs() < 1e-5);
            let invert = frame(&mut h, 512, &[out], None);
            for operation in [Export::D2D1IsMatrixInvertible, Export::D2D1InvertMatrix] {
                assert_eq!(
                    ready(p.invoke_export(&mut h, &mut Backend, operation, invert))
                        .unwrap()
                        .value,
                    ReturnValue::Unsigned(1)
                );
            }
            let inverse = crate::direct2d::Matrix(super::super::canvas::floats(&h, out).unwrap());
            assert!(
                inverse
                    .point([x, y])
                    .into_iter()
                    .all(|v| (v - 5.).abs() < 1e-5)
            );
        }
        h.store(
            256,
            [1f32, 2., 2., 4., 3., 5.]
                .map(f32::to_le_bytes)
                .as_flattened(),
        );
        let before = memory::read::<24>(&h, out).unwrap();
        let invert = frame(&mut h, 512, &[out], None);
        assert_eq!(
            ready(p.invoke_export(&mut h, &mut Backend, Export::D2D1InvertMatrix, invert))
                .unwrap()
                .value,
            ReturnValue::Unsigned(0)
        );
        assert_eq!(memory::read::<24>(&h, out).unwrap(), before);
    }
}

#[test]
fn format3_axis_order_and_layout4_range_outputs_are_independent_snapshots() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, f) = writing(width);
        let out = h.base + 64;
        let name = wide(&mut h, 128, "Sample");
        let locale = wide(&mut h, 160, "en-US");
        let text = wide(&mut h, 192, "Test");
        let bits = |v: f32| u64::from(v.to_bits());
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut Backend, $o, $s, $a))
            };
        }
        call!(f, 15, &[name, 0, 400, 0, 5, bits(12.), locale, out]).unwrap();
        let format = memory::pointer(&h, out).unwrap();
        let requested = [
            *b"wght",
            600f32.to_le_bytes(),
            *b"opsz",
            25f32.to_le_bytes(),
        ];
        let values = h.store(240, requested.as_flattened());
        call!(format, 38, &[values, 2]).unwrap();
        assert_eq!(call!(format, 39, &[]), Ok(2));
        call!(format, 40, &[out, 2]).unwrap();
        assert_eq!(
            memory::read::<16>(&h, out).unwrap(),
            requested.as_flattened()
        );
        call!(format, 42, &[1]).unwrap();
        call!(f, 18, &[text, 4, format, bits(120.), bits(200.), out]).unwrap();
        let layout = memory::pointer(&h, out).unwrap();
        call!(format, 38, &[0, 0]).unwrap();
        assert_eq!(call!(layout, 87, &[]), Ok(1));
        call!(layout, 88, &[0]).unwrap();
        assert_eq!(call!(format, 41, &[]), Ok(1));
        assert_eq!(call!(layout, 85, &[0]), Ok(2));
        let args = if width == PointerWidth::Bits32 {
            vec![layout, values, 1, 1, 2]
        } else {
            vec![layout, values, 1, 1 | (2u64 << 32)]
        };
        let set = frame(&mut h, 512, &args, None);
        let result = ready(p.invoke_frame(&mut h, &mut Backend, 84, set)).unwrap();
        assert_eq!(result.value, ReturnValue::HResult(0));
        assert_eq!(
            result.x86_stack_argument_bytes,
            if width == PointerWidth::Bits32 { 20 } else { 0 }
        );
        assert_eq!(call!(layout, 85, &[2]), Ok(1));
        let before = memory::read::<16>(&h, out).unwrap();
        assert_eq!(
            call!(layout, 86, &[1, out, 2, out + 8]),
            Err(Error::INVALID_ARGUMENT)
        );
        assert_eq!(
            call!(layout, 86, &[1, out, 1, out + 4]),
            Err(Error::INVALID_ARGUMENT)
        );
        assert_eq!(memory::read::<16>(&h, out).unwrap(), before);
        call!(layout, 86, &[1, out, 1, out + 8]).unwrap();
        assert_eq!(
            memory::read::<8>(&h, out).unwrap(),
            requested[..2].as_flattened()
        );
        assert_eq!(
            memory::read::<8>(&h, out + 8).unwrap(),
            [1u32, 2].map(u32::to_le_bytes).as_flattened()
        );
        h.store(244, &f32::NAN.to_le_bytes());
        assert_eq!(
            call!(layout, 84, &[values, 1, 4u64 << 32]),
            Err(Error::INVALID_ARGUMENT)
        );
        call!(layout, 86, &[3, out, 2, 0]).unwrap();
        assert_eq!(
            memory::read::<16>(&h, out).unwrap(),
            requested.as_flattened()
        );
    }
}

#[test]
fn face_resources_retain_variable_instance_values_and_publish_named_ranges_atomically() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, _) = writing(width);
        let out = h.base + 32;
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut Backend, $o, $s, $a))
            };
        }
        let face =
            crate::directwrite::FontFace::from_bytes(font_test_data::VAZIRMATN_VAR, 0).unwrap();
        p.output(
            &mut h,
            out,
            Object::Canvas(Rc::new(super::super::canvas::Canvas::Face(face))),
            Interface::WriteFontFace5,
        )
        .unwrap();
        let base = memory::pointer(&h, out).unwrap();
        let count = call!(base, 53, &[]).unwrap();
        assert!(count > 0);
        assert_eq!(call!(base, 55, &[]), Ok(1));
        call!(base, 56, &[out]).unwrap();
        let resource = memory::pointer(&h, out).unwrap();
        call!(base, 2, &[]).unwrap();
        assert_eq!(call!(resource, 5, &[]), Ok(count));
        let ranges = h.base + 256;
        assert_eq!(
            call!(resource, 7, &[ranges, count + 1]),
            Err(Error::INVALID_ARGUMENT)
        );
        call!(resource, 7, &[ranges, count]).unwrap();
        assert_eq!(&memory::read::<4>(&h, ranges).unwrap(), b"wght");
        assert_eq!(call!(resource, 8, &[0]), Ok(1));
        assert!(call!(resource, 10, &[0]).unwrap() > 0);
        assert_eq!(
            call!(resource, 11, &[0, 0, ranges, ranges + 4]),
            Err(Error::INVALID_ARGUMENT)
        );
        call!(resource, 11, &[0, 0, ranges, out]).unwrap();
        let names = memory::pointer(&h, out).unwrap();
        assert!(call!(names, 3, &[]).unwrap() > 0);
        call!(names, 2, &[]).unwrap();
        let settings = [*b"wght", 650.001f32.to_le_bytes()];
        let axis = h.store(128, settings.as_flattened());
        call!(resource, 14, &[0, axis, 1, out]).unwrap();
        let reference = memory::pointer(&h, out).unwrap();
        call!(resource, 13, &[0, axis, 1, out]).unwrap();
        let direct = memory::pointer(&h, out).unwrap();
        call!(resource, 2, &[]).unwrap();
        assert_eq!(call!(reference, 18, &[]), Ok(count));
        call!(reference, 19, &[ranges, count]).unwrap();
        assert_eq!(
            memory::read::<8>(&h, ranges).unwrap(),
            settings.as_flattened()
        );
        call!(reference, 17, &[out]).unwrap();
        let instance = memory::pointer(&h, out).unwrap();
        assert_eq!(call!(instance, 57, &[direct]), Ok(1));
        call!(instance, 54, &[ranges, count]).unwrap();
        assert_eq!(
            memory::read::<8>(&h, ranges).unwrap(),
            settings.as_flattened()
        );
        for object in [reference, instance, direct] {
            call!(object, 2, &[]).unwrap();
        }
    }
}

#[test]
fn drawing_state_preserves_extended_fields_wide_tags_and_rendering_identity() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, mut gpu, ctx, _) = drawable(width);
        let out = h.base + 64;
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut gpu, $o, $s, $a))
            };
        }
        call!(ctx, 3, &[out]).unwrap();
        let factory = memory::pointer(&h, out).unwrap();
        p.output(
            &mut h,
            out,
            Object::Canvas(Rc::new(super::super::canvas::Canvas::Params(
                crate::directwrite::RenderingParams::default(),
            ))),
            Interface::WriteRenderingParams3,
        )
        .unwrap();
        let params = memory::pointer(&h, out).unwrap();
        let id = h.interface(params).unwrap().id;
        let one = 1f32.to_bits();
        let initial = [1, 3, 1, 2, 3, 4, one, 0, 0, one, one, one, 3, 1].map(u32::to_le_bytes);
        let desc = h.store(512, initial.as_flattened());
        let result = h.store(608, &[0x55; 56]);
        call!(factory, 20, &[desc, params, out]).unwrap();
        let block = memory::pointer(&h, out).unwrap();
        call!(block, 4, &[result]).unwrap();
        let data = memory::read::<56>(&h, result).unwrap();
        assert_eq!(&data[..48], &initial.as_flattened()[..48]);
        assert_eq!(&data[48..], &[0x55; 8]);
        call!(ctx, 44, &[block]).unwrap();
        assert_eq!(call!(ctx, 33, &[]), Ok(1));
        assert_eq!(call!(ctx, 35, &[]), Ok(3));
        assert_eq!(call!(ctx, 79, &[]), Ok(3));
        assert_eq!(call!(ctx, 81, &[]), Ok(1));
        call!(ctx, 37, &[out]).unwrap();
        assert_eq!(
            h.interface(memory::pointer(&h, out).unwrap()).unwrap().id,
            id
        );
        call!(block, 6, &[0]).unwrap();
        call!(block, 7, &[out]).unwrap();
        assert_eq!(memory::pointer(&h, out).unwrap(), 0);
        call!(ctx, 43, &[block]).unwrap();
        call!(block, 7, &[out]).unwrap();
        assert_eq!(
            h.interface(memory::pointer(&h, out).unwrap()).unwrap().id,
            id
        );
        call!(ctx, 36, &[0]).unwrap();
        call!(ctx, 80, &[0]).unwrap();
        call!(block, 8, &[result]).unwrap();
        assert_eq!(
            memory::read::<56>(&h, result).unwrap().as_slice(),
            initial.as_flattened()
        );
        h.store(512, &[0; 48]);
        h.store(564, &2u32.to_le_bytes());
        assert_eq!(call!(block, 9, &[desc]), Err(Error::INVALID_ARGUMENT));
        call!(block, 8, &[result]).unwrap();
        assert_eq!(
            memory::read::<56>(&h, result).unwrap().as_slice(),
            initial.as_flattened()
        );
        call!(block, 5, &[desc]).unwrap();
        call!(ctx, 44, &[block]).unwrap();
        assert_eq!(call!(ctx, 33, &[]), Ok(0));
        assert_eq!(call!(ctx, 81, &[]), Ok(1));
        call!(factory, 12, &[0, 0, out]).unwrap();
        let legacy = memory::pointer(&h, out).unwrap();
        call!(ctx, 44, &[legacy]).unwrap();
        assert_eq!(call!(ctx, 81, &[]), Ok(0));
        call!(ctx, 37, &[out]).unwrap();
        assert_eq!(memory::pointer(&h, out).unwrap(), 0);
    }
}

#[test]
fn bitmap_brush_versions_share_the_bitmap_and_validate_each_interpolation_enum() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, mut gpu, ctx, bitmap) = drawable(width);
        let out = h.base + 64;
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut gpu, $o, $s, $a))
            };
        }
        let props = h.store(352, [1u32, 2, 5].map(u32::to_le_bytes).as_flattened());
        assert_eq!(
            call!(ctx, 7, &[bitmap, props, 0, out]),
            Err(Error::INVALID_ARGUMENT)
        );
        call!(ctx, 66, &[bitmap, props, 0, out]).unwrap();
        let brush = memory::pointer(&h, out).unwrap();
        assert_eq!(
            h.interface(brush).unwrap().interface,
            Interface::D2dBitmapBrush1
        );
        assert_eq!(call!(brush, 12, &[]), Ok(1));
        assert_eq!(call!(brush, 13, &[]), Ok(2));
        assert_eq!(call!(brush, 17, &[]), Ok(5));
        call!(brush, 15, &[out]).unwrap();
        assert_eq!(
            h.interface(memory::pointer(&h, out).unwrap()).unwrap().id,
            h.interface(bitmap).unwrap().id
        );
        call!(brush, 11, &[0]).unwrap();
        call!(brush, 15, &[out]).unwrap();
        assert_eq!(memory::pointer(&h, out).unwrap(), 0);
        assert_eq!(call!(brush, 10, &[2]), Err(Error::INVALID_ARGUMENT));
        assert_eq!(call!(brush, 17, &[]), Ok(5));
        call!(brush, 16, &[0]).unwrap();
        assert_eq!(call!(brush, 14, &[]), Ok(0));
        call!(ctx, 7, &[0, 0, 0, out]).unwrap();
        let plain = memory::pointer(&h, out).unwrap();
        assert_eq!(call!(plain, 14, &[]), Ok(1));
        call!(plain, 11, &[bitmap]).unwrap();
        call!(plain, 15, &[out]).unwrap();
        assert_eq!(
            h.interface(memory::pointer(&h, out).unwrap()).unwrap().id,
            h.interface(bitmap).unwrap().id
        );
    }
}

#[test]
fn opacity_masks_use_one_byte_pitch_clip_source_and_defer_antialias_errors() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, mut gpu, ctx, bitmap) = drawable(width);
        let out = h.base + 64;
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut gpu, $o, $s, $a))
            };
        }
        let props = h.store(
            352,
            [65u32, 2, 0, 0, 0, 0, 0, 0]
                .map(u32::to_le_bytes)
                .as_flattened(),
        );
        let data = h.store(400, &[0, 127, 255, 99, 255, 0, 0]);
        call!(ctx, 57, &[3 | 2u64 << 32, data, 4, props, out]).unwrap();
        let mask = memory::pointer(&h, out).unwrap();
        call!(mask, 6, &[out]).unwrap();
        assert_eq!(
            memory::read::<8>(&h, out).unwrap().as_slice(),
            [65u32, 2].map(u32::to_le_bytes).as_flattened()
        );
        let color = h.store(
            512,
            [1f32, 0., 0., 0.5].map(f32::to_le_bytes).as_flattened(),
        );
        call!(ctx, 8, &[color, 0, out]).unwrap();
        let brush = memory::pointer(&h, out).unwrap();
        call!(ctx, 74, &[bitmap]).unwrap();
        call!(ctx, 48, &[]).unwrap();
        call!(ctx, 91, &[mask, brush, 0, 0]).unwrap();
        assert_eq!(
            call!(ctx, 49, &[0, 0]),
            Err(crate::direct2d::Error::WRONG_STATE.into())
        );
        call!(ctx, 32, &[1]).unwrap();
        call!(ctx, 48, &[]).unwrap();
        let dst = h.store(576, [0f32, 3., 8., 7.].map(f32::to_le_bytes).as_flattened());
        let src = h.store(
            608,
            [-1f32, 0., 3., 2.].map(f32::to_le_bytes).as_flattened(),
        );
        call!(ctx, 25, &[mask, brush, 0, dst, src]).unwrap();
        call!(ctx, 91, &[mask, brush, 0, 0]).unwrap();
        call!(ctx, 49, &[0, 0]).unwrap();
        assert_eq!(gpu.0.len(), 2);
        assert_eq!(gpu.0[0].bounds, [2., 3., 8., 7.]);
        assert_eq!(gpu.0[0].source, [0., 0., 3., 2.]);
        assert_eq!(gpu.0[1].bounds, [0., 0., 3., 2.]);
        assert_eq!(gpu.0[1].color, [0.5, 0., 0., 0.5]);
        assert_eq!(gpu.0[1].params[2], 258.);
    }
}

#[test]
fn rendering_controls_roundtrip_and_invalid_precision_does_not_replace_the_previous_request() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, mut gpu, ctx, bitmap) = drawable(width);
        let controls = [4u32, 8, 16].map(u32::to_le_bytes);
        let data = h.store(384, controls.as_flattened());
        let out = h.base + 64;
        macro_rules! call {
            ($slot:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut gpu, ctx, $slot, $a))
            };
        }
        call!(74, &[bitmap]).unwrap();
        call!(76, &[data]).unwrap();
        h.store(384, &5u32.to_le_bytes());
        call!(48, &[]).unwrap();
        call!(76, &[data]).unwrap();
        assert_eq!(call!(49, &[0, 0]), Err(Error::INVALID_ARGUMENT));
        call!(77, &[out]).unwrap();
        assert_eq!(
            memory::read::<12>(&h, out).unwrap().as_slice(),
            controls.as_flattened()
        );
    }
}

#[test]
fn geometry_groups_preserve_source_order_identity_and_fill_rule() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, mut gpu, ctx, _) = drawable(width);
        let out = h.base + 64;
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut gpu, $o, $s, $a))
            };
        }
        call!(ctx, 3, &[out]).unwrap();
        let factory = memory::pointer(&h, out).unwrap();
        let stride = memory::pointer_bytes(&h);
        let mut children = vec![];
        for (i, rect) in [[0f32, 0., 10., 10.], [2., 2., 8., 8.]]
            .into_iter()
            .enumerate()
        {
            let rect = h.store(384, rect.map(f32::to_le_bytes).as_flattened());
            call!(factory, 5, &[rect, out]).unwrap();
            let child = memory::pointer(&h, out).unwrap();
            children.push((child, h.interface(child).unwrap().id));
            h.store(448 + i * stride, &child.to_le_bytes()[..stride]);
        }
        let input = h.base + 448;
        let result = h.store(512, &[0xff; 16]);
        let point = u64::from(4f32.to_bits()) * 0x1_0000_0001;
        let tol = u64::from(0.25f32.to_bits());
        assert_eq!(
            call!(factory, 8, &[2, input, 2, out]),
            Err(Error::INVALID_ARGUMENT)
        );
        for mode in 0..=1 {
            call!(factory, 8, &[mode, input, 2, out]).unwrap();
            let group = memory::pointer(&h, out).unwrap();
            assert_eq!(
                h.interface(group).unwrap().interface,
                Interface::D2dGeometryGroup
            );
            assert_eq!(call!(group, 17, &[]), Ok(mode));
            assert_eq!(call!(group, 18, &[]), Ok(2));
            call!(group, 7, &[point, 0, tol, out]).unwrap();
            assert_eq!(
                u32::from_le_bytes(memory::read(&h, out).unwrap()),
                mode as u32
            );
            if mode == 1 {
                for (child, _) in &children {
                    call!(*child, 2, &[]).unwrap();
                }
                call!(group, 19, &[result, 1]).unwrap();
                assert_eq!(
                    memory::read::<4>(&h, result + stride as u64).unwrap(),
                    [0xff; 4]
                );
                call!(group, 19, &[result, 2]).unwrap();
                for (i, (_, id)) in children.iter().enumerate() {
                    let ptr = memory::pointer(&h, result + (i * stride) as u64).unwrap();
                    assert_eq!(h.interface(ptr).unwrap().id, *id);
                }
            }
        }
    }
}

#[test]
fn mesh_sink_defers_bad_triangles_and_combines_guest_and_geometry_input() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, mut gpu, ctx, bitmap) = drawable(width);
        let out = h.base + 64;
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut gpu, $o, $s, $a))
            };
        }
        let wrong: Error = crate::direct2d::Error::WRONG_STATE.into();
        call!(ctx, 74, &[bitmap]).unwrap();
        call!(ctx, 14, &[out]).unwrap();
        let bad = memory::pointer(&h, out).unwrap();
        assert_eq!(call!(bad, 4, &[0]), Err(POINTER));
        call!(bad, 4, &[out]).unwrap();
        let sink = memory::pointer(&h, out).unwrap();
        let invalid = h.store(
            448,
            [1f32, 1., 3., 1., 1., 3., f32::NAN, 0., 1., 0., 0., 1.]
                .map(f32::to_le_bytes)
                .as_flattened(),
        );
        call!(sink, 3, &[invalid, 2]).unwrap();
        assert_eq!(call!(sink, 4, &[]), Err(Error::INVALID_ARGUMENT));
        assert_eq!(call!(sink, 4, &[]), Err(wrong));
        let color = h.store(352, [0f32, 1., 0., 1.].map(f32::to_le_bytes).as_flattened());
        call!(ctx, 8, &[color, 0, out]).unwrap();
        let brush = memory::pointer(&h, out).unwrap();
        call!(ctx, 32, &[1]).unwrap();
        call!(ctx, 48, &[]).unwrap();
        call!(ctx, 24, &[bad, brush]).unwrap();
        assert_eq!(call!(ctx, 49, &[0, 0]), Err(wrong));
        assert!(gpu.0.is_empty());

        call!(ctx, 14, &[out]).unwrap();
        let mesh = memory::pointer(&h, out).unwrap();
        call!(mesh, 3, &[out]).unwrap();
        let factory = memory::pointer(&h, out).unwrap();
        let rect = h.store(400, [0f32, 0., 3., 3.].map(f32::to_le_bytes).as_flattened());
        call!(factory, 5, &[rect, out]).unwrap();
        let geometry = memory::pointer(&h, out).unwrap();
        call!(mesh, 4, &[out]).unwrap();
        let sink = memory::pointer(&h, out).unwrap();
        assert_eq!(call!(mesh, 4, &[out]), Err(wrong));
        call!(sink, 3, &[0, 0]).unwrap();
        call!(sink, 3, &[invalid, 1]).unwrap();
        let matrix = h.store(
            544,
            [1f32, 0., 0., 1., 5., 4.]
                .map(f32::to_le_bytes)
                .as_flattened(),
        );
        call!(geometry, 10, &[matrix, 0.25f32.to_bits().into(), sink]).unwrap();
        call!(sink, 4, &[]).unwrap();
        call!(sink, 2, &[]).unwrap();
        call!(ctx, 32, &[0]).unwrap();
        call!(ctx, 48, &[]).unwrap();
        call!(ctx, 24, &[mesh, brush]).unwrap();
        assert_eq!(call!(ctx, 49, &[0, 0]), Err(wrong));
        call!(ctx, 32, &[1]).unwrap();
        call!(ctx, 48, &[]).unwrap();
        call!(ctx, 24, &[mesh, brush]).unwrap();
        call!(mesh, 2, &[]).unwrap();
        call!(ctx, 49, &[0, 0]).unwrap();
        assert_eq!(gpu.0.len(), 1);
        assert_eq!(gpu.0[0].bounds, [1., 1., 8., 7.]);
        assert_eq!(gpu.0[0].color, [0., 1., 0., 1.]);
    }
}

#[test]
fn compatible_bitmap_target_owns_one_view_with_its_creation_dpi() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, mut gpu, ctx, bitmap) = drawable(width);
        let out = h.base + 64;
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut gpu, $o, $s, $a))
            };
        }
        call!(ctx, 74, &[bitmap]).unwrap();
        assert_eq!(
            call!(ctx, 12, &[0, 0, 0, 1, out]),
            Err(crate::direct2d::Error::UNSUPPORTED.into())
        );
        call!(ctx, 12, &[0, 0, 0, 0, out]).unwrap();
        let inherited = memory::pointer(&h, out).unwrap();
        call!(inherited, 54, &[out]).unwrap();
        assert_eq!(
            u64::from_le_bytes(memory::read(&h, out).unwrap()),
            16 | 12u64 << 32
        );
        call!(inherited, 50, &[out]).unwrap();
        assert_eq!(
            u64::from_le_bytes(memory::read(&h, out).unwrap()),
            87 | 1u64 << 32
        );

        let dips = h.store(224, [6f32, 8.].map(f32::to_le_bytes).as_flattened());
        let pixels = h.store(232, [12u32, 12].map(u32::to_le_bytes).as_flattened());
        let props = h.store(240, [28u32, 0].map(u32::to_le_bytes).as_flattened());
        call!(ctx, 12, &[dips, pixels, props, 0, out]).unwrap();
        let target = memory::pointer(&h, out).unwrap();
        call!(target, 57, &[out]).unwrap();
        let view = memory::pointer(&h, out).unwrap();
        call!(target, 51, &[96f32.to_bits().into(); 2]).unwrap();
        call!(target, 57, &[out]).unwrap();
        assert_eq!(
            h.interface(memory::pointer(&h, out).unwrap()).unwrap().id,
            h.interface(view).unwrap().id
        );
        call!(target, 48, &[]).unwrap();
        call!(target, 47, &[0]).unwrap();
        call!(target, 49, &[0, 0]).unwrap();
        call!(target, 2, &[]).unwrap();
        assert_eq!(call!(view, 12, &[]).unwrap(), 1);
        call!(view, 13, &[out]).unwrap();
        let surface = memory::pointer(&h, out).unwrap();
        call!(ctx, 62, &[surface, 0, out]).unwrap();
        let imported = memory::pointer(&h, out).unwrap();
        assert_eq!(call!(imported, 12, &[]), Ok(1));
        assert_ne!(
            h.interface(view).unwrap().id,
            h.interface(imported).unwrap().id
        );
        call!(imported, 13, &[out]).unwrap();
        assert_eq!(memory::pointer(&h, out).unwrap(), surface);
        call!(view, 6, &[out]).unwrap();
        assert_eq!(
            u64::from_le_bytes(memory::read(&h, out).unwrap()),
            28 | 1u64 << 32
        );
        call!(view, 7, &[out, out + 4]).unwrap();
        assert_eq!(f32::from_le_bytes(memory::read(&h, out).unwrap()), 192.);
        assert_eq!(f32::from_le_bytes(memory::read(&h, out + 4).unwrap()), 144.);
        call!(ctx, 74, &[view]).unwrap();
        call!(ctx, 75, &[out]).unwrap();
        assert_eq!(
            h.interface(memory::pointer(&h, out).unwrap()).unwrap().id,
            h.interface(view).unwrap().id
        );
    }
}

#[test]
fn copying_a_render_target_drains_the_batch_and_keeps_its_writer() {
    use crate::direct2d::Error as D2;
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, mut gpu, ctx, dest) = drawable(width);
        let out = h.base + 64;
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut gpu, $o, $s, $a))
            };
        }
        call!(ctx, 74, &[dest]).unwrap();
        call!(ctx, 12, &[0, 0, 0, 0, out]).unwrap();
        let target = memory::pointer(&h, out).unwrap();
        call!(target, 57, &[out]).unwrap();
        let bitmap = memory::pointer(&h, out).unwrap();
        let clip = h.store(312, [0f32, 0., 4., 4.].map(f32::to_le_bytes).as_flattened());
        let rect = h.store(344, [1u32, 2, 5, 6].map(u32::to_le_bytes).as_flattened());
        let pos = h.store(368, [2u32, 3].map(u32::to_le_bytes).as_flattened());
        call!(target, 48, &[]).unwrap();
        call!(target, 26, &[dest, 0, 1f32.to_bits().into(), 0, 0]).unwrap();
        call!(target, 45, &[clip, 1]).unwrap();
        assert_eq!(
            call!(dest, 9, &[0, target, 0]),
            Err(D2::RENDER_TARGET_HAS_LAYER_OR_CLIPRECT.into())
        );
        call!(target, 46, &[]).unwrap();
        assert_eq!(
            call!(dest, 9, &[pos, target, 0]),
            Err(Error::INVALID_ARGUMENT)
        );
        assert!(gpu.0.is_empty());
        call!(dest, 9, &[pos, target, rect]).unwrap();
        assert_eq!(gpu.0.len(), 1);
        assert_eq!(gpu.1, [[1, 2, 5, 6, 2, 3]]);
        assert_eq!(
            call!(dest, 8, &[0, bitmap, 0]),
            Err(D2::BITMAP_BOUND_AS_TARGET.into())
        );
        call!(target, 47, &[0]).unwrap();
        call!(target, 49, &[0, 0]).unwrap();
        assert_eq!(gpu.0.len(), 2);
        call!(bitmap, 9, &[0, ctx, 0]).unwrap();
        assert_eq!(gpu.1[1], [0, 0, 16, 12, 0, 0]);
    }
}

#[path = "tests_canvas_readback.rs"]
mod readback;

#[test]
fn path_geometry1_reports_transformed_global_segments_and_uses_float_registers() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, mut gpu, ctx, _) = drawable(width);
        let out = h.base + 64;
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut gpu, $o, $s, $a))
            };
        }
        let packed = |x: f32, y: f32| u64::from(x.to_bits()) | (u64::from(y.to_bits()) << 32);
        call!(ctx, 3, &[out]).unwrap();
        let factory = memory::pointer(&h, out).unwrap();
        call!(factory, 19, &[out]).unwrap();
        let path = memory::pointer(&h, out).unwrap();
        let iid = h.store(128, &Interface::D2dPathGeometry.iid());
        call!(path, 0, &[iid, out]).unwrap();
        let base = memory::pointer(&h, out).unwrap();
        call!(base, 17, &[out]).unwrap();
        let sink = memory::pointer(&h, out).unwrap();
        call!(sink, 5, &[0, 0]).unwrap();
        call!(sink, 10, &[packed(4., 0.)]).unwrap();
        call!(sink, 10, &[packed(4., 2.)]).unwrap();
        call!(sink, 8, &[0]).unwrap();
        call!(sink, 5, &[packed(5., 6.), 1]).unwrap();
        call!(sink, 10, &[packed(8., 6.)]).unwrap();
        call!(sink, 8, &[0]).unwrap();
        call!(sink, 9, &[]).unwrap();
        let m = h.store(
            224,
            [2f32, 0., 0., 3., 1., 2.]
                .map(f32::to_le_bytes)
                .as_flattened(),
        );
        let tolerance = u64::from(0.25f32.to_bits());
        let request = frame(
            &mut h,
            512,
            &[path, u64::from(8f32.to_bits()), 1, m, tolerance, out],
            Some(1),
        );
        let done = ready(p.invoke_frame(&mut h, &mut gpu, 21, request)).unwrap();
        assert_eq!(done.value, ReturnValue::HResult(0));
        assert_eq!(
            done.x86_stack_argument_bytes,
            if width == PointerWidth::Bits32 { 24 } else { 0 }
        );
        let expected = [
            13f32.to_bits(),
            20f32.to_bits(),
            1f32.to_bits(),
            0,
            2,
            1,
            6f32.to_bits(),
        ]
        .map(u32::to_le_bytes);
        assert_eq!(
            memory::read::<28>(&h, out).unwrap().as_slice(),
            expected.as_flattened()
        );
        assert_eq!(
            call!(path, 21, &[0, 3, 0, tolerance, out]),
            Err(Error::INVALID_ARGUMENT)
        );
        assert_eq!(
            memory::read::<28>(&h, out).unwrap().as_slice(),
            expected.as_flattened()
        );
    }
}

#[test]
fn gradient_stop_collection1_retains_the_supplied_color_space_and_straight_stops() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, mut gpu, ctx, _) = drawable(width);
        let out = h.base + 64;
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut gpu, $o, $s, $a))
            };
        }
        let values = [0f32, 0.5, 0., 0., 1., 1., 0., 0., 1.5, 0.25].map(f32::to_le_bytes);
        let data = h.store(224, values.as_flattened());
        let raw = h.base + 352;
        for args in [
            [data, 2, 0, 1, 4, 0, 0, out],
            [data, 2, 1, 3, 4, 0, 0, out],
            [data, 2, 1, 1, 4, 0, 2, out],
        ] {
            assert_eq!(call!(ctx, 64, &args), Err(Error::INVALID_ARGUMENT));
        }
        assert_eq!(
            call!(ctx, 64, &[data, 2, 2, 1, 5, 2, 1, out]),
            Err(crate::direct2d::Error::UNSUPPORTED.into())
        );
        call!(ctx, 64, &[data, 2, 2, 1, 4, 2, 1, out]).unwrap();
        let collection = memory::pointer(&h, out).unwrap();
        for (slot, expected) in [(4, 2), (6, 0), (7, 2), (9, 2), (10, 1), (11, 4), (12, 1)] {
            assert_eq!(call!(collection, slot, &[]), Ok(expected));
        }
        for slot in [5, 8] {
            call!(collection, slot, &[raw, 3]).unwrap();
            assert_eq!(
                memory::read::<40>(&h, raw).unwrap().as_slice(),
                values.as_flattened()
            );
            assert_eq!(memory::read::<20>(&h, raw + 40).unwrap(), [0; 20]);
        }
        let points = h.store(448, [0f32, 0., 4., 0.].map(f32::to_le_bytes).as_flattened());
        call!(ctx, 10, &[points, 0, collection, out]).unwrap();
        let brush = memory::pointer(&h, out).unwrap();
        call!(brush, 12, &[out]).unwrap();
        assert_eq!(
            h.interface(memory::pointer(&h, out).unwrap()).unwrap().id,
            h.interface(collection).unwrap().id
        );
        call!(ctx, 9, &[data, 2, 1, 0, out]).unwrap();
        let old = memory::pointer(&h, out).unwrap();
        let iid = h.store(480, &Interface::D2dGradientStopCollection1.iid());
        call!(old, 0, &[iid, out]).unwrap();
        let upgraded = memory::pointer(&h, out).unwrap();
        for (slot, expected) in [(6, 1), (9, 2), (10, 1), (11, 1), (12, 0)] {
            assert_eq!(call!(upgraded, slot, &[]), Ok(expected));
        }
        call!(old, 5, &[raw, 1]).unwrap();
        assert_eq!(f32::from_le_bytes(memory::read(&h, raw + 4).unwrap()), 0.5);
        call!(upgraded, 8, &[raw, 1]).unwrap();
        assert!((f32::from_le_bytes(memory::read(&h, raw + 4).unwrap()) - 0.214041).abs() < 1e-5);
    }
}

#[path = "tests_canvas_surface.rs"]
mod surface;

#[path = "tests_canvas_paint.rs"]
mod paint;

#[path = "tests_canvas_face.rs"]
mod face;

#[path = "tests_canvas_glyphs.rs"]
mod glyphs;

#[path = "tests_canvas_metafile.rs"]
pub(super) mod metafile;

#[path = "tests_canvas_modern.rs"]
mod modern;
#[path = "tests_canvas_profiles.rs"]
mod profiles;
#[path = "tests_canvas_svg.rs"]
mod svg;
#[path = "tests_canvas_wic.rs"]
mod wic;

#[test]
fn factory_lock_preserves_identity_and_parks_other_threads_until_outer_leave() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        let mut p = Process::new(factory());
        let out = h.base + 64;
        let iid = h.store(128, &Interface::D2dFactory.iid());
        let lock_iid = h.store(144, &Interface::D2dMultithread.iid());
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut Backend, $o, $s, $a))
            };
        }
        for kind in [0, 1] {
            let create = frame(&mut h, 512, &[kind, iid, 0, out], None);
            ready(p.invoke_export(&mut h, &mut Backend, Export::D2D1CreateFactory, create))
                .unwrap();
            let factory = memory::pointer(&h, out).unwrap();
            call!(factory, 0, &[lock_iid, out]).unwrap();
            let lock = memory::pointer(&h, out).unwrap();
            assert_eq!(
                h.interface(lock).unwrap().id,
                h.interface(factory).unwrap().id
            );
            assert_eq!(call!(lock, 3, &[]), Ok(kind));
            h.guest_thread = 1;
            call!(lock, 4, &[]).unwrap();
            call!(lock, 4, &[]).unwrap();
            call!(factory, 3, &[]).unwrap();
            h.guest_thread = 2;
            let blocked = frame(&mut h, 384, &[factory], None);
            let parked = p.prepare_device_call(&h, 3, blocked).unwrap();
            if kind == 0 {
                assert!(parked.is_none());
                continue;
            }
            let mut wait = pin!(parked.unwrap().wait());
            let mut cx = Context::from_waker(Waker::noop());
            assert!(wait.as_mut().poll(&mut cx).is_pending());
            assert_eq!(call!(lock, 5, &[]), Err(Error::INVALID_CALL));
            assert_eq!(call!(factory, 3, &[]), Err(Error::WAS_STILL_DRAWING));
            h.guest_thread = 1;
            call!(lock, 5, &[]).unwrap();
            assert!(wait.as_mut().poll(&mut cx).is_pending());
            call!(lock, 5, &[]).unwrap();
            h.guest_thread = 2;
            let resumed = ready(wait).unwrap();
            assert_eq!(
                ready(resumed.resume(&mut p, &mut h, &mut Backend))
                    .unwrap()
                    .value,
                ReturnValue::HResult(0)
            );
        }
    }
}

#[test]
fn factory_parks_sinks_and_wakes_only_the_lost_devices_waiters() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        let native = factory();
        let mut p = Process::new(native.clone());
        let mut gpu = OverlayBackend::default();
        let out = h.base + 64;
        let iid = h.store(128, &Interface::D2dFactory1.iid());
        let id = h.store(144, &Interface::D2dMultithread.iid());
        let color = h.store(160, [1f32; 4].map(f32::to_le_bytes).as_flattened());
        let create = frame(&mut h, 512, &[1, iid, 0, out], None);
        ready(p.invoke_export(&mut h, &mut gpu, Export::D2D1CreateFactory, create)).unwrap();
        let f = memory::pointer(&h, out).unwrap();
        macro_rules! call {
            ($o:expr,$slot:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut gpu, $o, $slot, $a))
            };
        }
        macro_rules! object {
            ($o:expr,$slot:expr,$a:expr) => {{
                call!($o, $slot, $a).unwrap();
                memory::pointer(&h, out).unwrap()
            }};
        }
        let lock = object!(f, 0, &[id, out]);
        let path = object!(f, 10, &[out]);
        let sink = object!(path, 17, &[out]);
        let mut brushes = Vec::new();
        for _ in 0..2 {
            let d = Device::new(native.enum_adapter(0).unwrap(), &gpu);
            let loss = d.dxgi_device().loss().clone();
            p.output(&mut h, out, Object::Device(d), Interface::DxgiDevice)
                .unwrap();
            let dxgi = memory::pointer(&h, out).unwrap();
            let device = object!(f, 17, &[dxgi, out]);
            let ctx = object!(device, 4, &[0, out]);
            let brush = object!(ctx, 8, &[color, 0, out]);
            brushes.push((brush, loss));
        }
        h.guest_thread = 1;
        call!(lock, 4, &[]).unwrap();
        call!(sink, 3, &[0]).unwrap();
        h.guest_thread = 2;
        assert_eq!(call!(sink, 3, &[0]), Err(Error::WAS_STILL_DRAWING));
        let mut park = |brush| {
            let get = frame(&mut h, 384, &[brush], None);
            Box::pin(p.prepare_device_call(&h, 6, get).unwrap().unwrap().wait())
        };
        let mut cx = Context::from_waker(Waker::noop());
        let mut cancelled = park(brushes[0].0);
        assert!(cancelled.as_mut().poll(&mut cx).is_pending());
        drop(cancelled);
        let mut first = park(brushes[0].0);
        let mut second = park(brushes[1].0);
        assert!(first.as_mut().poll(&mut cx).is_pending());
        assert!(second.as_mut().poll(&mut cx).is_pending());
        brushes[0].1.report();
        assert!(matches!(ready(first), Err(Error::DEVICE_REMOVED)));
        assert!(second.as_mut().poll(&mut cx).is_pending());
        h.guest_thread = 1;
        call!(lock, 5, &[]).unwrap();
        h.guest_thread = 2;
        assert!(ready(ready(second).unwrap().resume(&mut p, &mut h, &mut gpu)).is_ok());
        call!(sink, 3, &[0]).unwrap();
    }
}
