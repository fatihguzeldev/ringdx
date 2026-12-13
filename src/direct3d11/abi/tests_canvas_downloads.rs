use super::*;
use crate::directwrite as dw;
use std::cell::Cell;
type Reply = Box<dyn FnOnce(dw::Result<Vec<u8>>)>;
#[derive(Default)]
pub(in super::super) struct Source {
    pending: RefCell<Vec<(std::ops::Range<u64>, Reply)>>,
    signals: Cell<u32>,
}
impl DwriteEvent for Source {
    fn handle(&self) -> u64 {
        17
    }
    fn signal(&self) {
        self.signals.set(self.signals.get() + 1);
    }
}
impl dw::RemoteSource for Source {
    fn metadata(&self) -> dw::RemoteMetadata {
        dw::RemoteMetadata {
            size: font_test_data::AHEM.len() as u64,
            validator: 77,
        }
    }
    fn fetch(&self, validator: u64, range: std::ops::Range<u64>, complete: Reply) {
        assert_eq!(validator, 77);
        self.pending.borrow_mut().push((range, complete));
    }
}
impl Source {
    fn finish(&self) {
        let (range, complete) = self.pending.borrow_mut().remove(0);
        complete(Ok(font_test_data::AHEM
            [range.start as usize..range.end as usize]
            .to_vec()));
    }
}

#[test]
fn explicit_remote_file_transitions_through_stream_and_face_downloads() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, f) = writing(width);
        let out = h.base + 32;
        let iid = h.store(96, &Interface::WriteFactory5.iid());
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
        let f = object!(f, 0, &[iid, out]);
        let loader = object!(f, 45, &[0, 0, out]);
        call!(f, 13, &[loader]).unwrap();
        let base = wide(&mut h, 128, "https://example.invalid/");
        let denied = wide(&mut h, 192, "denied.ttf");
        assert_eq!(
            call!(loader, 6, &[f, base, denied, out]),
            Err(dw::Error::FILE_NOT_FOUND.into())
        );
        let url = wide(&mut h, 192, "permitted.ttf");
        let file = object!(loader, 6, &[f, base, url, out]);
        let key = object!(file, 3, &[out, out + 8]);
        assert_eq!(
            call!(loader, 3, &[key, 4, out]),
            Err(dw::Error::REMOTE_FONT.into())
        );
        let stream = object!(loader, 4, &[key, 4, out]);
        let reference = object!(f, 33, &[file, 0, 0, out]);
        assert_eq!(
            call!(reference, 3, &[out]),
            Err(dw::Error::REMOTE_FONT.into())
        );
        assert!(h.remote.pending.borrow().is_empty());
        let operation = h.store(256, &[0; 16]);
        let fragments = h.store(272, [0u64, 16, 8, 24].map(u64::to_le_bytes).as_flattened());
        let op = object!(stream, 10, &[operation, fragments, 2, out]);
        assert_eq!(h.remote.pending.borrow()[0].0, 0..32);
        assert_eq!(call!(op, 3, &[]), Ok(17));
        assert_eq!(call!(op, 4, &[]), Err(Error(0x8000000a)));
        h.remote.finish();
        assert_eq!(h.remote.signals.get(), 1);
        assert_eq!(call!(op, 4, &[]), Ok(0));
        assert_eq!(call!(stream, 9, &[]), Ok(1));
        assert_eq!(call!(reference, 9, &[]), Ok(32));
        call!(stream, 8, &[2, 48, out, out + 8]).unwrap();
        assert_eq!(u64::from_le_bytes(memory::read(&h, out + 8).unwrap()), 30);
        call!(file, 2, &[]).unwrap();
        let region = object!(stream, 3, &[out, 4, 8, out + 8]);
        assert_eq!(
            memory::read::<8>(&h, region).unwrap(),
            font_test_data::AHEM[4..12]
        );
        let queue = object!(f, 39, &[out]);
        call!(reference, 13, &[]).unwrap();
        assert_eq!(call!(queue, 5, &[]), Ok(0));
        assert_eq!(call!(queue, 6, &[0]), Ok(0));
        assert_eq!(call!(queue, 5, &[]), Ok(1));
        assert_eq!(
            h.remote.pending.borrow()[0].0,
            32..font_test_data::AHEM.len() as u64
        );
        h.remote.finish();
        assert_eq!(call!(queue, 8, &[]), Ok(1));
        assert_eq!(call!(stream, 9, &[]), Ok(2));
        assert_eq!(call!(reference, 12, &[]), Ok(2));
        assert_eq!(
            memory::read::<8>(&h, region).unwrap(),
            font_test_data::AHEM[4..12]
        );
        call!(reference, 3, &[out]).unwrap();
        call!(stream, 2, &[]).unwrap();
        assert!(!h.mapped);
    }
}

#[test]
fn system_expiration_is_shared_across_views_and_signaled_once_per_replacement() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, base) = writing(width);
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
        let iid = h.store(96, &Interface::WriteFactory7.iid());
        let f = object!(base, 0, &[iid, out]);
        let set = object!(f, 55, &[0, out]);
        let collection = object!(f, 56, &[0, 0, out]);
        let custom = object!(f, 52, &[set, 0, out]);
        let subset = object!(set, 14, &[out]);
        assert_eq!(call!(custom, 13, &[]), Ok(0));
        assert_eq!(call!(subset, 26, &[]), Ok(0));
        assert_eq!(call!(set, 26, &[]), Ok(17));
        assert_eq!(call!(collection, 13, &[]), Ok(17));
        assert_eq!(h.remote.signals.get(), 0);
        let next = dw::FontCollection::default();
        p.refresh_system_fonts(next.clone());
        assert_eq!(h.remote.signals.get(), 1);
        assert_eq!(call!(set, 3, &[]), Ok(1));
        let empty = object!(f, 55, &[0, out]);
        assert_eq!(call!(empty, 3, &[]), Ok(0));
        p.refresh_system_fonts(next);
        p.refresh_system_fonts(Default::default());
        assert_eq!(h.remote.signals.get(), 1);
        assert_eq!(call!(empty, 26, &[]), Ok(17));
        assert_eq!(h.remote.signals.get(), 2);
        assert_eq!(call!(empty, 26, &[]), Ok(17));
        assert_eq!(h.remote.signals.get(), 2);
    }
}
