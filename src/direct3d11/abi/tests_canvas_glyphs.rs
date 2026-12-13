use super::*;
use crate::directwrite as dw;

// Keep the new IIDs private while the remaining SVG entry points are in progress.
fn drawing(
    h: &mut Guest,
    p: &mut Process,
    gpu: &mut OverlayBackend,
    address: u64,
    slot: u32,
    args: &[u64],
) -> Result<u64> {
    let reference = h.interface(address)?;
    let Object::Canvas(value) = p.object(reference)?.clone() else {
        panic!()
    };
    let interface = if reference.interface().derives(Interface::D2dDevice) {
        Interface::D2dDevice4
    } else {
        Interface::D2dDeviceContext4
    };
    let args = memory::Arguments::new(args);
    args.count(interface.signature(slot).unwrap().args as usize - 1)?;
    p.drawing_call(h, gpu, &value, slot, args)
}

#[test]
fn glyph_image_and_world_transform_publish_together_and_survive_eviction() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, mut gpu, ctx, target) = drawable(width);
        let out = h.base + 64;
        let matrix = h.base + 96;
        let n = memory::pointer_bytes(&h);
        let face = dw::FontFace::from_bytes(font_test_data::NOTO_HANDWRITING_SBIX, 0).unwrap();
        let glyph = face
            .glyph_image(7, 109, dw::GlyphImageFormat::Png as u32)
            .unwrap();
        let baseline = 1.5 - glyph.offset[1];
        p.output(
            &mut h,
            out,
            Object::Canvas(Rc::new(super::super::super::canvas::Canvas::Face(face))),
            Interface::WriteFontFace4,
        )
        .unwrap();
        let face = memory::pointer(&h, out).unwrap();
        let em = 109f32.to_bits() as u64;
        let dpi = 96f32.to_bits() as u64;
        let point = u64::from((-2f32).to_bits()) | (u64::from(baseline.to_bits()) << 32);
        let world = h.store(
            160,
            [2f32, 0., 0., 1., 3., 1.]
                .map(f32::to_le_bytes)
                .as_flattened(),
        );
        let ids = h.store(192, &7u16.to_le_bytes());
        let mut header = face.to_le_bytes()[..n].to_vec();
        header.extend(109f32.to_le_bytes());
        header.extend(1u32.to_le_bytes());
        header.extend(&ids.to_le_bytes()[..n]);
        header.resize(4 * n + 16, 0);
        let run = h.store(224, &header);
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut gpu, $o, $s, $a))
            };
        }
        macro_rules! modern {
            ($o:expr,$s:expr,$a:expr) => {
                drawing(&mut h, &mut p, &mut gpu, $o, $s, $a)
            };
        }
        call!(ctx, 73, &[out]).unwrap();
        let device = memory::pointer(&h, out).unwrap();
        modern!(device, 17, &[1u64 << 34]).unwrap();
        assert_eq!(modern!(device, 18, &[]), Ok(1u64 << 34));
        let get = |fmt, output| [fmt, point, face, em, 7, 0, world, dpi, dpi, matrix, output];
        assert!(modern!(ctx, 113, &get(16, matrix + 4)).is_err());
        assert_eq!(
            modern!(ctx, 113, &get(48, out)),
            Err(Error::INVALID_ARGUMENT)
        );
        assert_eq!(
            modern!(ctx, 113, &get(32, out)),
            Err(dw::Error::NO_COLOR.into())
        );
        assert_eq!(memory::read::<24>(&h, matrix).unwrap(), [0; 24]);
        modern!(ctx, 113, &get(16, out)).unwrap();
        let image = memory::pointer(&h, out).unwrap();
        assert_eq!(h.interface(image).unwrap().interface(), Interface::D2dImage);
        assert_eq!(
            memory::read::<24>(&h, matrix).unwrap(),
            [2f32, 0., 0., 1., 7., 2.5]
                .map(f32::to_le_bytes)
                .as_flattened()
        );
        modern!(ctx, 113, &get(16, out)).unwrap();
        assert_eq!(
            h.interface(image).unwrap().id,
            h.interface(memory::pointer(&h, out).unwrap()).unwrap().id
        );
        call!(image, 2, &[]).unwrap();
        let iid = h.store(288, &Interface::D2dBitmap.iid());
        assert_eq!(call!(image, 0, &[iid, out]), Err(NO_INTERFACE));
        modern!(device, 17, &[0]).unwrap();
        call!(ctx, 74, &[target]).unwrap();
        call!(ctx, 48, &[]).unwrap();
        call!(ctx, 83, &[image, 0, 0, 1, 0]).unwrap();
        modern!(ctx, 111, &[16, point, run, 0, 1]).unwrap();
        call!(ctx, 49, &[0, 0]).unwrap();
        assert_eq!(gpu.0.len(), 2);
        assert_eq!(gpu.0[1].bounds[..2], [2., 1.5]);
        call!(ctx, 48, &[]).unwrap();
        modern!(ctx, 111, &[8, point, run, 0, 1]).unwrap();
        assert_eq!(call!(ctx, 49, &[0, 0]), Err(Error::INVALID_ARGUMENT));
    }
}

