use super::*;
use crate::direct3d::retained::{Direct3DRMCreate, Pixels, TextureDownsample, TextureValidation};
use crate::directdraw::{
    Access, CooperativeLevel, DirectDraw, Surface, SurfaceDesc, Version as DD,
};
use crate::graphics::{PixelFormat, Rect};
use std::{cell::Cell, rc::Rc};

struct Textures {
    guest: Guest,
    snapshot: Option<Pixels>,
    deny: Rc<Cell<bool>>,
    calls: Rc<Cell<usize>>,
    validations: Rc<Cell<usize>>,
    held: Option<Surface>,
}
impl xfile::Files for Textures {}
impl Host for Textures {
    fn pointer_width(&self) -> PointerWidth {
        self.guest.width
    }
    fn read(&self, p: u64, b: &mut [u8]) -> Result<()> {
        self.guest.read(p, b)
    }
    fn interface(&self, p: u64) -> Result<Interface> {
        self.guest.interface(p)
    }
    fn publish(&mut self, w: &[Write<'_>]) -> Result<()> {
        self.guest.publish(w)
    }
    fn retire(&mut self, id: ObjectId) {
        self.guest.retire(id)
    }
    fn surface(&self, d: u64, dd: u64, s: u64) -> Result<Surface> {
        self.guest.surface(d, dd, s)
    }
    fn texture_draw(&self) -> Result<DirectDraw> {
        Ok(self.guest.surface.as_ref().unwrap().creator())
    }
    fn publish_surface(&mut self, out: u64, s: Surface) -> Result<()> {
        self.publish(&[Write::Bytes(
            out,
            &528u64.to_le_bytes()[..self.guest.size()],
        )])?;
        assert_eq!(s.version(), DD::V1);
        self.held = Some(s);
        Ok(())
    }
    fn texture_resource(
        &mut self,
        module: u64,
        name: abi::ResourceName,
        kind: abi::ResourceName,
    ) -> Result<Pixels> {
        assert_eq!(module, self.high() + 71);
        assert_eq!(name, abi::ResourceName::Name("tile".to_owned()));
        assert_eq!(kind, abi::ResourceName::Id(2));
        Ok(Pixels {
            width: 2,
            height: 2,
            argb: vec![55; 4],
        })
    }
    fn texture_image(&mut self, _: ObjectId, pixels: Pixels) -> Result<u64> {
        self.snapshot = Some(pixels);
        Ok(self.high() + 3000)
    }
    fn edited_texture(&mut self, _: ObjectId) -> Result<Option<Pixels>> {
        Ok(self.snapshot.clone())
    }
    fn texture_downsample(&mut self, _: ObjectId, cb: u64, ctx: u64) -> Result<TextureDownsample> {
        assert_eq!((cb, ctx), (self.high() + 10, self.high() + 11));
        let deny = self.deny.clone();
        let calls = self.calls.clone();
        Ok(Rc::new(move |src, dst| {
            assert_eq!((src.version(), dst.version()), (DD::V1, DD::V1));
            let step = calls.get() + 1;
            calls.set(step);
            assert_eq!(src.descriptor().width, dst.descriptor().width * 2);
            if src.descriptor().width == 2 {
                assert_eq!(first(src)?, 0x45454545);
            }
            let mut lock = dst.lock(None, Access::DiscardWrite)?;
            lock.bytes_mut()?.fill(if src.descriptor().width == 4 {
                0x45
            } else {
                0x71
            });
            lock.unlock()?;
            if deny.get() && src.descriptor().width == 2 {
                return Err(Error::BAD_VALUE);
            }
            Ok(())
        }))
    }
    fn texture_validation(&mut self, _: ObjectId, cb: u64, ctx: u64) -> Result<TextureValidation> {
        assert_eq!((cb, ctx), (self.high() + 12, self.high() + 13));
        let validations = self.validations.clone();
        Ok(Rc::new(move |flags, rects, pixels| {
            validations.set(validations.get() + 1);
            assert_eq!(flags, 0x140);
            assert_eq!(
                rects,
                &[Rect {
                    left: 1,
                    top: 0,
                    right: 3,
                    bottom: 1
                }]
            );
            pixels.argb.fill(0xff338811);
            Ok(())
        }))
    }
}
impl Textures {
    fn high(&self) -> u64 {
        if self.guest.width == PointerWidth::Bits64 {
            1 << 40
        } else {
            0
        }
    }
    fn iid(&mut self, class: Class, version: usize) {
        let mut iid = class.iids()[version].to_be_bytes();
        iid[..4].reverse();
        iid[4..6].reverse();
        iid[6..8].reverse();
        self.guest.memory[80..96].copy_from_slice(&iid)
    }
    fn store(&mut self, at: usize, words: &[u32]) {
        for (i, w) in words.iter().enumerate() {
            self.guest.memory[at + i * 4..at + i * 4 + 4].copy_from_slice(&w.to_le_bytes())
        }
    }
    fn word(&self, p: usize) -> u32 {
        u32::from_le_bytes(self.guest.memory[p..p + 4].try_into().unwrap())
    }
}
fn first(s: &Surface) -> Result<u32> {
    let lock = s.lock(None, Access::Read)?;
    let word = u32::from_le_bytes(lock.bytes()[..4].try_into().unwrap());
    lock.unlock()?;
    Ok(word)
}
fn device() -> Result<DirectDraw> {
    let dd = DirectDraw::new(DD::V7);
    dd.set_cooperative_level(CooperativeLevel::Exclusive { window: 1 })?;
    Ok(dd)
}
#[test]
fn guest_texture_views_stage_updates_and_own_image_descriptors() -> Result<()> {
    let dd = device()?;
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut desc = SurfaceDesc::texture(4, 4, PixelFormat::Argb8888);
        desc.mip_levels = 3;
        let s = dd.create_surface(desc)?;
        let mut h = Textures {
            guest: Guest::new(width),
            snapshot: None,
            deny: Rc::new(Cell::new(true)),
            calls: Default::default(),
            validations: Default::default(),
            held: None,
        };
        h.guest.surface = Some(s.clone());
        let p = abi::Process::default();
        let mut r = Recorder::default();
        let high = h.high();
        macro_rules! call {
            ($this:expr,$slot:expr,$args:expr) => {
                p.invoke(&mut h, &mut r, $this, $slot, $args)
            };
        }
        macro_rules! get {($this:expr,$slot:expr,$($args:expr),*)=>{{
            call!($this,$slot,&[$($args,)*64])?;
            h.guest.pointer(64)
        }}}
        p.direct3drm_create(&mut h, 64)?;
        let base = h.guest.pointer(64);
        h.iid(Class::Factory, 2);
        let f = get!(base, 0, 80);
        let t = get!(f, 18, 528);
        assert_eq!(h.interface(t)?.version, Version::V3);
        h.iid(Class::Texture, 1);
        let t2 = get!(t, 0, 80);
        assert_eq!(h.interface(t)?.object, h.interface(t2)?.object);
        assert_eq!(get!(t, 32, 0), 528);
        assert_eq!(h.held.as_ref().unwrap().id(), s.id());
        call!(t, 33, &[(-7i32) as u64, 9])?;
        assert!(call!(t, 33, &[1, 12]).is_err());
        assert!(call!(t, 34, &[104, 4095]).is_err());
        assert_eq!(h.word(104), 0);
        call!(t, 34, &[104, 108])?;
        assert_eq!((h.word(104) as i32, h.word(108)), (-7, 9));
        call!(t, 35, &[high + 10, high + 11])?;
        call!(t, 36, &[high + 12, high + 13])?;
        let m = s.mip_level(1)?;
        let epoch = m.texture_image()?.revision();
        assert_eq!(call!(t2, 31, &[0]), Err(Error::BAD_VALUE));
        assert_eq!(m.texture_image()?.revision(), epoch);
        h.deny.set(false);
        call!(t2, 31, &[0])?;
        call!(t2, 31, &[0])?;
        assert_eq!(h.calls.get(), 4);
        assert_eq!(first(&m)?, 0x45454545);
        assert_eq!(first(&s.mip_level(2)?)?, 0x71717171);
        call!(t2, 14, &[1, 0])?;
        assert_eq!(h.calls.get(), 6);
        h.store(144, &[1, 0, 3, 1, 0, 0, 5, 1]);
        assert!(call!(t, 14, &[0x140, 2, 144]).is_err());
        call!(t, 14, &[0x140, 1, 144])?;
        h.guest.memory[144..176].fill(0);
        assert_eq!(h.validations.get(), 0);
        h.deny.set(true);
        let epoch = s.texture_image()?.revision();
        assert_eq!(call!(t, 31, &[0]), Err(Error::BAD_VALUE));
        assert_eq!(h.validations.get(), 1);
        assert_eq!(s.texture_image()?.revision(), epoch);
        h.deny.set(false);
        call!(t, 31, &[0])?;
        assert_eq!(h.validations.get(), 2);
        assert_eq!(call!(t, 24, &[])?, high + 3000);
        assert_eq!(
            &h.snapshot.as_ref().unwrap().argb[..4],
            &[0, 0xff338811, 0xff338811, 0]
        );
        call!(t, 35, &[0, 0])?;
        call!(t, 36, &[0, 0])?;

        // A padded 16-bit image with a pointer-aligned D3DRMIMAGE.
        let (ptr, masks, palette) = if width == PointerWidth::Bits32 {
            (28, 36, 56)
        } else {
            (32, 48, 72)
        };
        h.store(240, &[3, 1, 1, 1, 16, 1, 8]);
        h.store(240 + ptr, &[512, 0]);
        h.store(240 + masks, &[0xf800, 0x7e0, 31, 0, 0]);
        h.store(512, &[0x07e0f800, 0xeeee001f]);
        let image = get!(f, 10, 240);
        h.guest.memory[512..520].fill(0);
        assert_eq!(call!(image, 32, &[0, 64]), Err(Error::NOT_CREATED_FROM_DDS));
        call!(image, 24, &[])?;
        assert_eq!(
            h.snapshot.as_ref().unwrap().argb,
            [0xffff0000, 0xff00ff00, 0xff0000ff]
        );
        h.store(256, &[8, 0, 4]);
        h.store(240 + masks + 16, &[2]);
        h.store(240 + palette, &[560, 0]);
        h.store(560, &[0x00332211, 0x00665544]);
        h.store(512, &[0x10001]);
        call!(image, 29, &[240])?;
        h.store(512, &[2]);
        assert_eq!(call!(image, 29, &[240]), Err(Error::BAD_VALUE));
        call!(image, 24, &[])?;
        assert_eq!(
            h.snapshot.as_ref().unwrap().argb,
            [0xff445566, 0xff112233, 0xff445566]
        );
        h.snapshot.as_mut().unwrap().argb.fill(1);
        h.store(144, &[1, 0, 2, 1]);
        call!(image, 14, &[0x40, 1, 144])?;
        call!(image, 24, &[])?;
        assert_eq!(
            h.snapshot.as_ref().unwrap().argb,
            [0xff445566, 1, 0xff445566]
        );

        h.guest.memory.resize(0x10005, 0);
        h.guest.memory[0x10000..0x10005].copy_from_slice(b"tile\0");
        let res = get!(f, 24, high + 71, 0x10000, 2);
        call!(res, 24, &[])?;
        assert_eq!(h.snapshot.as_ref().unwrap().argb, vec![55; 4]);
        for obj in [res, image, t2, t, f, base] {
            call!(obj, 2, &[])?;
        }
        assert!(h.guest.views.iter().all(Option::is_none));
    }
    Ok(())
}

