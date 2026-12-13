use super::*;
use crate::direct2d::{self as d2, effects::Kind};

#[test]
fn color_contexts_preserve_source_identity_across_effect_properties() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, mut gpu, ctx, _) = drawable(width);
        let out = h.base + 64;
        let result = h.base + 192;
        let n = memory::pointer_bytes(&h) as u64;
        let mut desc = [0.64f32, 0.33, 0.3, 0.6, 0.15, 0.06, 0.95046, 1.08906]
            .map(f32::to_le_bytes)
            .as_flattened()
            .to_vec();
        desc.extend_from_slice(&2u32.to_le_bytes());
        let input = h.store(128, &desc);
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut gpu, $o, $s, $a))
            };
        }
        // Context5 remains private until both SVG slots are available.
        let Object::Canvas(value) = p.object(h.interface(ctx).unwrap()).unwrap().clone() else {
            panic!()
        };
        macro_rules! create {
            ($s:expr,$a:expr) => {{
                let args = memory::Arguments::new($a);
                args.count(Interface::D2dDeviceContext5.signature($s).unwrap().args as usize - 1)
                    .unwrap();
                p.drawing_call(&mut h, &mut gpu, &value, $s, args)
            }};
        }
        let params = [input, out];
        create!(118, &params).unwrap();
        let simple = memory::pointer(&h, out).unwrap();
        assert_eq!(call!(simple, 4, &[]), Ok(0));
        assert_eq!(call!(simple, 5, &[]), Ok(0));
        assert_eq!(call!(simple, 7, &[]), Ok(1));
        assert_eq!(call!(simple, 8, &[]), Ok(u32::MAX.into()));
        h.store(160, &3u32.to_le_bytes());
        assert_eq!(create!(118, &params), Err(Error::INVALID_ARGUMENT));
        assert_eq!(memory::pointer(&h, out).unwrap(), simple);
        call!(simple, 9, &[result]).unwrap();
        assert_eq!(memory::read::<36>(&h, result).unwrap().as_slice(), desc);
        let params = [12, out];
        create!(117, &params).unwrap();
        let dxgi = memory::pointer(&h, out).unwrap();
        assert_eq!(call!(dxgi, 7, &[]), Ok(2));
        assert_eq!(call!(dxgi, 8, &[]), Ok(12));
        assert_eq!(
            call!(dxgi, 9, &[result]),
            Err(d2::Error::UNSUPPORTED.into())
        );
        assert_eq!(memory::read::<36>(&h, result).unwrap().as_slice(), desc);
        let clsid = h.store(256, &Kind::ColorManagement.clsid());
        call!(ctx, 63, &[clsid, result]).unwrap();
        let effect = memory::pointer(&h, result).unwrap();
        call!(effect, 9, &[0, 18, out, n]).unwrap();
        call!(effect, 11, &[0, 18, out, n]).unwrap();
        let source = memory::pointer(&h, out).unwrap();
        assert_eq!(
            h.interface(source).unwrap().id,
            h.interface(dxgi).unwrap().id
        );
        let iid = h.store(280, &Interface::D2dColorContext1.iid());
        call!(ctx, 59, &[1, 0, 0, out]).unwrap();
        let srgb = memory::pointer(&h, out).unwrap();
        call!(srgb, 0, &[iid, out]).unwrap();
        let legacy = memory::pointer(&h, out).unwrap();
        assert_eq!(call!(legacy, 7, &[]), Ok(0));
        assert_eq!(call!(legacy, 8, &[]), Ok(u32::MAX.into()));
    }
}
