// Exercise the guest's exclusive display lease and wait handle without
// requiring the browser tab itself to enter physical fullscreen.
use ringdx::{
    direct3d11::{
        Error, Result,
        abi::{Host, Interface, InterfaceRef, Process, Value, Write},
    },
    dxgi::{
        self, AdapterDesc, AdapterRegistry, AdapterSnapshot, FrameLatencyEvent, FullscreenLease,
        ModeChange, MonitorDesc, MonitorTarget,
    },
    graphics::{PointerWidth, Renderer},
};

struct Lease(bool);
impl FullscreenLease for Lease {
    fn is_active(&self) -> bool {
        self.0
    }
    fn leave(&mut self) -> dxgi::Result<ModeChange<()>> {
        self.0 = false;
        Ok(ModeChange::Complete(()))
    }
}

struct Guest {
    memory: [u8; 5120],
    refs: Vec<InterfaceRef>,
    window: u64,
    height: u32,
    event: Option<FrameLatencyEvent>,
    monitor: MonitorDesc,
}

impl Guest {
    fn words(&mut self, offset: usize, words: &[u32]) {
        for (bytes, word) in self.memory[offset..].chunks_exact_mut(4).zip(words) {
            bytes.copy_from_slice(&word.to_le_bytes());
        }
    }
    fn iid(&mut self, interface: Interface) {
        self.memory[32..48].copy_from_slice(&interface.iid());
    }
    fn output(&self) -> u64 {
        u32::from_le_bytes(self.memory[16..20].try_into().unwrap()).into()
    }
}