#[test]
fn replacing_a_callback_discards_its_old_result_and_keeps_the_original_surface() -> Result<()> {
    let dd = device()?;
    let s = dd.create_surface(SurfaceDesc::texture(4, 4, PixelFormat::Argb8888))?;
    let tex = Direct3DRMCreate()?.texture_from_surface(&s)?;
    let weak = Rc::downgrade(&tex.0);
    tex.set_downsample_callback(Some(Rc::new(move |_, _| {
        let t = crate::direct3d::retained::Object(weak.upgrade().unwrap(), Version::V1);
        t.set_downsample_callback(None);
        Ok(())
    })));
    let mut r = Recorder::default();
    assert_eq!(tex.generate_mips(&dd, &mut r, None), Err(Error::BAD_OBJECT));
    assert_eq!(tex.original_surface()?.id(), s.id());
    tex.set_cache_options(0, 4)?;
    assert_eq!(tex.generate_mips(&dd, &mut r, None)?, 2);
    let sampled = tex.sample_surface(&dd, &mut r)?;
    assert_ne!(sampled.id(), s.id());
    assert_eq!(sampled.descriptor().mip_levels, 3);
    let mut edit = s.lock(None, Access::DiscardWrite)?;
    edit.bytes_mut()?.fill(0x33);
    edit.unlock()?;
    let refreshed = tex.sample_surface(&dd, &mut r)?;
    assert_eq!(sampled.id(), refreshed.id());
    assert_eq!(first(&refreshed.mip_level(2)?)?, 0x33333333);
    assert_eq!(tex.original_surface()?.id(), s.id());
    Ok(())
}

