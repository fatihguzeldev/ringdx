use ringdx::direct3d::retained::{
    Error, ImmediateDevice, ObjectId, Result,
    abi::{Host, Interface, Write},
    xfile,
};
use ringdx::graphics::PointerWidth;

pub struct Guest {
    pub memory: Vec<u8>,
    pub surface: Option<ringdx::directdraw::Surface>,
    pub immediate: Option<ImmediateDevice>,
    pub file: Option<Vec<u8>>,
    pub progressive_jobs:
        std::collections::VecDeque<ringdx::direct3d::retained::abi::ProgressiveLoad>,
    pub signals: std::rc::Rc<std::cell::RefCell<Vec<u64>>>,
    pub texture_calls: Vec<(u64, u64, String, ringdx::direct3d::retained::Version)>,
    pub texture_result: Option<u64>,
    width: PointerWidth,
    views: Vec<Option<Interface>>,
    #[cfg(test)]
    visual: Option<abi::VisualCallback>,
    #[cfg(test)]
    movement: Option<abi::Movement>,
    #[cfg(test)]
    destroyed: Option<abi::Destruction>,
}

impl Guest {
    pub fn new(width: PointerWidth) -> Self {
        Self {
            memory: vec![0; 4096],
            #[cfg(test)]
            visual: None,
            #[cfg(test)]
            movement: None,
            #[cfg(test)]
            destroyed: None,
            width,
            views: vec![],
            surface: None,
            immediate: None,
            file: None,
            progressive_jobs: Default::default(),
            signals: Default::default(),
            texture_calls: Vec::new(),
            texture_result: None,
        }
    }
    fn base(&self) -> u64 {
        match self.width {
            PointerWidth::Bits32 => 0x8000_0000,
            PointerWidth::Bits64 => 0x1_8000_0000,
        }
    }
    fn size(&self) -> usize {
        match self.width {
            PointerWidth::Bits32 => 4,
            PointerWidth::Bits64 => 8,
        }
    }
    pub fn pointer(&self, p: usize) -> u64 {
        let mut data = [0; 8];
        data[..self.size()].copy_from_slice(&self.memory[p..p + self.size()]);
        u64::from_le_bytes(data)
    }
    fn span(&self, p: u64, n: usize) -> Result<std::ops::Range<usize>> {
        let offset = usize::try_from(p).map_err(|_| Error::BAD_VALUE)?;
        if p == 0 || offset > self.memory.len() || n > self.memory.len() - offset {
            return Err(Error::BAD_VALUE);
        }
        Ok(offset..offset + n)
    }
}

