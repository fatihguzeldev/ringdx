use super::*;

impl D2dSvgStreams for Guest {
    fn read_svg(&mut self, stream: u64, limit: usize) -> Result<Vec<u8>> {
        if stream != 100 {
            return Err(POINTER);
        }
        let bytes = self.svg_stream.as_mut().unwrap();
        if bytes.len() > limit {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(std::mem::take(bytes))
    }
    fn write_svg(&mut self, stream: u64, xml: &[u8]) -> Result<()> {
        if stream != 200 {
            return Err(POINTER);
        }
        self.svg_stream.as_mut().unwrap().extend_from_slice(xml);
        Ok(())
    }
}

#[test]
fn guest_streams_mutate_one_ordered_svg_tree_and_draw_from_immutable_snapshots() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, mut gpu, ctx, target) = drawable(width);
        let out = h.base + 64;
        let scratch = h.base + 96;
        let xml=br#"<svg><rect id="r" x="1" y="2" width="5" height="3" style="fill:red;stroke:inherit"/></svg>"#;
        let viewport = u64::from(16f32.to_bits()) | (u64::from(12f32.to_bits()) << 32);
        let create = [100, viewport, out];
        // Keep Context5 private until all attribute overloads are available.
        let Object::Canvas(value) = p.object(h.interface(ctx).unwrap()).unwrap().clone() else {
            panic!()
        };
        macro_rules! context {
            ($s:expr,$a:expr) => {{
                let args = memory::Arguments::new($a);
                args.count(Interface::D2dDeviceContext5.signature($s).unwrap().args as usize - 1)
                    .unwrap();
                p.drawing_call(&mut h, &mut gpu, &value, $s, args)
            }};
        }
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut gpu, $o, $s, $a))
            };
        }
        assert_eq!(context!(115, &create), Err(NOT_IMPLEMENTED));
        h.svg_stream = Some(xml.to_vec());
        let invalid = [100, viewport, 0];
        assert!(context!(115, &invalid).is_err());
        assert_eq!(h.svg_stream.as_deref(), Some(xml.as_slice()));
        context!(115, &create).unwrap();
        let doc = memory::pointer(&h, out).unwrap();
        assert_eq!(call!(doc, 5, &[scratch]), Ok(scratch));
        assert_eq!(
            memory::read::<8>(&h, scratch).unwrap(),
            viewport.to_le_bytes()
        );
        call!(doc, 7, &[out]).unwrap();
        let root = memory::pointer(&h, out).unwrap();
        call!(root, 10, &[out]).unwrap();
        let rect = memory::pointer(&h, out).unwrap();
        let id = wide(&mut h, 160, "r");
        call!(doc, 8, &[id, out]).unwrap();
        assert_eq!(memory::pointer(&h, out).unwrap(), rect);
        let fill = wide(&mut h, 176, "fill");
        let blue = wide(&mut h, 192, "blue");
        let stroke = wide(&mut h, 224, "stroke");
        assert_eq!(call!(rect, 19, &[stroke, scratch]), Ok(1));
        assert_eq!(memory::read::<4>(&h, scratch).unwrap(), 1u32.to_le_bytes());
        call!(rect, 23, &[stroke]).unwrap();
        assert_eq!(call!(rect, 20, &[]), Ok(6));
        call!(ctx, 74, &[target]).unwrap();
        call!(ctx, 48, &[]).unwrap();
        let draw = [doc];
        context!(116, &draw).unwrap();
        call!(rect, 27, &[fill, 0, blue]).unwrap();
        context!(116, &draw).unwrap();
        call!(ctx, 49, &[0, 0]).unwrap();
        assert_eq!(gpu.0.first().unwrap().color, [1., 0., 0., 1.]);
        assert_eq!(gpu.0.last().unwrap().color, [0., 0., 1., 1.]);
        assert_eq!(call!(doc, 9, &[111, rect]), Err(POINTER));
        call!(doc, 9, &[200, rect]).unwrap();
        let stream = std::str::from_utf8(h.svg_stream.as_deref().unwrap()).unwrap();
        assert!(
            stream.starts_with("<rect ") && stream.contains("fill=\"blue\""),
            "{stream}"
        );
        call!(doc, 10, &[100, out]).unwrap();
        let detached = memory::pointer(&h, out).unwrap();
        assert_ne!(rect, detached);
        call!(detached, 4, &[out]).unwrap();
        assert_eq!(memory::pointer(&h, out).unwrap(), 0);
        assert_eq!(call!(root, 15, &[detached]), Err(Error::INVALID_ARGUMENT));
        call!(root, 16, &[detached, rect]).unwrap();
        call!(doc, 8, &[id, out]).unwrap();
        assert_eq!(memory::pointer(&h, out).unwrap(), detached);
        call!(doc, 2, &[]).unwrap();
        call!(detached, 4, &[out]).unwrap();
        assert_eq!(memory::pointer(&h, out).unwrap(), doc);
        for (name, kind, data) in [
            ("opacity", 0, &[0.75f32.to_bits()][..]),
            ("color", 1, &[0.25f32, 0.5, 0.875, 0.6].map(f32::to_bits)),
            ("fill-rule", 2, &[1]),
            ("display", 3, &[0]),
            ("overflow", 4, &[1]),
            ("stroke-linecap", 5, &[2]),
            ("stroke-linejoin", 6, &[3]),
            ("visibility", 7, &[0]),
            (
                "transform",
                8,
                &[1f32, 0., 0., 1., 3., 6.].map(f32::to_bits),
            ),
            ("clipPathUnits", 9, &[1]),
            ("spreadMethod", 10, &[2]),
            ("preserveAspectRatio", 11, &[1, 5, 1]),
            ("viewBox", 12, &[0f32, 0., 16., 12.].map(f32::to_bits)),
            ("width", 13, &[80f32.to_bits(), 1]),
        ] {
            let key = wide(&mut h, 320, name);
            let bytes = data
                .iter()
                .flat_map(|v| v.to_le_bytes())
                .collect::<Vec<_>>();
            let ptr = h.store(400, &bytes);
            let n = bytes.len() as u64;
            assert_eq!(
                call!(root, 30, &[key, kind, ptr, n - 1]),
                Err(Error::INVALID_ARGUMENT)
            );
            call!(root, 30, &[key, kind, ptr, n]).unwrap();
            call!(root, 31, &[key, kind, scratch, n]).unwrap();
            assert_eq!(
                memory::read_vec(&h, scratch, bytes.len()).unwrap(),
                bytes,
                "{name}"
            );
        }
        let tag = wide(&mut h, 320, "use");
        call!(root, 18, &[tag, out]).unwrap();
        let instance = memory::pointer(&h, out).unwrap();
        let xlink = wide(&mut h, 336, "xlink:href");
        let href = wide(&mut h, 368, "href");
        call!(instance, 27, &[xlink, 1, id]).unwrap();
        assert_eq!(call!(instance, 19, &[xlink, 0]), Ok(1));
        assert_eq!(call!(instance, 19, &[href, 0]), Ok(1));
        call!(instance, 28, &[href, 0, scratch, 3]).unwrap();
        assert_eq!(
            memory::read::<6>(&h, scratch).unwrap(),
            [35, 0, 114, 0, 0, 0]
        );
        call!(instance, 23, &[xlink]).unwrap();
        assert_eq!(call!(instance, 19, &[href, 0]), Ok(0));
        let title = wide(&mut h, 240, "title");
        let empty = wide(&mut h, 260, "");
        call!(root, 18, &[title, out]).unwrap();
        let title = memory::pointer(&h, out).unwrap();
        call!(title, 18, &[empty, out]).unwrap();
        let text = memory::pointer(&h, out).unwrap();
        let message = wide(&mut h, 280, "< & 🎨");
        call!(text, 24, &[message, 6]).unwrap();
        assert_eq!(call!(text, 26, &[]), Ok(6));
        call!(doc, 9, &[200, 0]).unwrap();
        assert!(
            std::str::from_utf8(h.svg_stream.as_deref().unwrap())
                .unwrap()
                .contains("<title>&lt; &amp; 🎨</title>")
        );
    }
}