impl Host for Guest {
    fn pointer_width(&self) -> PointerWidth {
        PointerWidth::Bits32
    }
    fn validate_read(&self, address: u64, len: usize) -> Result<()> {
        if address.saturating_add(len as u64) > self.memory.len() as u64 {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(())
    }
    fn validate_write(&self, address: u64, len: usize) -> Result<()> {
        self.validate_read(address, len)
    }
    fn read(&self, address: u64, bytes: &mut [u8]) -> Result<()> {
        self.validate_read(address, bytes.len())?;
        bytes.copy_from_slice(&self.memory[address as usize..][..bytes.len()]);
        Ok(())
    }
    fn interface(&self, address: u64) -> Result<InterfaceRef> {
        self.refs
            .get(address.wrapping_sub(1) as usize)
            .copied()
            .ok_or(Error::INVALID_ARGUMENT)
    }
    fn publish(&mut self, writes: &[Write<'_>]) -> Result<()> {
        for write in writes {
            self.validate_write(
                write.address,
                match write.value {
                    Value::Bytes(bytes) => bytes.len(),
                    Value::Interface(_) => 4,
                },
            )?;
        }
        for write in writes {
            let start = write.address as usize;
            match write.value {
                Value::Bytes(bytes) => self.memory[start..][..bytes.len()].copy_from_slice(bytes),
                Value::Interface(reference) => {
                    let ptr = reference.map_or(0, |r| {
                        let slot = self.refs.iter().position(|v| *v == r).unwrap_or_else(|| {
                            self.refs.push(r);
                            self.refs.len() - 1
                        });
                        slot as u32 + 1
                    });
                    self.words(start, &[ptr]);
                }
            }
        }
        Ok(())
    }
    fn window_extent(&self, window: u64) -> Result<[u32; 2]> {
        assert_eq!(window, self.window);
        Ok([4, self.height])
    }
    fn dxgi_monitor(&self, target: MonitorTarget) -> Result<MonitorDesc> {
        match target {
            MonitorTarget::Window(w) if w == self.window => Ok(self.monitor),
            MonitorTarget::AdapterIndex {
                adapter_luid: 7,
                index: 0,
            }
            | MonitorTarget::Handle {
                adapter_luid: 7,
                handle: 11,
            } => Ok(self.monitor),
            _ => Err(dxgi::Error::NOT_FOUND.into()),
        }
    }
    fn acquire_dxgi_fullscreen(
        &mut self,
        window: u64,
        target: &MonitorDesc,
    ) -> Result<ModeChange<Box<dyn FullscreenLease>>> {
        assert_eq!((window, *target), (self.window, self.monitor));
        Ok(ModeChange::Complete(Box::new(Lease(true))))
    }
    fn dxgi_frame_latency_handle(&mut self, event: &FrameLatencyEvent) -> Result<u64> {
        self.event = Some(event.clone());
        Ok(712)
    }
}

pub struct VideoFrame {
    pub bytes: Vec<u8>,
    pub format: u32,
    pub pitch: u32,
    pub color_space: u32,
}

pub async fn run<R: Renderer>(
    renderer: &mut R,
    window: u64,
    frame: Option<VideoFrame>,
    mut resize: impl FnMut(u32),
    mut observe: impl FnMut(&R),
) -> Result<()> {
    let monitor = MonitorDesc {
        adapter_luid: 7,
        handle: 11,
        device_name: [0; 32],
        desktop_rect: [0, 0, 4, 2],
        attached_to_desktop: true,
        rotation: 1,
    };
    let mut g = Guest {
        window,
        height: 1,
        monitor,
        refs: Vec::new(),
        memory: [0; 5120],
        event: None,
    };
    let registry = AdapterRegistry::new(vec![AdapterSnapshot::new(
        AdapterDesc::new(7),
        vec![monitor],
    )])?;
    let mut p = Process::new(registry.create_factory());
    g.iid(Interface::DxgiFactory2);
    p.create_dxgi_factory(&mut g, 32, 16)?;
    let factory = g.output();
    p.bind_d3d12_device(&mut g, renderer, 0, 16)?;
    let device = g.output();
    macro_rules! call {
        ($object:expr,$slot:expr,$args:expr) => {
            p.invoke(&mut g, renderer, $object, $slot, $args).await
        };
    }
    macro_rules! get {
        ($object:expr,$slot:expr,$args:expr) => {{
            call!($object, $slot, $args)?;
            g.output()
        }};
    }
    g.iid(Interface::CommandQueue12);
    let queue = get!(device, 8, &[64, 32, 16]);
    // R16G16B16A16_FLOAT, flip sequential, waitable, initially fullscreen.
    g.words(64, &[4, 1, 10, 0, 1, 0, 0x20, 2, 0, 3, 3, 0x40]);
    g.words(112, &[60, 1, 0, 0, 0]);
    let chain = get!(factory, 15, &[queue, window, 64, 112, 0, 16]);
    g.iid(Interface::DxgiSwapChain3);
    let chain3 = get!(chain, 0, &[32, 16]);
    assert_eq!(get!(chain3, 32, &[16]), 1);
    assert_eq!(call!(chain3, 33, &[])?, 712);
    let credit = g.event.take().unwrap();
    credit.wait().await?;
    g.iid(Interface::DescriptorHeap12);
    g.words(128, &[2, 1, 0, 0]);
    let heap = get!(device, 14, &[128, 32, 16]);
    let rtv = get!(heap, 9, &[16]);
    for (frame, red) in [2f32, 0.25, 2., -0.5].into_iter().enumerate() {
        let fullscreen = u64::from(frame != 2);
        g.words(224, &[0; 4]);
        if frame >= 2 {
            call!(chain, 10, &[fullscreen, 0])?;
            assert_eq!(call!(chain, 22, &[1, 0, 224]), Err(Error::INVALID_CALL));
            let height = 2 - fullscreen;
            g.height = height as u32;
            resize(g.height);
            assert_eq!(
                call!(chain, 13, &[0, 4, height, 0, 0]),
                Err(Error::INVALID_CALL)
            );
            call!(chain, 13, &[0, 4, height, 0, 0x40])?;
            assert_eq!(call!(chain3, 33, &[])?, 712);
            assert!(credit.same_object(&g.event.take().unwrap()));
            credit.wait().await?;
        }
        assert_eq!(get!(chain, 11, &[16, 0]), fullscreen);
        assert_eq!(get!(chain3, 37, &[1, 16]), 1);
        call!(chain3, 38, &[1])?;
        assert_eq!(call!(chain3, 38, &[12]), Err(Error::INVALID_CALL));
        let slot = call!(chain3, 36, &[])?;
        assert_eq!(slot, u64::from(frame == 1));
        g.iid(Interface::Resource12);
        let target = get!(chain, 9, &[slot, 32, 16]);
        call!(device, 20, &[target, 0, rtv])?;
        g.iid(Interface::CommandAllocator12);
        let alloc = get!(device, 9, &[0, 32, 16]);
        g.iid(Interface::GraphicsCommandList12);
        let list = get!(device, 12, &[0, 0, alloc, 0, 32, 16]);
        // PRESENT -> RENDER_TARGET -> PRESENT on the swap chain's own queue.
        g.words(160, &[0, 0, target as u32, u32::MAX, 0, 4]);
        call!(list, 26, &[1, 160])?;
        g.words(192, &[red.to_bits(), 0, 0, 1f32.to_bits()]);
        call!(list, 48, &[rtv, 192, 0, 0])?;
        if frame == 0 {
            // The negative marker must travel from x=2 to x=3 on the next flip.
            g.words(192, &[(-0.5f32).to_bits()]);
            g.words(304, &[2, 0, 3, 1]);
            call!(list, 48, &[rtv, 192, 1, 304])?;
        }
        g.words(176, &[4, 0]);
        call!(list, 26, &[1, 160])?;
        call!(list, 9, &[])?;
        g.words(216, &[list as u32]);
        call!(queue, 10, &[1, 216])?;
        if frame == 1 {
            // Overlapping dirty and scroll regions. Dirty pixels win.
            g.words(224, &[1, 256, 272, 288]);
            g.words(256, &[1, 0, 3, 1, 1, 0, 4, 1, 1, 0]);
        }
        let count = get!(chain, 17, &[16]);
        call!(chain, 22, &[1, 1, 224])?;
        assert_eq!(call!(chain3, 36, &[])?, slot);
        assert_eq!(get!(chain, 17, &[16]), count);
        call!(chain, 22, &[1, 0, 224])?;
        credit.wait().await?;
        assert_eq!(get!(chain, 17, &[16]), count + 1);
        observe(renderer);
        for object in [list, alloc, target] {
            call!(object, 2, &[])?;
        }
    }
    if let Some(frame) = frame {
        // Keep the HWND, direct queue and waitable chain, but switch from
        // scRGB to an SDR video output supported by the processor.
        resize(2);
        g.height = 2;
        call!(chain, 13, &[0, 4, 2, 28, 0x40])?;
        assert_eq!(get!(chain, 11, &[16, 0]), 1);
        assert_eq!(get!(chain3, 37, &[1, 16]), 0);
        assert_eq!(call!(chain3, 33, &[])?, 712);
        assert!(credit.same_object(&g.event.take().unwrap()));
        credit.wait().await?;
        g.iid(Interface::Resource12);
        let target = get!(chain, 9, &[0, 32, 16]);
        p.bind_d3d11_on12_device(&mut g, renderer, device, &[queue], 0, 16)?;
        let d11 = g.output();
        let ctx = get!(d11, 40, &[16]);
        g.iid(Interface::On12);
        let on12 = get!(d11, 0, &[32, 16]);
        g.iid(Interface::Texture2D);
        g.words(64, &[0; 4]);
        let wrapped = get!(on12, 3, &[target, 64, 4, 0, 32, 16]);

        // Use the actual pitch and plane layout exposed by the VP8 decoder.
        let size = frame.bytes.len();
        g.memory[512..]
            .get_mut(..size)
            .ok_or(Error::INVALID_ARGUMENT)?
            .copy_from_slice(&frame.bytes);
        g.words(64, &[32, 32, 1, 1, frame.format, 1, 0, 0, 8, 0, 0]);
        g.words(112, &[512, frame.pitch, size as u32]);
        let source = get!(d11, 5, &[64, 112, 16]);
        g.iid(Interface::VideoDevice2);
        let vd = get!(d11, 0, &[32, 16]);
        g.iid(Interface::VideoContext3);
        let vc = get!(ctx, 0, &[32, 16]);
        g.words(128, &[0, 30, 1, 32, 32, 30, 1, 4, 2, 0]);
        let en = get!(vd, 10, &[128, 16]);
        let vp = get!(vd, 4, &[en, 0, 16]);
        g.words(176, &[0, 1, 0, 0, 1, 0, 0, 0]);
        let input = get!(vd, 8, &[source, en, 176, 16]);
        let output = get!(vd, 9, &[wrapped, en, 192, 16]);
        call!(vc, 74, &[vp, 0, frame.color_space.into()])?;
        call!(vc, 32, &[vp, 0, 1, 0.5f32.to_bits().into()])?;
        g.words(256, &[1, 0, 0, 0, 0, 0, input as u32, 0, 0, 0, 0]);
        call!(vc, 53, &[vp, output, 4, 1, 256])?;
        g.words(304, &[wrapped as u32]);
        call!(on12, 4, &[304, 1])?;
        call!(ctx, 111, &[])?;
        g.words(224, &[0; 4]);
        call!(chain, 22, &[1, 0, 224])?;
        credit.wait().await?;
        assert_eq!(call!(chain3, 36, &[])?, 1);
        observe(renderer);
        for object in [
            output, input, vp, en, vc, vd, source, wrapped, on12, ctx, d11, target,
        ] {
            call!(object, 2, &[])?;
        }
    }
    for object in [heap, chain3, chain, queue, device, factory] {
        call!(object, 2, &[])?;
    }
    assert_eq!(credit.wait().await, Err(dxgi::Error::INVALID_CALL));
    Ok(())
}
