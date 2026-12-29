use super::*;
use crate::direct3d::retained::progressive::fixture::{payload, wrap};
use crate::directdraw::{CooperativeLevel, DirectDraw, SurfaceDesc, Version as DD};
use crate::graphics::PixelFormat;

fn word(h: &Guest, p: usize) -> u32 {
    u32::from_le_bytes(h.memory[p..p + 4].try_into().unwrap())
}
fn resume(p: &abi::Process, h: &mut Guest) -> Result<()> {
    let step = h.progressive_jobs.pop_front().unwrap();
    p.resume_progressive(h, step)
}

#[test]
fn guest_progressive_mesh_sources_detail_event_and_texture_ownership() -> Result<()> {
    let dd = DirectDraw::new(DD::V7);
    dd.set_cooperative_level(CooperativeLevel::Exclusive { window: 1 })?;
    let surface = dd.create_surface(SurfaceDesc::texture(2, 2, PixelFormat::Argb8888))?;
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        h.surface = Some(surface.clone());
        let p = abi::Process::default();
        let mut r = Recorder::default();
        macro_rules! call {
            ($this:expr,$slot:expr,$args:expr) => {
                p.invoke(&mut h, &mut r, $this, $slot, $args)
            };
        }
        macro_rules! get {($this:expr,$slot:expr,$($args:expr),*)=>{{
            call!($this,$slot,&[$($args,)*64])?;
            h.pointer(64)
        }}}
        p.direct3drm_create(&mut h, 64)?;
        let v1 = h.pointer(64);
        let mut iid = Class::Factory.iids()[1].to_be_bytes();
        iid[0..4].reverse();
        iid[4..6].reverse();
        iid[6..8].reverse();
        h.memory[80..96].copy_from_slice(&iid);
        let f = get!(v1, 0, 80);
        let pm = get!(f, 35,);
        assert_eq!(h.interface(pm)?.class, Class::ProgressiveMesh);
        assert_eq!(call!(pm, 15, &[112]), Err(Error::NOT_DONE_YET));
        assert_eq!(call!(pm, 12, &[128]), Err(Error::BAD_VALUE));
        assert_eq!(call!(pm, 23, &[1, 1, 1]), Err(Error::BAD_VALUE));
        h.memory[128..132].copy_from_slice(&32u32.to_le_bytes());
        call!(pm, 12, &[128])?;
        assert_eq!(word(&h, 156), 0);
        let high = if width == PointerWidth::Bits64 {
            1u64 << 40
        } else {
            0
        };
        let event = high + 9;
        call!(pm, 23, &[event, 3, 0])?;
        let data = wrap(&payload("live.ppm"), false);
        h.memory[1024..1024 + data.len()].copy_from_slice(&data);
        let size = h.size();
        h.memory[200..200 + size].copy_from_slice(&1024u64.to_le_bytes()[..size]);
        h.memory[200 + size..204 + size].copy_from_slice(&(data.len() as u32).to_le_bytes());
        h.memory[224..228].copy_from_slice(b"Fan\0");
        let texture = get!(v1, 18, 528);
        h.texture_result = Some(texture);
        call!(pm, 11, &[200, 224, 18, high + 7, high + 8])?;
        assert_eq!(
            h.texture_calls,
            [(high + 7, high + 8, "live.ppm".to_owned(), Version::V1)]
        );
        assert!(h.interface(texture).is_err());
        assert_eq!(*h.signals.borrow(), [event, event]);
        call!(pm, 12, &[128])?;
        assert_eq!(word(&h, 156), 29);
        assert_eq!(word(&h, 132), word(&h, 140));
        assert_eq!(word(&h, 144), 5);
        assert_eq!(word(&h, 148), 4);
        call!(pm, 19, &[112, 116])?;
        assert_eq!((word(&h, 112), word(&h, 116)), (1, 4));
        call!(pm, 20, &[112, 116])?;
        assert_eq!((word(&h, 112), word(&h, 116)), (3, 5));
        h.memory[112..116].fill(0xaa);
        assert!(call!(pm, 19, &[112, 4095]).is_err());
        assert_eq!(word(&h, 112), 0xaaaaaaaa);
        call!(pm, 21, &[112])?;
        assert_eq!(word(&h, 112), 1f32.to_bits());
        call!(pm, 22, &[0])?;
        call!(pm, 27, &[136])?;
        let dup = get!(pm, 25,);
        let snapshot = get!(pm, 24,);
        assert_eq!(h.interface(snapshot)?.class, Class::Mesh);
        call!(pm, 27, &[137])?;
        call!(dup, 28, &[112])?;
        assert_eq!(word(&h, 112), 136);
        call!(pm, 22, &[1f32.to_bits() as u64])?;
        call!(pm, 15, &[112])?;
        call!(dup, 16, &[116])?;
        assert_eq!((word(&h, 112), word(&h, 116)), (4, 3));
        call!(pm, 26, &[256])?;
        assert_eq!(word(&h, 276), 1f32.to_bits());
        call!(pm, 17, &[2])?;
        call!(pm, 21, &[112])?;
        assert_eq!(word(&h, 112), 0.5f32.to_bits());
        call!(pm, 18, &[3])?;
        assert_eq!(call!(pm, 18, &[6]), Err(Error::REQUEST_TOO_LARGE));
        assert_eq!(call!(pm, 18, &[2]), Err(Error::REQUEST_TOO_SMALL));

        h.file = Some(wrap(&payload(""), false));
        call!(pm, 23, &[event + 1, 3, 0])?;
        call!(pm, 11, &[576, 0, 0x404, 0, 0])?;
        resume(&p, &mut h)?;
        resume(&p, &mut h)?;
        call!(pm, 12, &[128])?;
        assert_eq!(word(&h, 156), 21);
        call!(pm, 14, &[0])?;
        call!(pm, 12, &[128])?;
        assert_eq!(word(&h, 152), Error::LOAD_ABORTED.0);
        let retained = get!(pm, 24,);
        let interrupted = get!(pm, 25,);
        call!(interrupted, 19, &[112, 116])?;
        assert_eq!((word(&h, 112), word(&h, 116)), (1, 1));
        call!(pm, 23, &[event + 2, 3, 0])?;
        call!(pm, 11, &[592, 0, 0x401, 0, 0])?;
        assert_eq!(resume(&p, &mut h), Err(Error::LOAD_ABORTED));
        call!(pm, 13, &[1f32.to_bits() as u64])?;
        resume(&p, &mut h)?;
        resume(&p, &mut h)?;
        call!(pm, 12, &[128])?;
        assert_eq!(word(&h, 156), 5);
        assert_eq!(call!(pm, 18, &[4]), Err(Error::PENDING));
        call!(pm, 12, &[128])?;
        assert_eq!(word(&h, 156), 21);
        resume(&p, &mut h)?;
        call!(pm, 16, &[112])?;
        assert_eq!(word(&h, 112), 4);
        assert_eq!(
            *h.signals.borrow(),
            [event, event, event + 1, event + 1, event + 2, event + 2]
        );
        call!(pm, 12, &[128])?;
        assert_eq!(word(&h, 156), 29);
        h.memory[300..311].copy_from_slice(b"triangle.x\0");
        call!(pm, 23, &[event + 3, 2, 0])?;
        h.file = Some(payload(""));
        h.file.as_mut().unwrap().pop();
        assert_eq!(call!(pm, 11, &[300, 0, 0, 0, 0]), Err(Error::BAD_PM_DATA));
        call!(pm, 12, &[128])?;
        assert_eq!(word(&h, 152), Error::BAD_PM_DATA.0);
        assert_eq!(word(&h, 156), 2);
        assert_eq!(h.signals.borrow().last(), Some(&(event + 3)));
        call!(pm, 23, &[event + 4, 1, 0])?;
        call!(pm, 11, &[576, 0, 0x404, 0, 0])?;
        call!(pm, 14, &[0])?;
        assert_eq!(h.signals.borrow().last(), Some(&(event + 4)));
        assert_eq!(call!(pm, 24, &[64]), Err(Error::NOT_ENOUGH_DATA));
        assert_eq!(resume(&p, &mut h), Err(Error::LOAD_ABORTED));
        call!(pm, 11, &[576, 0, 0x404, 0, 0])?;
        for ptr in [interrupted, retained, snapshot, dup, pm, f, v1] {
            call!(ptr, 2, &[])?;
        }
        assert_eq!(resume(&p, &mut h), Err(Error::LOAD_ABORTED));
        assert!(h.views.iter().all(Option::is_none));
    }
    Ok(())
}