#[test]
fn svg_style_retains_brush_identity_and_validates_all_outputs_before_publication() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, mut gpu, ctx, _) = drawable(width);
        let out = h.base + 64;
        let dest = h.base + 112;
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut gpu, $o, $s, $a))
            };
        }
        drawing(&mut h, &mut p, &mut gpu, ctx, 108, &[out]).unwrap();
        let style = memory::pointer(&h, out).unwrap();
        call!(style, 5, &[out]).unwrap();
        assert_eq!(memory::pointer(&h, out).unwrap(), 0);
        let color = h.store(192, [1f32, 0., 0., 1.].map(f32::to_le_bytes).as_flattened());
        call!(ctx, 8, &[color, 0, out]).unwrap();
        let brush = memory::pointer(&h, out).unwrap();
        let id = h.interface(brush).unwrap().id;
        let dashes = h.store(224, [1f32, 2., 3.].map(f32::to_le_bytes).as_flattened());
        call!(style, 4, &[brush]).unwrap();
        let bits = |value: f32| u64::from(value.to_bits());
        call!(style, 6, &[brush, bits(2.), dashes, 3, bits(0.5)]).unwrap();
        call!(brush, 2, &[]).unwrap();
        h.store(224, &[0; 12]);
        assert_eq!(
            call!(style, 6, &[0, bits(1.), dashes, u64::MAX, 0]),
            Err(Error::INVALID_ARGUMENT)
        );
        assert_eq!(call!(style, 7, &[]), Ok(3));
        assert_eq!(
            call!(style, 8, &[out, dest, dest, 2, 0]),
            Err(Error::INVALID_ARGUMENT)
        );
        assert_eq!(memory::read::<12>(&h, dest).unwrap(), [0; 12]);
        call!(style, 8, &[out, dest, dest + 4, 2, dest + 12]).unwrap();
        let stroke = memory::pointer(&h, out).unwrap();
        assert_eq!(h.interface(stroke).unwrap().id, id);
        assert_eq!(
            memory::read::<16>(&h, dest).unwrap(),
            [2f32, 1., 2., 0.5].map(f32::to_le_bytes).as_flattened()
        );
        call!(style, 5, &[out]).unwrap();
        assert_eq!(
            h.interface(memory::pointer(&h, out).unwrap()).unwrap().id,
            id
        );
        call!(style, 4, &[0]).unwrap();
        call!(style, 5, &[out]).unwrap();
        assert_eq!(memory::pointer(&h, out).unwrap(), 0);
    }
}