impl xfile::Files for Guest {
    fn open(&mut self, source: xfile::Source<'_>) -> Result<Box<dyn std::io::Read>> {
        if !matches!(
            source,
            xfile::Source::File("triangle.x") | xfile::Source::Resource(592)
        ) {
            return Err(Error::FILE_NOT_FOUND);
        }
        Ok(Box::new(std::io::Cursor::new(
            self.file.clone().ok_or(Error::FILE_NOT_FOUND)?,
        )))
    }
}
impl Host for Guest {
    fn progressive_event(
        &mut self,
        _event: ringdx::direct3d::retained::EventHandle,
    ) -> Result<std::rc::Rc<dyn Fn(ringdx::direct3d::retained::EventHandle)>> {
        let signals = self.signals.clone();
        Ok(std::rc::Rc::new(move |event| {
            signals.borrow_mut().push(event.0)
        }))
    }
    fn schedule_progressive(
        &mut self,
        load: ringdx::direct3d::retained::abi::ProgressiveLoad,
    ) -> Result<()> {
        self.progressive_jobs.push_back(load);
        Ok(())
    }
    fn load_texture_callback(
        &mut self,
        callback: u64,
        context: u64,
        name: &str,
        version: ringdx::direct3d::retained::Version,
    ) -> Result<u64> {
        self.texture_calls
            .push((callback, context, name.to_owned(), version));
        self.texture_result.take().ok_or(Error::FILE_NOT_FOUND)
    }
    fn stream(&mut self, p: u64) -> Result<Box<dyn std::io::Read>> {
        if p != 576 {
            return Err(Error::BAD_FILE);
        }
        Ok(Box::new(std::io::Cursor::new(
            self.file.clone().ok_or(Error::BAD_FILE)?,
        )))
    }
    fn surface(&self, driver: u64, draw: u64, surface: u64) -> Result<ringdx::directdraw::Surface> {
        if driver != 0 || !matches!(draw, 0 | 512) || surface != 528 {
            return Err(Error::BAD_DEVICE);
        }
        self.surface.clone().ok_or(Error::BAD_DEVICE)
    }
    fn immediate(&self, d3d: u64, p: u64, v2: bool) -> Result<ImmediateDevice> {
        if d3d != 544 || p != if v2 { 560 } else { 552 } {
            return Err(Error::BAD_DEVICE);
        }
        self.immediate.clone().ok_or(Error::BAD_DEVICE)
    }
    fn publish_immediate(&mut self, out: u64, d: ImmediateDevice, v2: bool) -> Result<()> {
        if self
            .immediate
            .as_ref()
            .is_some_and(|v| !std::rc::Rc::ptr_eq(v, &d))
        {
            return Err(Error::BAD_DEVICE);
        }
        let ptr = if v2 { 560u64 } else { 552 };
        self.publish(&[Write::Bytes(out, &ptr.to_le_bytes()[..self.size()])])?;
        self.immediate = Some(d);
        Ok(())
    }
    fn pointer_width(&self) -> PointerWidth {
        self.width
    }
    fn read(&self, address: u64, bytes: &mut [u8]) -> Result<()> {
        bytes.copy_from_slice(&self.memory[self.span(address, bytes.len())?]);
        Ok(())
    }
    fn interface(&self, address: u64) -> Result<Interface> {
        let index = address
            .checked_sub(self.base())
            .filter(|v| v % 16 == 0)
            .and_then(|v| usize::try_from(v / 16).ok())
            .ok_or(Error::BAD_OBJECT)?;
        self.views
            .get(index)
            .copied()
            .flatten()
            .ok_or(Error::BAD_OBJECT)
    }
    fn publish(&mut self, writes: &[Write<'_>]) -> Result<()> {
        for w in writes {
            let (p, size) = match *w {
                Write::Bytes(p, b) => (p, b.len()),
                Write::Interface(p, _) => (p, self.size()),
            };
            self.span(p, size)?;
        }
        for w in writes {
            match *w {
                Write::Bytes(p, b) => self.memory[p as usize..][..b.len()].copy_from_slice(b),
                Write::Interface(p, v) => {
                    let i = self
                        .views
                        .iter()
                        .position(|e| *e == Some(v))
                        .unwrap_or_else(|| {
                            self.views.push(Some(v));
                            self.views.len() - 1
                        });
                    let n = self.size();
                    let ptr = self.base() + 16 * i as u64;
                    self.memory[p as usize..][..n].copy_from_slice(&ptr.to_le_bytes()[..n]);
                }
            }
        }
        Ok(())
    }
    #[cfg(test)]
    fn user_visual(&mut self, entry: u64, cookie: u64) -> Result<abi::VisualCallback> {
        if entry != 704 || cookie != 720 {
            return Err(Error::BAD_VALUE);
        }
        self.visual.clone().ok_or(Error::NOT_FOUND)
    }
    #[cfg(test)]
    fn movement(&mut self, entry: u64, cookie: u64, version: Version) -> Result<abi::Movement> {
        if entry != 640 || cookie != 672 || version != Version::V3 {
            return Err(Error::BAD_VALUE);
        }
        self.movement.clone().ok_or(Error::NOT_FOUND)
    }
    #[cfg(test)]
    fn destruction(&mut self, entry: u64, cookie: u64) -> Result<abi::Destruction> {
        if entry != 656 || cookie != 688 {
            return Err(Error::BAD_VALUE);
        }
        self.destroyed.take().ok_or(Error::NOT_FOUND)
    }
    fn retire(&mut self, id: ObjectId) {
        for v in &mut self.views {
            if v.is_some_and(|v| v.object == id) {
                *v = None
            }
        }
    }
}

// A second device view wraps the same Immediate device. Draw through it after
// releasing the original retained device and retiring the guest's source span.
pub fn draw_scene(
    renderer: &mut impl ringdx::graphics::Renderer,
    front: &ringdx::directdraw::Surface,
    back: &ringdx::directdraw::Surface,
    bytes: &[u8],
    width: PointerWidth,
    source: Option<u64>,
) -> Result<()> {
    let mut h = Guest::new(width);
    let p = ringdx::direct3d::retained::abi::Process::default();
    macro_rules! call {
        ($this:expr,$slot:expr,$args:expr) => {
            p.invoke(&mut h, renderer, $this, $slot, $args)
        };
    }
    macro_rules! get {($this:expr,$slot:expr,$($args:expr),*)=>{{
        call!($this,$slot,&[$($args,)*64])?;
        h.pointer(64)
    }}}
    h.surface = Some(back.clone());
    p.direct3drm_create(&mut h, 64)?;
    let base = h.pointer(64);
    h.memory[80..96].copy_from_slice(&[
        0x83, 0xec, 0x16, 0x45, 0x20, 0x8f, 0xd0, 0x11, 0x9b, 0x6d, 0, 0, 0xc0, 0x78, 0x1b, 0xc3,
    ]);
    let factory = get!(base, 0, 80);
    let root = get!(factory, 4, 0);
    let camera = get!(factory, 4, root);
    let model = get!(factory, 4, root);
    let dev = get!(factory, 15, 0, 512, 528, 0);
    let immediate = get!(dev, 38,);
    let device = get!(factory, 16, 544, immediate);
    assert_eq!(get!(device, 38,), immediate);
    assert_eq!(get!(device, 33,), 552);
    assert_eq!(call!(dev, 2, &[])?, 0);
    let view = get!(factory, 20, device, camera, 0, 0, 32, 32);
    assert_eq!(get!(view, 26,), device);
    assert_eq!(get!(view, 25,), camera);
    if let Some(mode) = source {
        h.memory[96..107].copy_from_slice(b"triangle.x\0");
        let n = h.size();
        h.memory[120..120 + n].copy_from_slice(&1024u64.to_le_bytes()[..n]);
        h.memory[120 + n..124 + n].copy_from_slice(&(bytes.len() as u32).to_le_bytes());
        h.memory.resize(1024 + bytes.len(), 0);
        h.memory[1024..].copy_from_slice(bytes);
        h.file = Some(bytes.to_vec());
        let source = match mode {
            0 => 96,
            1 => 592,
            2 => 120,
            4 => 576,
            _ => return Err(Error::BAD_VALUE),
        };
        if mode == 2 {
            h.memory[120 + n..124 + n].copy_from_slice(&12u32.to_le_bytes());
            assert!(call!(model, 34, &[source, 0, 2, 0, 0]).is_err());
            let children = get!(model, 19,);
            assert_eq!(call!(children, 3, &[])?, 0);
            call!(children, 2, &[])?;
            h.memory[120 + n..124 + n].copy_from_slice(&(bytes.len() as u32).to_le_bytes());
        }
        call!(model, 34, &[source, 0, mode, 0, 0])?;
    } else {
        let builder = get!(factory, 6,);
        h.memory[320..356].copy_from_slice(
            [-1f32, -1., 2., 0., 1., 2., 1., -1., 2.]
                .map(f32::to_le_bytes)
                .as_flattened(),
        );
        h.memory[360..372].copy_from_slice([0f32, 0., -1.].map(f32::to_le_bytes).as_flattened());
        h.memory[380..412].copy_from_slice(
            [3u32, 0, 0, 1, 0, 2, 0, 0]
                .map(u32::to_le_bytes)
                .as_flattened(),
        );
        // Invalid normal index and invalid output must both leave the builder empty.
        h.memory[404] = 2;
        assert!(call!(builder, 23, &[3, 320, 1, 360, 380, 64]).is_err());
        h.memory[404] = 0;
        assert!(call!(builder, 23, &[3, 320, 1, 360, 380, 4095]).is_err());
        assert_eq!(call!(builder, 45, &[])?, 0);
        assert_eq!(call!(builder, 46, &[])?, 0);
        let faces = get!(builder, 23, 3, 320, 1, 360, 380);
        assert_eq!(call!(faces, 3, &[])?, 1);
        let old = get!(faces, 4, 0);
        let face = get!(builder, 49, 0);
        assert_eq!(h.interface(face)?.object, h.interface(old)?.object);
        assert_eq!(call!(face, 27, &[2])?, 2);
        call!(builder, 26, &[0xffff0000])?;
        for (i, [u, v]) in [[0f32, 0.], [0.5, 1.], [1., 0.]].into_iter().enumerate() {
            call!(
                builder,
                34,
                &[i as u64, u.to_bits().into(), v.to_bits().into()]
            )?;
        }
        call!(face, 21, &[1, 420, 424])?;
        assert_eq!(
            &h.memory[420..428],
            [0.5f32, 1.].map(f32::to_le_bytes).as_flattened()
        );
        call!(builder, 66, &[1, 432, 0])?;
        assert_eq!(&h.memory[432..436], &2u32.to_le_bytes());
        call!(builder, 66, &[1, 432, 440])?;
        assert_eq!(&h.memory[440..464], &h.memory[332..356]);
        assert!(call!(builder, 65, &[1, 2, 320]).is_err());
        call!(builder, 65, &[1, 2, 440])?;
        call!(builder, 17, &[0, 2])?;
        let mesh = get!(builder, 48,);
        call!(builder, 54, &[face])?;
        assert_eq!(call!(builder, 45, &[])?, 0);
        assert_eq!(call!(old, 26, &[])?, 3);
        let one = u64::from(1f32.to_bits());
        let light = get!(factory, 12, 3, one, one, one);
        assert_eq!(call!(light, 26, &[])?, 0xffffffff);
        call!(root, 12, &[light])?;
        let list = get!(root, 21,);
        assert_eq!(get!(list, 4, 0), light);
        let mat = get!(face, 25,);
        call!(mat, 18, &[one, 0, 0])?;
        call!(mat, 17, &[128, 132, 136])?;
        assert_eq!(
            &h.memory[128..140],
            [1f32, 0., 0.].map(f32::to_le_bytes).as_flattened()
        );
        let shadow = get!(factory, 19, mesh, light, 0, 0, one, 0, 0, one);
        assert_eq!(get!(shadow, 14,), light);
        assert!(call!(shadow, 17, &[0, 0, 0, 0, 0, 0, 0]).is_err());
        call!(shadow, 16, &[128, 132, 136, 140, 144, 148])?;
        assert_eq!(
            &h.memory[128..152],
            [0f32, 0., 1., 0., 0., 1.]
                .map(f32::to_le_bytes)
                .as_flattened()
        );
        call!(model, 18, &[shadow])?;
        let pick = get!(view, 28, 16, 16);
        assert_eq!(call!(pick, 3, &[])?, 1);
        call!(pick, 4, &[0, 160, 168, 176])?;
        assert_eq!(&h.memory[192..196], &1f32.to_le_bytes());
        let (visual, path) = (h.pointer(160), h.pointer(168));
        call!(model, 40, &[shadow])?;
        let clipped = get!(factory, 38, mesh);
        h.memory[224..248].copy_from_slice(
            [-2f32, 0., 0., 1., 0., 0.]
                .map(f32::to_le_bytes)
                .as_flattened(),
        );
        assert!(call!(clipped, 12, &[model, 224, 236, 0, 4095]).is_err());
        call!(clipped, 14, &[248, 0, 0])?;
        assert_eq!(&h.memory[248..252], &[0; 4]);
        call!(clipped, 12, &[model, 224, 236, 0, 256])?;
        let id = u32::from_le_bytes(h.memory[256..260].try_into().unwrap()) as u64;
        call!(model, 60, &[root, one, 0, 0])?;
        call!(clipped, 15, &[id, model, 264, 276, 0])?;
        assert_eq!(&h.memory[264..268], &(-3f32).to_le_bytes());
        call!(model, 60, &[root, 0, 0, 0])?;
        call!(model, 18, &[clipped])?;
        for o in [
            clipped, visual, path, pick, shadow, mat, list, light, light, light,
        ] {
            call!(o, 2, &[])?;
        }
        for o in [mesh, faces, face, old, builder] {
            call!(o, 2, &[])?;
        }
    }
    h.memory[96..].fill(0xcd);
    h.file = None;
    for (i, bg) in [0xff00_ff00, 0xff00_00ff].into_iter().enumerate() {
        let x = (0.75 * i as f32).to_bits() as u64;
        call!(model, 60, &[root, x, 0, 0])?;
        call!(root, 47, &[bg])?;
        call!(view, 12, &[7])?;
        call!(view, 13, &[root])?;
        call!(device, 14, &[])?;
        let picks = get!(view, 28, 16 + 6 * i as u64, 16);
        assert_eq!(call!(picks, 3, &[])?, 1);
        h.memory[128..208].fill(0xcd);
        assert!(call!(picks, 4, &[0, 128, 136, 4090]).is_err());
        assert_eq!(&h.memory[128..144], &[0xcd; 16]);
        call!(picks, 4, &[0, 128, 136, 144])?;
        let visual = h.pointer(128);
        let path = h.pointer(136);
        assert_eq!(&h.memory[144..148], &[0; 4]);
        assert_eq!(&h.memory[164..168], &[0xcd; 4]);
        assert!(call!(path, 3, &[])? >= 2);
        let root_alias = get!(path, 4, 0);
        assert_eq!(h.interface(root_alias)?.object, h.interface(root)?.object);
        for obj in [root_alias, visual, path, picks] {
            call!(obj, 2, &[])?;
        }
        let ray = [0f32, 0., 1., 0.75 * i as f32, 0., 0.];
        h.memory[224..248].copy_from_slice(ray.map(f32::to_le_bytes).as_flattened());
        let hits = get!(model, 79, 0, 224, 28);
        assert_eq!(call!(hits, 3, &[])?, 1);
        call!(hits, 4, &[0, 128, 136, 144])?;
        let visual = h.pointer(128);
        let path = h.pointer(136);
        assert_eq!(&h.memory[184..188], &0xffff0000u32.to_le_bytes());
        assert_eq!(&h.memory[188..192], &[0xcd; 4]);
        assert_eq!(
            &h.memory[164..172],
            [0.5f32; 2].map(f32::to_le_bytes).as_flattened()
        );
        assert_eq!(
            &h.memory[172..184],
            [0f32, 0., -1.].map(f32::to_le_bytes).as_flattened()
        );
        for obj in [visual, path, hits] {
            call!(obj, 2, &[])?;
        }
        if i == 0 {
            front.flip(None)?;
        }
    }
    for o in [
        view, camera, camera, model, root, device, device, factory, base,
    ] {
        call!(o, 2, &[])?;
    }
    assert!(h.views.iter().all(Option::is_none));
    Ok(())
}
