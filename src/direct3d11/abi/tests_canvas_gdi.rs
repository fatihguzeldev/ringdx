use super::*;
use crate::directwrite as dw;
use std::cell::Cell;

struct Dc {
    pixels: Vec<u8>,
    size: [u32; 2],
    observed: Rc<Cell<u32>>,
}

impl Drop for Dc {
    fn drop(&mut self) {
        let count = self
            .pixels
            .chunks_exact(4)
            .filter(|p| p[2] > 0 && p[0] == 0 && p[1] == 0 && p[3] == 0)
            .count();
        self.observed.set(count as u32);
    }
}

impl dw::BitmapDc for Dc {
    fn handle(&self) -> u64 {
        42
    }
    fn size(&self) -> [u32; 2] {
        self.size
    }
    fn resize(&mut self, size: [u32; 2]) -> dw::Result<()> {
        if size.iter().any(|&v| v > 64) {
            return Err(dw::Error::OUT_OF_MEMORY);
        }
        self.size = size;
        self.pixels = vec![0; (size[0] * size[1] * 4) as usize];
        Ok(())
    }
    fn bitmap(&mut self) -> dw::Result<dw::BitmapRenderTarget<'_>> {
        dw::BitmapRenderTarget::new(
            &mut self.pixels,
            self.size.map(|v| v as i32),
            self.size[0] as usize * 4,
            false,
        )
    }
}

impl dw::GdiHost for Guest {
    fn font_from_dc(&self, dc: u64) -> dw::Result<dw::FontFace> {
        if dc != 18 {
            return Err(dw::Error::INVALID_ARGUMENT);
        }
        dw::FontFace::from_bytes(font_test_data::AHEM, 0)
    }
    fn create_bitmap_dc(
        &mut self,
        compatible: u64,
        size: [u32; 2],
    ) -> dw::Result<Box<dyn dw::BitmapDc>> {
        if compatible != 0 && compatible != 18 {
            return Err(dw::Error::INVALID_ARGUMENT);
        }
        let mut dc = Dc {
            pixels: vec![],
            size: [0; 2],
            observed: self.gdi.clone().unwrap(),
        };
        dw::BitmapDc::resize(&mut dc, size)?;
        Ok(Box::new(dc))
    }
}

#[test]
fn logfont_queries_work_without_handles_and_dib_borrows_end_before_release() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, f) = writing(width);
        let n = memory::pointer_bytes(&h);
        let out = h.base + 32;
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut Backend, $o, $s, $a))
            };
        }
        macro_rules! object {
            ($o:expr,$s:expr,$a:expr) => {{
                call!($o, $s, $a).unwrap();
                memory::pointer(&h, out).unwrap()
            }};
        }
        let gdi = object!(f, 17, &[out]);
        assert_eq!(object!(f, 17, &[out]), gdi);
        let log = h.store(96, &[0; 92]);
        h.store(112, &400u32.to_le_bytes());
        wide(&mut h, 124, "Sample");
        let font = object!(gdi, 3, &[log, out]);
        let face = object!(font, 13, &[out]);
        let dest = h.base + 200;
        call!(gdi, 4, &[font, dest, out]).unwrap();
        assert_eq!(memory::read::<4>(&h, out).unwrap(), 1u32.to_le_bytes());
        assert_eq!(
            memory::read::<4>(&h, dest + 16).unwrap(),
            400u32.to_le_bytes()
        );
        call!(gdi, 9, &[face, dest]).unwrap();
        call!(gdi, 10, &[font, dest + 24]).unwrap();
        assert_eq!(
            memory::read::<24>(&h, dest).unwrap(),
            memory::read::<24>(&h, dest + 24).unwrap()
        );
        let system = object!(f, 35, &[out]);
        let matched = object!(gdi, 11, &[log, system, out]);
        assert_eq!(call!(matched, 3, &[]), Ok(1));
        let custom = object!(f, 37, &[system, out]);
        let other = object!(gdi, 8, &[log, custom, out]);
        call!(gdi, 4, &[other, dest, out]).unwrap();
        assert_eq!(memory::read::<4>(&h, out).unwrap(), 0u32.to_le_bytes());
        wide(&mut h, 124, "No such family");
        assert_eq!(call!(gdi, 3, &[log, out]), Err(dw::Error::NO_FONT.into()));
        assert_eq!(memory::pointer(&h, out).unwrap(), 0);
        assert_eq!(call!(gdi, 6, &[18, out]), Err(NOT_IMPLEMENTED));
        assert_eq!(call!(gdi, 7, &[0, 16, 16, out]), Err(NOT_IMPLEMENTED));
        let observed = Rc::new(Cell::new(0));
        h.gdi = Some(observed.clone());
        assert_eq!(call!(gdi, 6, &[19, out]), Err(Error::INVALID_ARGUMENT));
        let face = object!(gdi, 6, &[18, out]);
        let bitmap = object!(gdi, 7, &[18, 8, 8, out]);
        assert_eq!(call!(bitmap, 4, &[]), Ok(42));
        call!(bitmap, 10, &[16, 16]).unwrap();
        assert_eq!(call!(bitmap, 10, &[120, 12]), Err(Error::OUT_OF_MEMORY));
        call!(bitmap, 9, &[out]).unwrap();
        assert_eq!(
            memory::read::<8>(&h, out).unwrap(),
            [16, 0, 0, 0, 16, 0, 0, 0]
        );
        assert_eq!(call!(bitmap, 6, &[0]), Err(Error::INVALID_ARGUMENT));
        call!(bitmap, 6, &[u64::from(1.25f32.to_bits())]).unwrap();
        assert_eq!(call!(bitmap, 5, &[]), Ok(1.25f32.to_bits().into()));
        call!(bitmap, 12, &[1]).unwrap();
        assert_eq!(call!(bitmap, 11, &[]), Ok(1));
        let params = object!(f, 10, &[out]);
        let id = dw::FontFace::from_bytes(font_test_data::AHEM, 0)
            .unwrap()
            .glyph_index('A');
        let ids = h.store(300, &id.to_le_bytes());
        let mut run = face.to_le_bytes()[..n].to_vec();
        run.extend(16f32.to_le_bytes());
        run.extend(1u32.to_le_bytes());
        run.extend(&ids.to_le_bytes()[..n]);
        run.resize(4 * n + 16, 0);
        let run = h.store(320, &run);
        let bits = |x: f32| u64::from(x.to_bits());
        call!(
            bitmap,
            3,
            &[bits(-1.), bits(12.), 0, run, params, 255, dest]
        )
        .unwrap();
        assert!(i32::from_le_bytes(memory::read(&h, dest).unwrap()) < 0);
        assert_eq!(observed.get(), 0);
        assert_eq!(call!(bitmap, 2, &[]), Ok(0));
        assert!(observed.get() > 0);
    }
}
