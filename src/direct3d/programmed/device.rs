use super::{
    resources::{Handle, Life},
    *,
};
use crate::graphics::{Clear, Image, PixelFormat, Rect, Renderer};
use std::{collections::VecDeque, rc::Weak};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SwapEffect {
    Discard,
    Flip,
    Copy,
    FlipEx,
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
    fn checked(mut self, version: Version) -> Result<Self> {
        self.back_buffer_count = self.back_buffer_count.max(1);
        if self.width == 0
            || self.height == 0
            || self.back_buffer_count > if version == Version::D3d9Ex { 30 } else { 3 }
            || self.swap_effect == SwapEffect::FlipEx
                && (version != Version::D3d9Ex || !self.windowed || self.flags & 1 != 0)
            || self.swap_effect == SwapEffect::Copy && self.back_buffer_count != 1
            || self.windowed && self.refresh_hz != 0
            || !matches!(self.interval, 0 | 1 | 2 | 4 | 8 | 0x80000000)
            || self.windowed && matches!(self.interval, 2 | 4 | 8)
            || self.auto_depth.is_some_and(|f| !f.is_depth())
        {
            return Err(Error::INVALID_CALL);
        }
        if self.multisample != 0
            || self.quality != 0
            || !matches!(
                self.format,
                PixelFormat::Argb8888
                    | PixelFormat::Xrgb8888
                    | PixelFormat::Rgb565
                    | PixelFormat::Rgb555
            )
        {
            return Err(Error::NOT_AVAILABLE);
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
pub struct PresentRequest {
    pub source: Option<Rect>,
    pub destination: Option<Rect>,
    pub window_override: Option<u64>,
    pub dirty_region: bool,
    pub flags: u32,
}
impl PresentRequest {
    pub fn full() -> Self {
        Self {
            source: None,
            destination: None,
            window_override: None,
            dirty_region: false,
            flags: 0,
        }
    }
}
pub struct Presented {
    pub image: Image,
    pub count: u64,
    pub status: PresentStatus,
}
struct Chain {
    buffers: Vec<Surface>,
    depth: Option<Surface>,
    cursor: usize,
}
impl Chain {
    fn new(id: u64, generation: u64, p: PresentationParameters) -> Result<Self> {
        let mut buffers = Vec::new();
        for _ in 0..p.back_buffer_count {
            buffers.push(Surface::new(
                Handle::new(id, generation, Pool::Default, true)?,
                p.width,
                p.height,
                p.format,
                SurfaceKind::RenderTarget,
                Usage(Usage::RENDER_TARGET),
                p.flags & 1 != 0,
            )?);
        }
        let depth = p
            .auto_depth
            .map(|f| {
                Surface::new(
                    Handle::new(id, generation, Pool::Default, true)?,
                    p.width,
                    p.height,
                    f,
                    SurfaceKind::Depth,
                    Usage(Usage::DEPTH_STENCIL),
                    false,
                )
            })
            .transpose()?;
        Ok(Self {
            buffers,
            depth,
            cursor: 0,
        })
    }
    fn back(&self, index: usize) -> Result<&Surface> {
        if index >= self.buffers.len() {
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
    pub(super) owner: u64,
    pub(super) factory: Factory,
    pub(super) creation: DeviceCreation,
    pub(super) version: Version,
    pub(super) generation: u64,
    pub(super) thread: u64,
    pub(super) process: u64,
    pub(super) resources: Vec<Weak<Life>>,
    pub(super) programs: super::draw::Programs,
    pub(super) patches: super::patch::PatchCache,
    pub(super) objects: super::shader::ShaderObjects,
    pub(super) state: super::state::State,
    status: DeviceStatus,
    pub(super) scene: bool,
    params: PresentationParameters,
    chain: Chain,
    pub(super) targets: [Option<Surface>; 4],
    pub(super) depth: Option<Surface>,
    pub(super) resetting: bool,
    pub(super) recording: Option<super::state::Capture>,
    submitted_presents: VecDeque<(u64, crate::graphics::BlitCompletion)>,
    pub(super) present_count: u64,
    frame_latency: u32,
    priority: i32,
    occluded: bool,
    mode_changed: bool,
}
impl Device {
    pub(super) fn new(
        factory: Factory,
        creation: DeviceCreation,
        thread: u64,
        process: u64,
        params: PresentationParameters,
    ) -> Result<Self> {
        let version = factory.version();
        let params = params.checked(version)?;
        let owner = new_id()?;
        let chain = Chain::new(owner, 1, params)?;
        let mut targets: [Option<Surface>; 4] = Default::default();
        targets[0] = Some(chain.back(0)?.reference(false));
        let depth = chain.depth.clone();
        Ok(Self {
            owner,
            factory,
            creation,
            version,
            generation: 1,
            thread,
            process,
            scene: false,
            resources: Vec::new(),
            programs: Default::default(),
            patches: Default::default(),
            objects: Default::default(),
            state: super::state::State::new(version, params),
            params,
            chain,
            targets,
            depth,
            status: DeviceStatus::Ready,
            resetting: false,
            recording: None,
            submitted_presents: VecDeque::new(),
            present_count: 0,
            frame_latency: 3,
            priority: 0,
            occluded: false,
            mode_changed: false,
        })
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
    pub fn generation(&self) -> u64 {
        self.generation
    }
    pub fn presentation_parameters(&self) -> PresentationParameters {
        self.params
    }
    pub fn notify_status(&mut self, status: DeviceStatus) {
        if self.status != DeviceStatus::Removed {
            self.status = status
        }
    }
    pub fn set_window_state(&mut self, occluded: bool, mode_changed: bool) {
        self.occluded = occluded;
        self.mode_changed = mode_changed
    }
    pub fn test_cooperative_level(&self) -> Result<()> {
        if self.version == Version::D3d9Ex {
            return Ok(());
        }
        self.live()
    }
    pub(super) fn live(&self) -> Result<()> {
        match self.status {
            DeviceStatus::Ready => Ok(()),
            DeviceStatus::Lost => Err(Error::DEVICE_LOST),
            DeviceStatus::NotReset => Err(Error::DEVICE_NOT_RESET),
            DeviceStatus::Hung => Err(Error::DEVICE_HUNG),
            DeviceStatus::Removed => Err(Error::DEVICE_REMOVED),
        }
    }
    pub fn check_device_state(&self) -> Result<PresentStatus> {
        if self.version != Version::D3d9Ex {
            return Err(Error::INVALID_CALL);
        }
        self.live()?;
        Ok(if self.occluded {
            PresentStatus::Occluded
        } else if self.mode_changed {
            PresentStatus::ModeChanged
        } else {
            PresentStatus::Presented
        })
    }
    pub fn begin_scene(&mut self) -> Result<()> {
        self.live()?;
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
        Ok(())
    }
    pub fn reset(&mut self, thread: u64, params: PresentationParameters) -> Result<()> {
        if thread != self.thread || self.resetting || self.scene || self.recording.is_some() {
            return Err(Error::INVALID_CALL);
        }
        if self.status == DeviceStatus::Removed {
            return Err(Error::DEVICE_REMOVED);
        }
        let ex = self.version == Version::D3d9Ex;
        let result = (|| {
            let params = params.checked(self.version)?;
            self.resources.retain(|r| r.strong_count() != 0);
            if self.resources.iter().filter_map(Weak::upgrade).any(|r| {
                r.leases.get() != 0 || !ex && r.pool == Pool::Default && r.external.get() != 0
            }) || !ex && self.chain.held()
            {
                return Err(Error::INVALID_CALL);
            }
            let preserve = ex && self.status != DeviceStatus::Hung;
            let generation = if preserve {
                self.generation
            } else {
                self.generation.checked_add(1).ok_or(Error::OUT_OF_MEMORY)?
            };
            let chain = Chain::new(self.owner, generation, params)?;
            let replaces_target = self.targets[0]
                .as_ref()
                .is_some_and(|s| self.chain.buffers.iter().any(|b| b.id() == s.id()));
            let replaces_depth = self
                .depth
                .as_ref()
                .is_none_or(|s| self.chain.depth.as_ref().is_some_and(|d| d.id() == s.id()));
            if !preserve {
                self.patches = Default::default();
                self.objects.reset_tokens();
                self.state = super::state::State::new(self.version, params);
                self.targets = Default::default();
            }
            if !preserve || replaces_target {
                self.targets[0] = Some(chain.back(0)?.reference(false))
            }
            if !preserve || replaces_depth {
                self.depth = chain.depth.clone()
            }
            self.chain = chain;
            self.params = params;
            self.generation = generation;
            self.scene = false;
            self.status = DeviceStatus::Ready;
            self.mode_changed = false;
            self.submitted_presents.clear();
            Ok(())
        })();
        if result.is_err() && self.status != DeviceStatus::NotReset {
            self.status = DeviceStatus::Lost
        }
        result
    }
    pub(super) fn new_handle(&mut self, pool: Pool) -> Result<Handle> {
        self.live()?;
        if pool == Pool::Managed && self.version == Version::D3d9Ex {
            return Err(Error::INVALID_CALL);
        }
        let h = Handle::new(self.owner, self.generation, pool, false)?;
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
        if usage.contains(Usage::TEXT_API)
            && (self.version != Version::D3d9Ex
                || kind != BufferKind::Vertex
                || pool != Pool::Default)
            || pool == Pool::Scratch
            || pool == Pool::Managed && usage.contains(Usage::DYNAMIC)
            || usage.0
                & !(Usage::DYNAMIC
                    | Usage::WRITE_ONLY
                    | Usage::TEXT_API
                    | 0x10
                    | 0x20
                    | 0x40
                    | 0x80)
                != 0
        {
            return Err(Error::INVALID_CALL);
        }
        Buffer::new(self.new_handle(pool)?, kind, len, usage)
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
        let usage = match kind {
            SurfaceKind::Plain if pool != Pool::Managed && !format.is_depth() => Usage(0),
            SurfaceKind::RenderTarget if pool == Pool::Default && !format.is_depth() => {
                Usage(Usage::RENDER_TARGET)
            }
            SurfaceKind::Depth if pool == Pool::Default && format.is_depth() => {
                Usage(Usage::DEPTH_STENCIL)
            }
            _ => return Err(Error::INVALID_CALL),
        };
        let h = self.new_handle(pool)?;
        Ok(Surface::new(
            h,
            width,
            height,
            format,
            kind,
            usage,
            lockable || kind == SurfaceKind::Plain,
        )?
        .reference(true))
    }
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
        if self.version == Version::D3d8 && kind == TextureKind::Cube && !width.is_power_of_two() {
            return Err(Error::INVALID_CALL);
        }
        if usage.0 & !(Usage::RENDER_TARGET | Usage::DEPTH_STENCIL | Usage::DYNAMIC) != 0
            || usage.0 & (Usage::RENDER_TARGET | Usage::DEPTH_STENCIL) != 0
                && (pool != Pool::Default || kind == TextureKind::Volume)
            || usage.contains(Usage::RENDER_TARGET) && usage.contains(Usage::DEPTH_STENCIL)
            || format.is_depth() != usage.contains(Usage::DEPTH_STENCIL)
            || usage.contains(Usage::DYNAMIC) && pool == Pool::Managed
        {
            return Err(Error::INVALID_CALL);
        }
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
    pub fn render_target(&self, index: usize) -> Result<Option<Surface>> {
        Ok(self
            .targets
            .get(index)
            .ok_or(Error::INVALID_CALL)?
            .as_ref()
            .map(|s| s.reference(true)))
    }
    pub fn depth_stencil(&self) -> Option<Surface> {
        self.depth.as_ref().map(|s| s.reference(true))
    }
    pub fn set_render_target(&mut self, index: usize, target: Option<&Surface>) -> Result<()> {
        if index >= 4
            || self.version == Version::D3d8 && index != 0
            || index == 0 && target.is_none()
        {
            return Err(Error::INVALID_CALL);
        }
        if let Some(s) = target {
            self.validate(s.life())?;
            if !s.usage.contains(Usage::RENDER_TARGET) {
                return Err(Error::INVALID_CALL);
            }
        }
        self.targets[index] = target.map(|s| s.reference(false));
        if index == 0 {
            let s = target.unwrap();
            self.state.viewport = [0, 0, s.image.width(), s.image.height()]
        }
        Ok(())
    }
    pub fn set_depth_stencil(&mut self, depth: Option<&Surface>) -> Result<()> {
        if let Some(d) = depth {
            self.validate(d.life())?;
            if !d.usage.contains(Usage::DEPTH_STENCIL) {
                return Err(Error::INVALID_CALL);
            }
        }
        self.depth = depth.map(|s| s.reference(false));
        Ok(())
    }
    pub fn clear(
        &self,
        r: &mut impl Renderer,
        rects: &[Rect],
        color: Option<[f32; 4]>,
        z: Option<f32>,
        stencil: Option<u8>,
    ) -> Result<()> {
        self.live()?;
        let target = self.targets[0].as_ref().ok_or(Error::INVALID_CALL)?;
        r.clear(Clear {
            target: &target.image,
            depth: self.depth.as_ref().map(|s| &s.image),
            rects,
            color,
            z,
            stencil,
        })?;
        Ok(())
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
        self.present_count
    }
    pub fn present(&mut self, r: &mut impl Renderer, request: PresentRequest) -> Result<Presented> {
        const DO_NOT_WAIT: u32 = 1;
        const DO_NOT_FLIP: u32 = 4;
        const LINEAR: u32 = 2;
        const FORCE_IMMEDIATE: u32 = 0x100;
        self.live()?;
        if self.scene
            || request.flags & !(DO_NOT_WAIT | DO_NOT_FLIP | LINEAR | FORCE_IMMEDIATE) != 0
        {
            return Err(Error::INVALID_CALL);
        }
        let p = self.params;
        if p.swap_effect == SwapEffect::FlipEx
            && (request.source.is_some()
                || request.destination.is_some()
                || request.window_override.is_some()
                || request.dirty_region)
            || p.swap_effect != SwapEffect::FlipEx && request.flags & FORCE_IMMEDIATE != 0
            || p.swap_effect != SwapEffect::Copy
                && (request.source.is_some()
                    || request.destination.is_some()
                    || request.dirty_region)
            || request.flags & DO_NOT_FLIP != 0 && p.swap_effect != SwapEffect::FlipEx
        {
            return Err(Error::INVALID_CALL);
        }
        if request.flags & LINEAR != 0 {
            return Err(Error::NOT_AVAILABLE);
        }
        if let Some(s) = request.source
            && (s.left >= s.right || s.top >= s.bottom || s.right > p.width || s.bottom > p.height)
        {
            return Err(Error::INVALID_CALL);
        }
        if self.version == Version::D3d9Ex && (self.occluded || self.mode_changed) {
            return Ok(Presented {
                image: self.chain.back(0)?.image.clone(),
                count: self.present_count,
                status: self.check_device_state()?,
            });
        }
        self.submitted_presents.retain(|(_, f)| !f.is_complete());
        if self.submitted_presents.len() >= self.frame_latency as usize {
            return Err(Error::WAS_STILL_DRAWING);
        }
        let image = self.chain.back(0)?.image.clone();
        let count = self
            .present_count
            .checked_add(1)
            .ok_or(Error::OUT_OF_MEMORY)?;
        let fence = r.blit_completion()?;
        if let Some(fence) = fence {
            self.submitted_presents.push_back((count, fence))
        }
        self.present_count = count;
        if matches!(
            p.swap_effect,
            SwapEffect::Flip | SwapEffect::FlipEx | SwapEffect::Discard
        ) && request.flags & DO_NOT_FLIP == 0
        {
            let old = self.chain.back(0)?.id();
            self.chain.cursor = (self.chain.cursor + 1) % self.chain.buffers.len();
            if self.targets[0].as_ref().is_some_and(|s| s.id() == old) {
                self.targets[0] = Some(self.chain.back(0)?.reference(false))
            }
        }
        Ok(Presented {
            image,
            count,
            status: PresentStatus::Presented,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn params() -> PresentationParameters {
        PresentationParameters::windowed(8, 4, PixelFormat::Argb8888)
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