#[test]
fn rendering_validates_the_primary_source_once_before_the_immediate_device_is_borrowed()
-> Result<()> {
    use crate::direct3d::retained::{Appearance, Visual};
    let f = Direct3DRMCreate()?.query_interface(Class::Factory.iids()[2])?;
    let device = f.create_device(32, 32)?;
    let root = f.create_frame(None)?;
    let camera = f.create_frame(None)?;
    let view = f.create_viewport(&device, &camera, crate::direct3d::Viewport::full(32, 32))?;
    let tex = f.create_texture(Pixels {
        width: 2,
        height: 2,
        argb: vec![0; 4],
    })?;
    let mesh = super::super::triangle(&f)?;
    mesh.face(0)?.set_appearance(Appearance {
        texture: Some(tex.clone()),
        ..Default::default()
    })?;
    root.add_visual(Visual::Mesh(mesh))?;
    let calls = Rc::new(Cell::new(0));
    let count = calls.clone();
    let immediate = device.immediate();
    tex.set_validation_callback(Some(Rc::new(move |flags, rects, pixels| {
        assert!(immediate.try_borrow_mut().is_ok());
        assert_eq!(flags, 0x100);
        assert!(rects.is_empty());
        count.set(count.get() + 1);
        pixels.argb.fill(0xff112233);
        if count.get() == 1 {
            return Err(Error::BAD_VALUE);
        }
        Ok(())
    })));
    tex.changed(0x100, vec![], None)?;
    let age = tex.age();
    let mut r = Recorder::default();
    assert_eq!(view.render(&mut r, &root), Err(Error::BAD_VALUE));
    assert!(r.draws.is_empty());
    assert_eq!(tex.age(), age);
    assert_eq!(tex.pixels()?.argb, [0; 4]);
    assert_eq!(view.render(&mut r, &root)?.triangles, 1);
    assert_eq!(view.render(&mut r, &root)?.triangles, 1);
    assert_eq!(tex.pixels()?.argb, [0xff112233; 4]);
    assert_eq!(calls.get(), 2);
    Ok(())
}