fn svg_face() -> dw::FontFace {
    let xml=br#"<svg><g id="glyph2"><rect x="0" y="-500" width="500" height="500" fill="context-fill" fill-opacity="context-fill-opacity"/></g></svg>"#;
    let mut words = vec![0, 0, 10, 0, 0, 1, 2, 2, 0, 14, 0, xml.len() as u16];
    words.extend(
        xml.chunks(2)
            .map(|p| u16::from_be_bytes([p[0], *p.get(1).unwrap_or(&0)])),
    );
    super::face::face_with_table(*b"name", *b"SVG ", &words)
}

#[test]
fn svg_glyph_commands_keep_the_original_paint_and_apply_default_fill_only_when_needed() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, mut gpu, ctx, target) = drawable(width);
        let n = memory::pointer_bytes(&h);
        let out = h.base + 64;
        let matrix = h.base + 96;
        let font = svg_face();
        let em = font.metrics().units_per_em as f32 / 100.;
        let face = super::face::publish_face(&mut h, &mut p, font);
        let ids = h.store(192, &2u16.to_le_bytes());
        let mut header = face.to_le_bytes()[..n].to_vec();
        header.extend(em.to_le_bytes());
        header.extend(1u32.to_le_bytes());
        header.extend(&ids.to_le_bytes()[..n]);
        header.resize(4 * n + 16, 0);
        let run = h.store(224, &header);
        let point = u64::from(2f32.to_bits()) | (u64::from(8f32.to_bits()) << 32);
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut gpu, $o, $s, $a))
            };
        }
        macro_rules! modern {
            ($s:expr,$a:expr) => {
                drawing(&mut h, &mut p, &mut gpu, ctx, $s, $a)
            };
        }
        modern!(108, &[out]).unwrap();
        let style = memory::pointer(&h, out).unwrap();
        let red = h.store(288, [1f32, 0., 0., 1.].map(f32::to_le_bytes).as_flattened());
        let blue = h.store(320, [0f32, 0., 1., 1.].map(f32::to_le_bytes).as_flattened());
        call!(ctx, 8, &[red, 0, out]).unwrap();
        let default = memory::pointer(&h, out).unwrap();
        call!(ctx, 8, &[blue, 0, out]).unwrap();
        let paint = memory::pointer(&h, out).unwrap();
        call!(paint, 4, &[0.5f32.to_bits().into()]).unwrap();
        call!(style, 4, &[paint]).unwrap();
        let get = [
            point,
            face,
            em.to_bits().into(),
            2,
            0,
            0,
            default,
            style,
            0,
            matrix,
            out,
        ];
        modern!(114, &get).unwrap();
        let list = memory::pointer(&h, out).unwrap();
        assert_eq!(
            h.interface(list).unwrap().interface(),
            Interface::D2dCommandList
        );
        assert_eq!(
            memory::read::<24>(&h, matrix).unwrap(),
            [0.01f32, 0., 0., 0.01, 2., 8.]
                .map(f32::to_le_bytes)
                .as_flattened()
        );
        modern!(114, &get).unwrap();
        assert_eq!(
            h.interface(memory::pointer(&h, out).unwrap()).unwrap().id,
            h.interface(list).unwrap().id
        );
        call!(ctx, 74, &[target]).unwrap();
        call!(ctx, 48, &[]).unwrap();
        modern!(112, &[point, run, default, style, 0, 0]).unwrap();
        call!(style, 4, &[0]).unwrap();
        modern!(112, &[point, run, default, style, 0, 0]).unwrap();
        call!(paint, 8, &[red]).unwrap();
        call!(ctx, 30, &[matrix]).unwrap();
        call!(ctx, 83, &[list, 0, 0, 1, 0]).unwrap();
        call!(ctx, 49, &[0, 0]).unwrap();
        assert_eq!(gpu.0.len(), 3);
        for quad in &gpu.0 {
            assert_eq!(quad.bounds, [2., 3., 7., 8.]);
        }
        assert_eq!(gpu.0[0].color, [0., 0., 0.5, 0.5]);
        assert_eq!(gpu.0[1].color, [1., 0., 0., 1.]);
        assert_eq!(gpu.0[2].color, [0., 0., 0.5, 0.5]);
    }
}
