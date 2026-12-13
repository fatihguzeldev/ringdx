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
        call!(rect, 29, &[fill, 0, blue]).unwrap();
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
                call!(root, 28, &[key, kind, ptr, n - 1]),
                Err(Error::INVALID_ARGUMENT)
            );
            call!(root, 28, &[key, kind, ptr, n]).unwrap();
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
        call!(instance, 29, &[xlink, 1, id]).unwrap();
        assert_eq!(call!(instance, 19, &[xlink, 0]), Ok(1));
        assert_eq!(call!(instance, 19, &[href, 0]), Ok(1));
        call!(instance, 32, &[href, 0, scratch, 3]).unwrap();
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

#[test]
fn attribute_views_bind_once_follow_live_edits_and_keep_detached_clones_independent() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, mut gpu, ctx, target) = drawable(width);
        let out = h.base + 64;
        let scratch = h.base + 96;
        h.svg_stream = Some(
            br#"<svg><path d="M1 1 6 1 6 6Z" fill="red"/><polygon points="0 0 3 0 3 3"/></svg>"#
                .to_vec(),
        );
        let viewport = u64::from(16f32.to_bits()) | (u64::from(12f32.to_bits()) << 32);
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut gpu, $o, $s, $a))
            };
        }
        let Object::Canvas(value) = p.object(h.interface(ctx).unwrap()).unwrap().clone() else {
            panic!()
        };
        p.drawing_call(
            &mut h,
            &mut gpu,
            &value,
            115,
            memory::Arguments::new(&[100, viewport, out]),
        )
        .unwrap();
        let doc = memory::pointer(&h, out).unwrap();
        call!(doc, 7, &[out]).unwrap();
        let root = memory::pointer(&h, out).unwrap();
        call!(root, 10, &[out]).unwrap();
        let path = memory::pointer(&h, out).unwrap();
        call!(root, 11, &[out]).unwrap();
        let poly = memory::pointer(&h, out).unwrap();
        let fill = wide(&mut h, 160, "fill");
        let stroke = wide(&mut h, 176, "stroke");
        let d = wide(&mut h, 192, "d");
        let dash = wide(&mut h, 208, "stroke-dasharray");
        let points = wide(&mut h, 256, "points");
        let paint_iid = h.store(288, &Interface::D2dSvgPaint.iid());
        let path_iid = h.store(304, &Interface::D2dSvgPathData.iid());
        let attr_iid = h.store(320, &Interface::D2dSvgAttribute.iid());
        let blue = h.store(352, [0f32, 0., 1., 1.].map(f32::to_le_bytes).as_flattened());
        let values = h.store(384, [2f32, 3., 6., 5.].map(f32::to_le_bytes).as_flattened());
        let dashes = h.store(
            400,
            [1f32.to_bits(), 0, 5f32.to_bits(), 1]
                .map(u32::to_le_bytes)
                .as_flattened(),
        );
        let cmds = h.store(416, [1u32, 3].map(u32::to_le_bytes).as_flattened());
        assert_eq!(call!(path, 30, &[fill, path_iid, out]), Err(NO_INTERFACE));
        assert_eq!(memory::pointer(&h, out).unwrap(), 0);
        call!(path, 30, &[fill, paint_iid, out]).unwrap();
        let paint = memory::pointer(&h, out).unwrap();
        call!(paint, 4, &[out]).unwrap();
        assert_eq!(memory::pointer(&h, out).unwrap(), path);
        call!(paint, 5, &[out]).unwrap();
        let clone = memory::pointer(&h, out).unwrap();
        call!(clone, 4, &[out]).unwrap();
        assert_eq!(memory::pointer(&h, out).unwrap(), 0);
        assert_eq!(
            call!(poly, 27, &[fill, paint]),
            Err(Error::INVALID_ARGUMENT)
        );
        call!(poly, 27, &[fill, clone]).unwrap();
        call!(paint, 8, &[blue]).unwrap();
        call!(path, 31, &[fill, 1, scratch, 16]).unwrap();
        assert_eq!(
            memory::read::<16>(&h, scratch).unwrap(),
            memory::read::<16>(&h, blue).unwrap()
        );
        call!(clone, 9, &[scratch]).unwrap();
        assert_eq!(
            memory::read::<16>(&h, scratch).unwrap(),
            [1f32, 0., 0., 1.].map(f32::to_le_bytes).as_flattened()
        );
        call!(paint, 2, &[]).unwrap();
        call!(path, 30, &[fill, attr_iid, out]).unwrap();
        assert_eq!(memory::pointer(&h, out).unwrap(), paint);
        call!(path, 28, &[fill, 1, blue, 16]).unwrap();
        call!(paint, 4, &[out]).unwrap();
        assert_eq!(memory::pointer(&h, out).unwrap(), 0);
        call!(doc, 11, &[1, blue, 0, out]).unwrap();
        let brush = memory::pointer(&h, out).unwrap();
        call!(path, 27, &[stroke, brush]).unwrap();
        call!(path, 23, &[stroke]).unwrap();
        call!(brush, 4, &[out]).unwrap();
        assert_eq!(memory::pointer(&h, out).unwrap(), 0);
        call!(doc, 12, &[dashes, 2, out]).unwrap();
        let array = memory::pointer(&h, out).unwrap();
        call!(path, 27, &[dash, array]).unwrap();
        call!(array, 9, &[scratch, 2, 0]).unwrap();
        assert_eq!(
            memory::read::<16>(&h, scratch).unwrap(),
            memory::read::<16>(&h, dashes).unwrap()
        );
        call!(array, 8, &[values, 1, 1]).unwrap();
        call!(array, 7, &[dashes + 8, 1, 2]).unwrap();
        assert_eq!(call!(array, 11, &[]), Ok(3));
        call!(array, 10, &[scratch, 3, 0]).unwrap();
        assert_eq!(
            memory::read::<12>(&h, scratch).unwrap(),
            [1f32, 2., 5.].map(f32::to_le_bytes).as_flattened()
        );
        assert_eq!(call!(array, 6, &[4]), Err(Error::INVALID_ARGUMENT));
        call!(array, 6, &[1]).unwrap();
        assert_eq!(call!(array, 11, &[]), Ok(2));
        call!(doc, 13, &[values, 2, out]).unwrap();
        let collection = memory::pointer(&h, out).unwrap();
        call!(poly, 27, &[points, collection]).unwrap();
        assert_eq!(
            call!(collection, 7, &[values, 1, 3]),
            Err(Error::INVALID_ARGUMENT)
        );
        call!(collection, 7, &[values, 1, 2]).unwrap();
        call!(collection, 8, &[scratch, 1, 2]).unwrap();
        assert_eq!(
            memory::read::<8>(&h, scratch).unwrap(),
            memory::read::<8>(&h, values).unwrap()
        );
        assert_eq!(call!(collection, 9, &[]), Ok(3));
        call!(path, 30, &[d, path_iid, out]).unwrap();
        let original = memory::pointer(&h, out).unwrap();
        assert_eq!(call!(original, 9, &[]), Ok(6));
        assert_eq!(call!(original, 13, &[]), Ok(4));
        call!(original, 12, &[scratch, 4, 0]).unwrap();
        assert_eq!(
            memory::read::<16>(&h, scratch).unwrap(),
            [1u32, 3, 3, 0].map(u32::to_le_bytes).as_flattened()
        );
        call!(original, 14, &[1, out]).unwrap();
        let geometry = memory::pointer(&h, out).unwrap();
        call!(geometry, 19, &[scratch]).unwrap();
        assert_eq!(memory::read::<4>(&h, scratch).unwrap(), 3u32.to_le_bytes());
        call!(doc, 14, &[values, 4, cmds, 2, out]).unwrap();
        let new = memory::pointer(&h, out).unwrap();
        call!(path, 27, &[d, new]).unwrap();
        call!(original, 4, &[out]).unwrap();
        assert_eq!(memory::pointer(&h, out).unwrap(), 0);
        call!(new, 7, &[values, 2, 4]).unwrap();
        call!(new, 11, &[cmds + 4, 1, 2]).unwrap();
        assert_eq!(call!(new, 13, &[]), Ok(3));
        call!(doc, 9, &[200, 0]).unwrap();
        let xml = std::str::from_utf8(h.svg_stream.as_deref().unwrap()).unwrap();
        assert!(
            xml.contains("M 2 3L 6 5L 2 3") && xml.contains("stroke-dasharray=\"1 2\""),
            "{xml}"
        );
        call!(ctx, 74, &[target]).unwrap();
    }
}
