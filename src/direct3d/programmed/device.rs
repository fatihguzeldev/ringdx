use super::{
    resources::{Handle, Life},
    *,
};
use crate::graphics::{Image, PixelFormat};
use std::{collections::VecDeque, rc::Weak};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SwapEffect {
    Discard,
    Flip,
    Copy,
    CopyVsync,
    FlipEx,
}
impl SwapEffect {
    pub(super) fn copies(self) -> bool {
        matches!(self, Self::Copy | Self::CopyVsync)
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PresentationParameters {
    pub width: u32,
    pub height: u32,
    pub format: PixelFormat,
    pub back_buffer_count: u32,
    pub swap_effect: SwapEffect,
    pub window: u64,
    pub windowed: bool,
    pub auto_depth: Option<PixelFormat>,
    pub interval: u32,
    pub refresh_hz: u32,
    pub flags: u32,
    pub multisample: u32,
    pub quality: u32,
}
impl PresentationParameters {
    pub fn windowed(width: u32, height: u32, format: PixelFormat) -> Self {
        Self {
            width,
            height,
            format,
            back_buffer_count: 1,
            swap_effect: SwapEffect::Discard,
            window: 0,
            windowed: true,
            auto_depth: None,
            interval: 0,
            refresh_hz: 0,
            flags: 0,
            multisample: 0,
            quality: 0,
        }
    }
    pub(super) fn refresh_periods(self, version: Version) -> u8 {
        if self.windowed && version == Version::D3d8 {
            return u8::from(self.swap_effect == SwapEffect::CopyVsync);
        }
        match self.interval {
            0x8000_0000 => u8::from(self.swap_effect == SwapEffect::CopyVsync),
            2 => 2,
            4 => 3,
            8 => 4,
            _ => 1,
        }
    }
    pub(super) fn checked(mut self, factory: &Factory) -> Result<Self> {
        let version = factory.version();
        self.back_buffer_count = self.back_buffer_count.max(1);
        if self.width == 0
            || self.height == 0
            || self.back_buffer_count > if version == Version::D3d9Ex { 30 } else { 3 }
            || self.swap_effect == SwapEffect::FlipEx
                && (version != Version::D3d9Ex || self.flags & 1 != 0)
            || self.swap_effect.copies() && self.back_buffer_count != 1
            || self.swap_effect == SwapEffect::CopyVsync && version != Version::D3d8
            || version == Version::D3d8 && self.windowed && self.interval != 0
            || self.windowed && self.refresh_hz != 0
            || !matches!(self.interval, 0 | 1 | 2 | 4 | 8 | 0x80000000)
            || self.windowed && matches!(self.interval, 2 | 4 | 8)
            || self
                .auto_depth
                .is_some_and(|format| !caps::depth_target(format))
            || self.multisample != 0
                && (self.swap_effect != SwapEffect::Discard || self.flags & 1 != 0)
            || self.multisample == 4 && self.quality != 0
        {
            return Err(Error::INVALID_CALL);
        }
        if self.quality != 0 || !caps::target(self.format) {
            return Err(Error::NOT_AVAILABLE);
        }
        caps::check_multisample(factory.limits(), version, self.format, self.multisample)?;
        if let Some(depth) = self.auto_depth {
            caps::check_multisample(factory.limits(), version, depth, self.multisample)?;
        }
        Ok(self)
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeviceStatus {
    Ready,
    Lost,
    NotReset,
    Hung,
    Removed,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PresentStatus {
    Presented,
    Occluded,
    ModeChanged,
}
pub(super) struct Chain {
    pub(super) history: super::present::PresentHistory,
    pub(super) visible: usize,
    pub(super) next_refresh: Option<crate::graphics::BlitCompletion>,
    pub(super) gamma: Option<std::rc::Rc<crate::directdraw::GammaRamp>>,
    pub(super) buffers: Vec<Surface>,
    depth: Option<Surface>,
    pub(super) cursor: usize,
}
impl Chain {
    pub(super) fn new(id: u64, generation: u64, p: PresentationParameters) -> Result<Self> {
        let mut buffers = Vec::new();
        for _ in 0..p.back_buffer_count + u32::from(!p.swap_effect.copies()) {
            buffers.push(Surface::new(
                Handle::new(id, generation, Pool::Default)?,
                [p.width, p.height],
                p.format,
                SurfaceKind::RenderTarget,
                Usage(Usage::RENDER_TARGET),
                p.flags & 1 != 0,
                p.multisample.max(1),
            )?);
        }
        let mut depth = p
            .auto_depth
            .map(|f| {
                Surface::new(
                    Handle::new(id, generation, Pool::Default)?,
                    [p.width, p.height],
                    f,
                    SurfaceKind::Depth,
                    Usage(Usage::DEPTH_STENCIL),
                    false,
                    p.multisample.max(1),
                )
            })
            .transpose()?;
        if let Some(depth) = &mut depth {
            depth.discardable = p.flags & 2 != 0;
        }
        Ok(Self {
            visible: p.back_buffer_count as usize,
            history: Default::default(),
            gamma: None,
            buffers,
            depth,
            cursor: 0,
            next_refresh: None,
        })
    }
    pub(super) fn back(&self, index: usize) -> Result<&Surface> {
        if index >= self.visible {
            return Err(Error::INVALID_CALL);
        }
        Ok(&self.buffers[(self.cursor + index) % self.buffers.len()])
    }
    fn held(&self) -> bool {
        self.buffers
            .iter()
            .chain(self.depth.iter())
            .any(|s| s.life().external.get() != 0 || s.life().leases.get() != 0)
    }
}

pub struct Device {
    pub(super) bridge: Option<Box<super::on12::Bridge>>,
    pub(super) output: crate::directdraw::OutputOwner,
    pub(super) owner: u64,
    pub(super) factory: Factory,
    pub(super) creation: DeviceCreation,
    pub(super) version: Version,
    pub(super) generation: u64,
    pub(super) thread: u64,
    pub(super) process: u64,
    pub(super) resources: Vec<Weak<Life>>,
    pub(super) programs: super::draw::Programs,
    pub(super) fans: super::draw::Fans,
    pub(super) up_vertices: super::draw::UpScratch,
    pub(super) up_indices: super::draw::UpScratch,
    pub(super) patches: super::patch::PatchCache,
    pub(super) objects: super::shader::ShaderObjects,
    pub(super) state: super::state::State,
    status: DeviceStatus,
    hung_resources: bool,
    backend_loss: Option<crate::graphics::DeviceLoss>,
    pub(super) loss_reported: bool,
    pub(super) scene: bool,
    software_vp: bool,
    pub(super) params: PresentationParameters,
    pub(super) chain: Chain,
    pub(super) targets: [Option<Surface>; 4],
    pub(super) depth: Option<Surface>,
    pub(super) resetting: bool,
    pub(super) recording: Option<super::state::Capture>,
    pub(super) block_tokens: std::collections::HashMap<u32, StateBlock>,
    pub(super) submitted_presents: VecDeque<(u64, crate::graphics::BlitCompletion, Image)>,
    pub(super) extra_chains: Vec<Weak<super::present::Additional>>,

    pub(super) frame_latency: u32,
    priority: i32,
    pub(super) occluded: bool,
    pub(super) mode_changed: bool,
}
pub(super) fn mode_error(e: crate::directdraw::Error) -> Error {
    use crate::directdraw::Error as D;
    match e {
        D::ExclusiveAlreadySet => Error::DEVICE_LOST,
        D::OutOfVideoMemory => Error::OUT_OF_VIDEO_MEMORY,
        D::SurfaceBusy => Error::WAS_STILL_DRAWING,
        _ => Error::INVALID_CALL,
    }
}
impl Device {
    pub(super) fn new(
        factory: Factory,
        creation: DeviceCreation,
        thread: u64,
        process: u64,
        params: PresentationParameters,
        fullscreen: Option<super::abi::DisplayModeEx>,
    ) -> Result<Self> {
        let version = factory.version();
        let queue12 = factory.queue12(creation.adapter, process)?;
        let backend_loss = factory.backend_loss();
        if backend_loss.as_ref().is_some_and(|b| b.is_lost()) {
            return Err(if version == Version::D3d9Ex {
                Error::DEVICE_REMOVED
            } else {
                Error::DEVICE_LOST
            });
        }
        let params = params.checked(&factory)?;
        factory
            .limits()
            .check_extent(TextureKind::Texture2D, params.width, params.height, 1)?;
        let owner = new_id()?;
        let chain = Chain::new(owner, 1, params)?;
        let mut targets: [Option<Surface>; 4] = Default::default();
        targets[0] = Some(chain.back(0)?.reference(false));
        let depth = chain.depth.clone();
        let mode = factory.fullscreen_mode(creation.adapter, params, fullscreen)?;
        let output = factory.output_owner(creation)?;
        output
            .select(mode, version == Version::D3d9Ex)
            .map_err(mode_error)?;
        Ok(Self {
            bridge: queue12.map(super::on12::Bridge::new),
            output,
            owner,
            factory,
            creation,
            version,
            generation: 1,
            thread,
            process,
            scene: false,
            software_vp: creation.behavior & 0x20 != 0,
            resources: Vec::new(),
            programs: Default::default(),
            fans: Default::default(),
            up_vertices: Default::default(),
            up_indices: Default::default(),
            patches: Default::default(),
            objects: Default::default(),
            state: super::state::State::new(version, params),
            params,
            chain,
            targets,
            depth,
            status: DeviceStatus::Ready,
            hung_resources: false,
            backend_loss,
            loss_reported: false,
            resetting: false,
            recording: None,
            block_tokens: Default::default(),
            submitted_presents: VecDeque::new(),
            extra_chains: Vec::new(),
            frame_latency: 3,
            priority: 0,
            occluded: false,
            mode_changed: false,
        })
    }
    pub fn software_vertex_processing(&self) -> bool {
        if self.version == Version::D3d8 && self.creation.behavior & 0x80 != 0 {
            self.state.scalar(super::state::Member::Render(153)) != 0
        } else {
            self.software_vp
        }
    }
    pub(super) fn check_processing_buffer(&self, b: &Buffer) -> Result<()> {
        if self.creation.behavior & 0x80 != 0
            && self.software_vertex_processing()
            && !b.usage().contains(Usage::SOFTWARE_PROCESSING)
        {
            return Err(Error::INVALID_CALL);
        }
        Ok(())
    }
    pub fn set_software_vertex_processing(&mut self, enable: bool) -> Result<()> {
        if self.version == Version::D3d8 || self.creation.behavior & 0x80 == 0 {
            return Err(Error::INVALID_CALL);
        }
        self.software_vp = enable;
        self.state.replay.clear();
        Ok(())
    }
    pub fn version(&self) -> Version {
        self.version
    }
    pub fn id(&self) -> u64 {
        self.owner
    }
    pub fn process_id(&self) -> u64 {
        self.process
    }
    pub(super) fn backend_loss(&self) -> Option<&crate::graphics::DeviceLoss> {
        self.backend_loss.as_ref()
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }
    pub fn presentation_parameters(&self) -> PresentationParameters {
        self.params
    }
    pub fn notify_status(&mut self, status: DeviceStatus) {
        if self.status != DeviceStatus::Removed {
            if matches!(
                status,
                DeviceStatus::Removed | DeviceStatus::Lost | DeviceStatus::Hung
            ) {
                self.output.release();
            }
            // A failed ResetEx reports LOST, but the hung generation still
            // needs replacement when the caller retries successfully.
            self.hung_resources |= status == DeviceStatus::Hung;
            self.status = status
        }
    }
    pub fn set_window_state(&mut self, occluded: bool, mode_changed: bool) {
        self.occluded = occluded;
        if mode_changed && !self.mode_changed {
            self.display_discontinuity();
        }
        self.mode_changed = mode_changed
    }
    pub fn test_cooperative_level(&self) -> Result<()> {
        if self.version == Version::D3d9Ex {
            return Ok(());
        }
        self.live()
    }
    fn status(&self) -> DeviceStatus {
        if self.backend_loss.as_ref().is_some_and(|b| b.is_lost())
            || self
                .bridge
                .as_ref()
                .is_some_and(|bridge| bridge.queue.device().check_live().is_err())
        {
            self.output.release();
            if self.version == Version::D3d9Ex {
                DeviceStatus::Removed
            } else {
                DeviceStatus::Lost
            }
        } else if self.version != Version::D3d9Ex
            && matches!(
                self.status,
                DeviceStatus::Ready | DeviceStatus::Lost | DeviceStatus::NotReset
            )
        {
            match self.output.state() {
                crate::directdraw::OutputState::Blocked => DeviceStatus::Lost,
                crate::directdraw::OutputState::NeedsReset if self.status != DeviceStatus::Lost => {
                    DeviceStatus::NotReset
                }
                _ => self.status,
            }
        } else {
            self.status
        }
    }
    pub(super) fn classic_loss(&self) -> bool {
        self.version != Version::D3d9Ex
            && matches!(self.status(), DeviceStatus::Lost | DeviceStatus::NotReset)
    }
    pub(super) fn emulate_loss(&self) -> bool {
        self.classic_loss() && !self.loss_reported
    }
    pub(super) fn rendering_active(&self) -> Result<bool> {
        match self.live() {
            Err(Error::DEVICE_LOST | Error::DEVICE_NOT_RESET)
                if self.version != Version::D3d9Ex && !self.loss_reported =>
            {
                Ok(false)
            }
            status => status.map(|()| true),
        }
    }
    pub(super) fn live(&self) -> Result<()> {
        match self.status() {
            DeviceStatus::Ready => Ok(()),
            DeviceStatus::Lost => Err(Error::DEVICE_LOST),
            DeviceStatus::NotReset => Err(Error::DEVICE_NOT_RESET),
            DeviceStatus::Hung => Err(Error::DEVICE_HUNG),
            DeviceStatus::Removed => Err(Error::DEVICE_REMOVED),
        }
    }
    pub fn check_device_state(&self) -> Result<PresentStatus> {
        self.checked_present_status(self.occluded || self.output.occluded())
    }

    pub(super) fn checked_present_status(&self, occluded: bool) -> Result<PresentStatus> {
        if self.version != Version::D3d9Ex {
            return Err(Error::INVALID_CALL);
        }
        self.live()?;
        Ok(if occluded {
            PresentStatus::Occluded
        } else if self.mode_changed || self.output.mode_changed() {
            PresentStatus::ModeChanged
        } else {
            PresentStatus::Presented
        })
    }
    pub fn begin_scene(&mut self) -> Result<()> {
        if !self.emulate_loss() {
            self.live()?;
        }
        if self.scene {
            return Err(Error::INVALID_CALL);
        }
        self.scene = true;
        Ok(())
    }
    pub fn end_scene(&mut self) -> Result<()> {
        if !self.scene {
            return Err(Error::INVALID_CALL);
        }
        self.scene = false;
        Ok(())
    }
    pub fn back_buffer(&self, index: u32) -> Result<Surface> {
        Ok(self.chain.back(index as usize)?.reference(true))
    }
    pub(super) fn validate(&self, life: &Life) -> Result<()> {
        if life.owner != self.owner
            || life.pool == Pool::Default && life.generation != self.generation
        {
            return Err(Error::INVALID_CALL);
        }
        life.check_interop()
    }
    pub fn reset(&mut self, thread: u64, params: PresentationParameters) -> Result<()> {
        self.reset_with_mode(thread, params, None)
    }
    pub(super) fn reset_with_mode(
        &mut self,
        thread: u64,
        params: PresentationParameters,
        fullscreen: Option<super::abi::DisplayModeEx>,
    ) -> Result<()> {
        if thread != self.thread
            || self.resetting
            || self.scene
            || self.recording.is_some()
            || self
                .bridge
                .as_ref()
                .is_some_and(|bridge| bridge.busy() || bridge.queue.has_pending_work())
        {
            return Err(Error::INVALID_CALL);
        }
        if self.status() == DeviceStatus::Removed {
            return Err(Error::DEVICE_REMOVED);
        }
        if self.backend_loss.as_ref().is_some_and(|b| b.is_lost()) {
            return Err(Error::DEVICE_LOST);
        }
        let ex = self.version == Version::D3d9Ex;
        if self.output.state() == crate::directdraw::OutputState::Blocked
            && (!ex || !params.windowed)
        {
            return Err(Error::DEVICE_LOST);
        }
        let result = (|| {
            let params = params.checked(&self.factory)?;
            self.factory.limits().check_extent(
                TextureKind::Texture2D,
                params.width,
                params.height,
                1,
            )?;
            self.resources.retain(|r| r.strong_count() != 0);
            if self.resources.iter().filter_map(Weak::upgrade).any(|r| {
                r.leases.get() != 0 || !ex && r.pool == Pool::Default && r.external.get() != 0
            }) || !ex && self.chain.held()
            {
                return Err(Error::INVALID_CALL);
            }
            let preserve = ex && !self.hung_resources;
            let generation = if preserve {
                self.generation
            } else {
                self.generation.checked_add(1).ok_or(Error::OUT_OF_MEMORY)?
            };
            let mut chain = Chain::new(self.owner, generation, params)?;
            chain.history.discontinue(self.chain.history.accepted);
            let back = chain.back(0)?.reference(false);
            let mode = self
                .factory
                .fullscreen_mode(self.creation.adapter, params, fullscreen)?;
            self.output.select(mode, ex).map_err(mode_error)?;
            if preserve {
                // ResetEx preserves viewport Z and render state while changing the framebuffer.
                self.set_target_extent(params.width, params.height);
            } else {
                self.patches = Default::default();
                self.objects.reset_tokens();
                self.state = super::state::State::new(self.version, params);
            }
            self.targets = Default::default();
            self.targets[0] = Some(back);
            self.depth = chain.depth.clone();
            self.state.replay.clear();
            self.chain = chain;
            self.params = params;
            self.generation = generation;
            self.scene = false;
            self.status = DeviceStatus::Ready;
            self.hung_resources = false;
            self.loss_reported = false;
            self.mode_changed = false;
            self.submitted_presents.clear();
            self.display_discontinuity();
            Ok(())
        })();
        if result.is_err() {
            self.record_failed_reset();
        }
        result
    }
    pub(super) fn record_failed_reset(&mut self) {
        if !matches!(
            self.status(),
            DeviceStatus::NotReset | DeviceStatus::Removed
        ) {
            self.status = DeviceStatus::Lost;
        }
    }
    /// Reattach a classic device after its GPUDevice was replaced. Its published caps still apply.
    pub fn reset_on_replacement(
        &mut self,
        renderer: &impl crate::graphics::Renderer,
        thread: u64,
        params: PresentationParameters,
    ) -> Result<()> {
        if self.version() == Version::D3d9Ex {
            return Err(Error::DEVICE_REMOVED);
        }
        if !self.backend_loss.as_ref().is_some_and(|b| b.is_lost()) {
            return Err(Error::INVALID_CALL);
        }
        let old = self.factory.limits();
        let new = renderer.device_limits();
        if new.texture_2d < old.texture_2d
            || new.texture_3d < old.texture_3d
            || new.buffer_bytes < old.buffer_bytes
            || new.streams < old.streams
            || new.stride < old.stride
            || new.render_targets < old.render_targets
            || old.multisample_four && !new.multisample_four
        {
            return Err(Error::NOT_AVAILABLE);
        }
        let replacement = renderer.device_loss();
        if replacement.as_ref().is_some_and(|b| b.is_lost()) {
            return Err(Error::DEVICE_LOST);
        }
        let previous = std::mem::replace(&mut self.backend_loss, replacement);
        let result = self.reset(thread, params);
        if result.is_err() {
            self.backend_loss = previous;
        }
        result
    }
    pub(super) fn new_handle(&mut self, pool: Pool) -> Result<Handle> {
        if !self.emulate_loss() {
            self.live()?;
        }
        if pool == Pool::Managed && self.version == Version::D3d9Ex {
            return Err(Error::INVALID_CALL);
        }
        let h = Handle::new(self.owner, self.generation, pool)?;
        if self.resources.len() == self.resources.capacity() {
            self.resources.retain(|w| w.strong_count() != 0)
        }
        self.resources
            .try_reserve(1)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        self.resources.push(h.weak());
        Ok(h)
    }
    pub fn create_buffer(
        &mut self,
        kind: BufferKind,
        len: usize,
        usage: Usage,
        pool: Pool,
    ) -> Result<Buffer> {
        self.check_buffer(kind, len, usage, pool)?;
        Buffer::new(self.new_handle(pool)?, kind, len, usage)
    }
    pub(super) fn check_buffer(
        &self,
        kind: BufferKind,
        len: usize,
        usage: Usage,
        pool: Pool,
    ) -> Result<()> {
        if len > u32::MAX as usize || len as u64 > self.factory.limits().buffer_bytes {
            return Err(Error::OUT_OF_VIDEO_MEMORY);
        }
        if usage.contains(Usage::TEXT_API)
            && (self.version != Version::D3d9Ex
                || kind != BufferKind::Vertex
                || pool != Pool::Default)
            || usage.contains(Usage::SOFTWARE_PROCESSING) && self.creation.behavior & 0x40 != 0
            || pool == Pool::Scratch
            || pool == Pool::Managed && usage.contains(Usage::DYNAMIC)
            || usage.0
                & !(Usage::DYNAMIC
                    | Usage::WRITE_ONLY
                    | Usage::TEXT_API
                    | Usage::SOFTWARE_PROCESSING
                    | 0x20
                    | 0x40
                    | 0x80)
                != 0
        {
            return Err(Error::INVALID_CALL);
        }
        Ok(())
    }
    pub fn create_surface(
        &mut self,
        width: u32,
        height: u32,
        format: PixelFormat,
        kind: SurfaceKind,
        pool: Pool,
        lockable: bool,
    ) -> Result<Surface> {
        self.create_surface_image(SurfaceCreate {
            width,
            height,
            format,
            kind,
            pool,
            lockable,
            samples: 0,
            quality: 0,
            discard: false,
            usage: Usage(0),
        })
    }
    pub(super) fn create_surface_image(&mut self, d: SurfaceCreate) -> Result<Surface> {
        let SurfaceCreate {
            width,
            height,
            format,
            kind,
            pool,
            lockable,
            samples,
            ..
        } = d;
        self.factory
            .limits()
            .check_extent(TextureKind::Texture2D, width, height, 1)?;
        if matches!(format, PixelFormat::Typed(_) | PixelFormat::Compressed(_)) {
            return Err(Error::INVALID_CALL);
        }
        let usage = match kind {
            SurfaceKind::Plain
                if pool != Pool::Managed
                    && (!format.is_depth()
                        || self.version == Version::D3d9Ex && format.lockable_plane()) =>
            {
                Usage(0)
            }
            SurfaceKind::RenderTarget if pool == Pool::Default && caps::target(format) => {
                Usage(Usage::RENDER_TARGET)
            }
            SurfaceKind::Depth if pool == Pool::Default && caps::depth_target(format) => {
                Usage(Usage::DEPTH_STENCIL)
            }
            _ => return Err(Error::INVALID_CALL),
        };
        if self.version == Version::D3d8 && format == PixelFormat::Abgr8888 {
            return Err(Error::NOT_AVAILABLE);
        }
        if samples != 0 {
            caps::check_multisample(self.factory.limits(), self.version, format, samples)?;
        }
        let h = self.new_handle(pool)?;
        Ok(Surface::new(
            h,
            [width, height],
            format,
            kind,
            usage,
            lockable || kind == SurfaceKind::Plain,
            samples.max(1),
        )?
        .reference(true))
    }
    #[allow(clippy::too_many_arguments)]
    pub fn create_texture(
        &mut self,
        kind: TextureKind,
        width: u32,
        height: u32,
        depth: u32,
        levels: u32,
        format: PixelFormat,
        usage: Usage,
        pool: Pool,
    ) -> Result<Texture> {
        self.check_texture(kind, [width, height, depth], format, usage, pool)?;
        Texture::new(
            self.new_handle(pool)?,
            kind,
            width,
            height,
            depth,
            levels,
            format,
            usage,
        )
    }
    pub(super) fn check_texture(
        &self,
        kind: TextureKind,
        [width, height, depth]: [u32; 3],
        format: PixelFormat,
        usage: Usage,
        pool: Pool,
    ) -> Result<()> {
        self.factory
            .limits()
            .check_extent(kind, width, height, depth)?;
        if self.version == Version::D3d8 && kind == TextureKind::Cube && !width.is_power_of_two() {
            return Err(Error::INVALID_CALL);
        }
        if usage.0 & !(Usage::DYNAMIC | Usage::DEPTH_STENCIL | Usage::RENDER_TARGET) != 0
            || usage.contains(Usage::DYNAMIC) && pool == Pool::Managed
            || usage.0 & (Usage::RENDER_TARGET | Usage::DEPTH_STENCIL) != 0 && pool != Pool::Default
        {
            return Err(Error::INVALID_CALL);
        }
        let resource = match kind {
            TextureKind::Texture2D => 3,
            TextureKind::Volume => 4,
            TextureKind::Cube => 5,
        };
        self.factory.check_device_format(
            self.creation_parameters().adapter,
            self.creation_parameters().device_type,
            self.factory
                .display_mode(self.creation_parameters().adapter)?
                .format,
            usage,
            resource,
            abi::native_format(format),
        )
    }
    pub fn set_maximum_frame_latency(&mut self, value: u32) -> Result<()> {
        if self.version != Version::D3d9Ex || value > 30 {
            return Err(Error::INVALID_CALL);
        }
        self.frame_latency = if value == 0 { 3 } else { value };
        Ok(())
    }
    pub fn maximum_frame_latency(&self) -> u32 {
        self.frame_latency
    }
    pub fn set_gpu_thread_priority(&mut self, value: i32) -> Result<()> {
        if self.version != Version::D3d9Ex || !(-7..=7).contains(&value) {
            return Err(Error::INVALID_CALL);
        }
        self.priority = value;
        Ok(())
    }
    pub fn gpu_thread_priority(&self) -> i32 {
        self.priority
    }
    pub fn last_present_count(&self) -> u64 {
        self.chain.history.accepted
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn params() -> PresentationParameters {
        PresentationParameters::windowed(8, 4, PixelFormat::Argb8888)
    }
    #[test]
    fn modern_formats_cannot_be_allocated_as_legacy_surfaces() {
        let mut device = Factory::new(Version::D3d9Ex)
            .create_device(1, 1, params())
            .unwrap();
        for format in [
            PixelFormat::Typed(crate::graphics::TypedFormat::R32Float),
            PixelFormat::Compressed(crate::graphics::CompressedFormat::Bc1Unorm),
        ] {
            assert!(matches!(
                device.create_surface(4, 4, format, SurfaceKind::Plain, Pool::SystemMemory, true),
                Err(Error::INVALID_CALL)
            ));
        }
        assert!(matches!(
            device.create_surface(
                4,
                4,
                PixelFormat::Z32Float,
                SurfaceKind::Depth,
                Pool::Default,
                false
            ),
            Err(Error::INVALID_CALL)
        ));
    }

    #[test]
    fn hung_reset_advances_generation_and_removed_ex_never_recovers() {
        let mut d = Factory::new(Version::D3d9Ex)
            .create_device(1, 1, params())
            .unwrap();
        let initial = d.generation();
        let old = d
            .create_buffer(BufferKind::Vertex, 64, Usage(0), Pool::Default)
            .unwrap();
        d.notify_status(DeviceStatus::Hung);
        assert_eq!(d.check_device_state(), Err(Error::DEVICE_HUNG));
        assert_eq!(d.test_cooperative_level(), Ok(()));
        assert_eq!(d.reset(2, params()), Err(Error::INVALID_CALL));
        assert_eq!(d.check_device_state(), Err(Error::DEVICE_HUNG));
        d.reset(1, params()).unwrap();
        assert_eq!(d.generation(), initial + 1);
        assert_eq!(d.check_device_state(), Ok(PresentStatus::Presented));
        assert_eq!(d.set_stream(0, Some(&old), 0, 16), Err(Error::INVALID_CALL));
        let mut invalid = params();
        invalid.back_buffer_count = 100;
        assert_eq!(d.reset(1, invalid), Err(Error::INVALID_CALL));
        assert_eq!(d.generation(), initial + 1);
        assert_eq!(d.check_device_state(), Err(Error::DEVICE_LOST));
        assert_eq!(d.test_cooperative_level(), Ok(()));
        d.reset(1, params()).unwrap();
        assert_eq!(d.generation(), initial + 1);
        d.notify_status(DeviceStatus::Removed);
        d.notify_status(DeviceStatus::Ready);
        assert_eq!(d.reset(1, params()), Err(Error::DEVICE_REMOVED));
        assert_eq!(d.check_device_state(), Err(Error::DEVICE_REMOVED));
        assert_eq!(d.test_cooperative_level(), Ok(()));
        assert_eq!(d.generation(), initial + 1);
    }

    #[test]
    fn failed_reset_does_not_forget_that_hung_resources_need_a_new_generation() {
        let mut d = Factory::new(Version::D3d9Ex)
            .create_device(1, 1, params())
            .unwrap();
        let old = d
            .create_buffer(BufferKind::Vertex, 64, Usage(0), Pool::Default)
            .unwrap();
        let generation = d.generation();
        d.notify_status(DeviceStatus::Hung);
        let mut invalid = params();
        invalid.back_buffer_count = 100;
        assert_eq!(d.reset(1, invalid), Err(Error::INVALID_CALL));
        assert_eq!(d.check_device_state(), Err(Error::DEVICE_LOST));
        assert_eq!(d.test_cooperative_level(), Ok(()));
        assert_eq!(d.generation(), generation);
        d.reset(1, params()).unwrap();
        assert_eq!(d.generation(), generation + 1);
        assert_eq!(d.set_stream(0, Some(&old), 0, 16), Err(Error::INVALID_CALL));
    }

    #[test]
    fn ex_reset_rebinds_the_framebuffer_and_preserves_depth_range_and_render_state() {
        let mut d = Factory::new(Version::D3d9Ex)
            .create_device(1, 1, params())
            .unwrap();
        let mut targets = Vec::new();
        for i in 0..2 {
            let t = d
                .create_surface(
                    8,
                    4,
                    PixelFormat::Argb8888,
                    SurfaceKind::RenderTarget,
                    Pool::Default,
                    false,
                )
                .unwrap();
            d.set_render_target(i, Some(&t)).unwrap();
            targets.push(t);
        }
        let old_depth = d
            .create_surface(
                8,
                4,
                PixelFormat::Z24S8,
                SurfaceKind::Depth,
                Pool::Default,
                false,
            )
            .unwrap();
        d.set_depth_stencil(Some(&old_depth)).unwrap();
        d.set_viewport([1, 1, 3, 2], [2., 3.]).unwrap();
        d.set_scissor(crate::graphics::Rect {
            left: 1,
            top: 1,
            right: 3,
            bottom: 2,
        })
        .unwrap();
        d.set_render_state(137, 0).unwrap();
        let mut p = params();
        p.width = 17;
        p.height = 9;
        p.auto_depth = Some(PixelFormat::Z16);
        d.reset(1, p).unwrap();
        assert_eq!(d.viewport(), ([0, 0, 17, 9], [2., 3.]));
        assert_eq!(d.scissor(), d.back_buffer(0).unwrap().image().bounds());
        assert_eq!(d.render_state(137).unwrap(), 0);
        assert_eq!(
            d.render_target(0).unwrap().unwrap().id(),
            d.back_buffer(0).unwrap().id()
        );
        assert!(d.render_target(1).unwrap().is_none());
        assert_eq!(
            d.depth_stencil().unwrap().image().format(),
            PixelFormat::Z16
        );
        // Original resources survive and remain bindable.
        d.set_render_target(0, Some(&targets[0])).unwrap();
        d.set_depth_stencil(Some(&old_depth)).unwrap();
    }
    #[test]
    fn ordinary_reset_rejects_external_default_resources_but_ex_keeps_them() {
        for version in [Version::D3d8, Version::D3d9, Version::D3d9Ex] {
            let mut d = Factory::new(version)
                .create_device(42, 7, params())
                .unwrap();
            let old = d.back_buffer(0).unwrap();
            let mut p = params();
            p.width = 16;
            assert_eq!(d.reset(43, p), Err(Error::INVALID_CALL));
            if version == Version::D3d9Ex {
                d.reset(42, p).unwrap();
                assert_eq!(old.image().width(), 8);
                assert_eq!(d.back_buffer(0).unwrap().image().width(), 16);
                assert!(
                    d.create_buffer(BufferKind::Vertex, 4, Usage(0), Pool::Managed)
                        .is_err()
                );
            } else {
                assert_eq!(d.reset(42, p), Err(Error::INVALID_CALL));
                drop(old);
                d.reset(42, p).unwrap();
                let buf = d
                    .create_buffer(BufferKind::Vertex, 16, Usage(0), Pool::Default)
                    .unwrap();
                assert_eq!(d.reset(42, p), Err(Error::INVALID_CALL));
                drop(buf);
                d.reset(42, p).unwrap();
            }
        }
    }
}
#[cfg(test)]
mod lost_tests {
    use super::*;
    #[derive(Default)]
    struct Backend(crate::graphics::DeviceLoss);
    impl crate::graphics::Renderer for Backend {
        fn device_loss(&self) -> Option<crate::graphics::DeviceLoss> {
            Some(self.0.clone())
        }
        fn clear(
            &mut self,
            _: crate::graphics::Clear<'_>,
        ) -> std::result::Result<(), crate::graphics::RenderError> {
            unreachable!()
        }
        fn draw(
            &mut self,
            _: crate::graphics::Draw<'_>,
        ) -> std::result::Result<(), crate::graphics::RenderError> {
            unreachable!()
        }
    }
    #[test]
    fn replacement_recovers_classic_devices_and_cannot_revive_a_removed_ex_device() {
        let p = PresentationParameters::windowed(2, 2, PixelFormat::Argb8888);
        let old = Backend::default();
        let replacement = Backend::default();
        let mut d = Factory::for_renderer(SdkProfile::D3d9, Default::default(), &old)
            .create_device(1, 1, p)
            .unwrap();
        let mut ex = Factory::for_renderer(SdkProfile::D3d9Ex, Default::default(), &old)
            .create_device(1, 1, p)
            .unwrap();
        old.0.report();
        assert_eq!(d.test_cooperative_level(), Err(Error::DEVICE_LOST));
        assert_eq!(d.reset(1, p), Err(Error::DEVICE_LOST));
        assert_eq!(
            d.reset_on_replacement(&replacement, 2, p),
            Err(Error::INVALID_CALL)
        );
        assert_eq!(d.test_cooperative_level(), Err(Error::DEVICE_LOST));
        d.reset_on_replacement(&replacement, 1, p).unwrap();
        assert_eq!(d.test_cooperative_level(), Ok(()));
        assert_eq!(ex.test_cooperative_level(), Ok(()));
        assert_eq!(ex.check_device_state(), Err(Error::DEVICE_REMOVED));
        assert_eq!(
            ex.reset_on_replacement(&replacement, 1, p),
            Err(Error::DEVICE_REMOVED)
        );
    }
    #[test]
    fn lost_device_uses_system_memory_and_reports_loss_at_present() {
        let p = PresentationParameters::windowed(2, 2, PixelFormat::Argb8888);
        let mut d = Factory::new(Version::D3d9).create_device(1, 1, p).unwrap();
        d.notify_status(DeviceStatus::Lost);
        let dummy = d
            .create_buffer(BufferKind::Vertex, 16, Usage(0), Pool::Default)
            .unwrap();
        let mut w = dummy.lock(0, 16, LockFlags(0)).unwrap();
        w.bytes_mut().unwrap()[0] = 9;
        w.unlock().unwrap();
        assert_eq!(dummy.snapshot().unwrap()[0], 9);
        assert!(matches!(
            d.present_with(PresentRequest::full(), |_, _, _| panic!()),
            Err(Error::DEVICE_LOST)
        ));
        assert!(matches!(
            d.create_buffer(BufferKind::Vertex, 16, Usage(0), Pool::Default),
            Err(Error::DEVICE_LOST)
        ));
        d.notify_status(DeviceStatus::NotReset);
        assert_eq!(d.reset(1, p), Err(Error::INVALID_CALL));
        drop(dummy);
        d.reset(1, p).unwrap();
        assert!(
            d.create_buffer(BufferKind::Vertex, 16, Usage(0), Pool::Default)
                .is_ok()
        );
    }
}
