use super::*;
use crate::direct2d::{self as d2, metafile as gdi};

struct Parsed(Vec<gdi::Record>);
impl gdi::Source for Parsed {
    fn description(&self) -> gdi::Description {
        gdi::Description {
            dpi: [120., 144.],
            bounds: [1., 1., 7., 5.],
            source_bounds: [10., 20., 13., 22.],
        }
    }
    fn records(&self) -> &[gdi::Record] {
        &self.0
    }
    fn record(&self, device: &d2::Device, list: &mut d2::CommandList) -> d2::Result<()> {
        list.record(d2::Command::Fill(
            self.description().source_bounds,
            [0.; 2],
            device.create_solid_color_brush([1.; 4]),
        ))
    }
}

pub(in super::super) struct Sink<'a>(
    pub(in super::super) &'a mut Vec<u32>,
    pub(in super::super) bool,
);
impl gdi::Sink for Sink<'_> {
    fn process_record(&mut self, record: &gdi::Record) -> d2::Result<()> {
        assert_eq!(&*record.data, &[record.kind as u8]);
        assert_eq!(record.flags, record.kind << 8);
        self.0.push(record.kind);
        if self.1 && record.kind == 2 {
            return Err(d2::Error::INVALID_ARGUMENT);
        }
        Ok(())
    }
}

#[test]
fn parsed_metafile_retains_source_streams_until_error_and_plays_both_overloads() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, mut gpu, ctx, bitmap) = drawable(width);
        let out = h.base + 64;
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut gpu, $o, $s, $a))
            };
        }
        call!(ctx, 3, &[out]).unwrap();
        let factory = memory::pointer(&h, out).unwrap();
        assert_eq!(call!(factory, 21, &[67, out]), Err(NOT_IMPLEMENTED));
        let parser = Rc::new(Parsed(
            (1..=3)
                .map(|kind| gdi::Record {
                    kind,
                    flags: kind << 8,
                    data: Rc::from([kind as u8]),
                })
                .collect(),
        ));
        let weak = Rc::downgrade(&parser);
        h.metafile = Some(parser);
        call!(factory, 21, &[67, out]).unwrap();
        h.metafile = None;
        let file = memory::pointer(&h, out).unwrap();
        assert!(weak.upgrade().is_some());
        assert_eq!(
            h.interface(file).unwrap().interface(),
            Interface::D2dGdiMetafile1
        );
        call!(file, 3, &[out]).unwrap();
        assert_eq!(
            h.interface(memory::pointer(&h, out).unwrap()).unwrap().id,
            h.interface(factory).unwrap().id
        );
        for (slot, expected) in [(5, [1f32, 1., 7., 5.]), (7, [10., 20., 13., 22.])] {
            call!(file, slot, &[out]).unwrap();
            assert_eq!(
                memory::read::<16>(&h, out).unwrap(),
                expected.map(f32::to_le_bytes).as_flattened()
            );
        }
        assert!(call!(file, 6, &[out, out]).is_err());
        call!(file, 6, &[out, out + 4]).unwrap();
        assert_eq!(
            memory::read::<8>(&h, out).unwrap(),
            [120f32, 144.].map(f32::to_le_bytes).as_flattened()
        );
        assert_eq!(
            call!(file, 4, &[72]),
            Err(d2::Error::INVALID_ARGUMENT.into())
        );
        assert_eq!(h.metafile_records, [1, 2]);
        h.metafile_records.clear();
        call!(file, 4, &[71]).unwrap();
        assert_eq!(h.metafile_records, [1, 2, 3]);
        let point = h.store(256, [1f32, 2.].map(f32::to_le_bytes).as_flattened());
        let dst = h.store(
            288,
            [8f32, 1., 12., 5.].map(f32::to_le_bytes).as_flattened(),
        );
        let src = h.store(
            320,
            [11f32, 20., 13., 22.].map(f32::to_le_bytes).as_flattened(),
        );
        call!(ctx, 74, &[bitmap]).unwrap();
        call!(ctx, 48, &[]).unwrap();
        call!(ctx, 84, &[file, point]).unwrap();
        super::modern::drawing(&mut h, &mut p, &mut gpu, ctx, 104, &[file, dst, src]).unwrap();
        call!(ctx, 49, &[0, 0]).unwrap();
        assert_eq!(gpu.0.len(), 2);
        assert_eq!(gpu.0[0].bounds, [1., 2., 7., 6.]);
        assert_eq!(gpu.0[1].clip, [8., 1., 12., 5.]);
        call!(file, 2, &[]).unwrap();
        assert!(weak.upgrade().is_none());
    }
}
