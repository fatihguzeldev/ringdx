use super::Image;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Rect {
    pub left: u32,
    pub top: u32,
    pub right: u32,
    pub bottom: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SignedRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl SignedRect {
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }
    pub(crate) fn full(image: &Image) -> Self {
        Self::new(0, 0, image.width() as i32, image.height() as i32)
    }
    pub(crate) fn valid(self) -> bool {
        self.left < self.right && self.top < self.bottom
    }
    pub(crate) fn intersection(self, b: Self) -> Option<Self> {
        let r = Self::new(
            self.left.max(b.left),
            self.top.max(b.top),
            self.right.min(b.right),
            self.bottom.min(b.bottom),
        );
        r.valid().then_some(r)
    }
    pub(crate) fn inside(self, b: Self) -> bool {
        self.valid()
            && self.left >= b.left
            && self.top >= b.top
            && self.right <= b.right
            && self.bottom <= b.bottom
    }
}

/// Copy source texels outside the inclusive native key range, preserving their alpha.
/// Destination coordinates are signed so clipping does not change stretch sampling.
pub struct SourceKeyBlit<'a> {
    pub source: &'a Image,
    pub source_rect: Rect,
    pub destination: &'a Image,
    pub destination_rect: [i32; 4],
    pub clips: &'a [Rect],
    pub key: (u32, u32),
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
#[cfg_attr(target_arch = "wasm32", derive(bytemuck::Pod, bytemuck::Zeroable))]
pub struct DrawVertex {
    pub clip_position: [f32; 4],
    pub color: [f32; 4],
    pub texcoord: [f32; 2],
    pub texcoord1: [f32; 2],
    /// Post-combiner specular RGB and vertex fog factor.
    pub specular_fog: [f32; 4],
    pub texcoord_z: [f32; 2],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum DrawTopology {
    PointList,
    LineList,
    #[default]
    TriangleList,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Compare {
    Never,
    Less,
    Equal,
    LessEqual,
    Greater,
    NotEqual,
    GreaterEqual,
    #[default]
    Always,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Cull {
    #[default]
    None,
    Clockwise,
    CounterClockwise,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BlendFactor {
    Zero,
    One,
    SrcColor,
    InvSrcColor,
    SrcAlpha,
    InvSrcAlpha,
    DstAlpha,
    InvDstAlpha,
    DstColor,
    InvDstColor,
    SrcAlphaSat,
    Constant,
    InvConstant,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StencilOp {
    Keep,
    Zero,
    Replace,
    IncrementClamp,
    DecrementClamp,
    Invert,
    IncrementWrap,
    DecrementWrap,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct StencilState {
    pub test: Compare,
    pub fail: StencilOp,
    pub depth_fail: StencilOp,
    pub pass: StencilOp,
    pub read_mask: u8,
    pub write_mask: u8,
}
impl StencilState {
    pub fn writes(self) -> bool {
        self.write_mask != 0
            && [self.fail, self.depth_fail, self.pass]
                .iter()
                .any(|op| *op != StencilOp::Keep)
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct DrawState {
    pub topology: DrawTopology,
    pub depth_test: Compare,
    pub depth_write: bool,
    pub cull: Cull,
    pub blend: Option<(BlendFactor, BlendFactor)>,
    pub alpha_test: Compare,
    pub alpha_ref: u8,
    pub stencil: Option<StencilState>,
    pub specular_add: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum AddressMode {
    #[default]
    Wrap,
    Mirror,
    Clamp,
    Border,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct SamplerState {
    pub address_u: AddressMode,
    pub address_v: AddressMode,
    pub linear_min: bool,
    pub linear_mag: bool,
    pub linear_mip: bool,
}
impl SamplerState {
    pub(crate) fn border_filter(self) -> u8 {
        let axes = u8::from(self.address_u == AddressMode::Border)
            | u8::from(self.address_v == AddressMode::Border) << 1;
        if axes == 0 {
            return 0;
        }
        axes | u8::from(self.linear_mag) << 2
            | u8::from(self.linear_min) << 3
            | u8::from(self.linear_mip) << 4
    }
}
/// Each channel implements a D3DTEXTUREOP with two D3DTA operands.
/// Zero disables this stage. Operand 1 occupies bits 8-13 and operand 2 bits 16-21.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct StageProgram {
    pub rgb: u32,
    pub alpha: u32,
    pub color_key: bool,
    pub lod_bias_bits: u32,
    pub border_filter: u8,
    pub cube: bool,
}
#[derive(Clone, Copy, Debug, Default)]
pub struct BumpMapping {
    /// Native matrix entries in D3DTSS_BUMPENVMAT00, 01, 10, 11 order.
    pub matrix: [f32; 4],
    pub luminance_scale: f32,
    pub luminance_offset: f32,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct TextureStage<'a> {
    pub image: Option<&'a Image>,
    pub coverage: Option<&'a Image>,
    pub mips: &'a [Image],
    pub coverage_mips: &'a [Image],
    pub cube_faces: u8,
    pub border_color: u32,
    pub bump: Option<BumpMapping>,
    pub program: StageProgram,
    pub sampler: SamplerState,
}
/// Resolved backing allocations, borrowed for the duration of an immediate draw.
pub struct Draw<'a> {
    pub target: &'a Image,
    pub depth: Option<&'a Image>,
    pub stages: [TextureStage<'a>; 2],
    pub texture_factor: u32,
    pub stencil_reference: u8,
    pub fog_color: u32,
    pub vertices: &'a [DrawVertex],
    /// Empty for a non-indexed draw.
    pub indices: &'a [u32],
    pub state: DrawState,
}

/// Identifies one exact snapshot of the prepared vertices and indices.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PreparedGeometryId(std::num::NonZeroU64);

impl PreparedGeometryId {
    pub(crate) fn allocate() -> Option<Self> {
        use std::sync::atomic::{AtomicU64, Ordering};

        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = NEXT
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .ok()?;
        std::num::NonZeroU64::new(id).map(Self)
    }
}

/// A draw whose geometry snapshot can be recognized across submissions.
pub struct PreparedDraw<'a> {
    draw: Draw<'a>,
    id: PreparedGeometryId,
}

impl<'a> PreparedDraw<'a> {
    pub(crate) fn new(draw: Draw<'a>, id: PreparedGeometryId) -> Self {
        Self { draw, id }
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn parts(&self) -> (&Draw<'a>, PreparedGeometryId) {
        (&self.draw, self.id)
    }

    pub fn into_parts(self) -> (Draw<'a>, PreparedGeometryId) {
        (self.draw, self.id)
    }
}

pub struct Clear<'a> {
    pub target: &'a Image,
    pub depth: Option<&'a Image>,
    /// Empty to clear the entire attachment.
    pub rects: &'a [Rect],
    pub color: Option<[f32; 4]>,
    pub z: Option<f32>,
    pub stencil: Option<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenderError {
    InvalidCall,
    Unsupported,
    DeviceLost,
    OutOfMemory,
    WouldBlock,
}

/// The API supplies validated, resolved state. Implementations can encode it
/// immediately or retain the necessary allocations until their GPU work retires.
#[derive(Clone, Copy, Debug)]
pub struct DeviceLimits {
    pub texture_2d: u32,
    pub texture_3d: u32,
    pub buffer_bytes: u64,
    pub streams: u32,
    pub stride: u32,
    pub render_targets: u32,
}
impl Default for DeviceLimits {
    fn default() -> Self {
        Self {
            texture_2d: 8192,
            texture_3d: 256,
            buffer_bytes: 256 << 20,
            streams: 8,
            stride: 2048,
            render_targets: 4,
        }
    }
}
/// Shared with logical devices so loss is observable before the next queue operation.
#[derive(Clone, Default)]
pub struct DeviceLoss(std::sync::Arc<std::sync::atomic::AtomicBool>);
impl DeviceLoss {
    pub fn report(&self) {
        self.0.store(true, std::sync::atomic::Ordering::Release);
    }
    pub fn is_lost(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::Acquire)
    }
}

pub trait Renderer {
    fn device_loss(&self) -> Option<DeviceLoss> {
        None
    }
    fn device_limits(&self) -> DeviceLimits {
        DeviceLimits::default()
    }

    fn image_resident(&self, _image: &Image) -> bool {
        false
    }
    fn evict_buffer(&mut self, _data: &std::rc::Rc<[u8]>) -> Result<(), RenderError> {
        Err(RenderError::Unsupported)
    }
    fn buffer_resident(&self, _data: &std::rc::Rc<[u8]>) -> bool {
        false
    }

    /// Make the last GPU producer visible at an explicitly requested CPU read boundary.
    fn synchronize_image(
        &mut self,
        image: &Image,
    ) -> impl std::future::Future<Output = Result<(), RenderError>>
    where
        Self: Sized,
    {
        std::future::ready(if image.cpu_is_current() {
            Ok(())
        } else {
            Err(RenderError::Unsupported)
        })
    }

    /// Present this image to the configured full-window output in command order.
    fn present_image(&mut self, _image: &Image) -> Result<(), RenderError> {
        Err(RenderError::Unsupported)
    }

    /// Route one submit to its host window while keeping the queue and resources on this renderer.
    fn with_present_window<T>(
        &mut self,
        window: u64,
        primary: u64,
        submit: impl FnOnce(&mut Self) -> Result<T, RenderError>,
    ) -> Result<T, RenderError>
    where
        Self: Sized,
    {
        if window != primary {
            return Err(RenderError::Unsupported);
        }
        submit(self)
    }

    /// Copy the requested back-buffer region into the retained client-area contents.
    fn present_copy_image(
        &mut self,
        image: &Image,
        source: Option<SignedRect>,
        destination: Option<SignedRect>,
        dirty: Option<&[SignedRect]>,
        gamma: Option<&std::rc::Rc<[[u16; 256]; 3]>>,
    ) -> Result<(), RenderError> {
        if source.is_some() || destination.is_some() || dirty.is_some() {
            return Err(RenderError::Unsupported);
        }
        if let Some(gamma) = gamma {
            self.present_gamma_image(image, gamma)
        } else {
            self.present_image(image)
        }
    }

    /// A canvas rendering opportunity. This receipt cannot confirm physical scanout.
    fn next_display_refresh(
        &mut self,
        _periods: u8,
    ) -> Result<Option<BlitCompletion>, RenderError> {
        Ok(None)
    }

    fn present_gamma_image(
        &mut self,
        _image: &Image,
        _gamma: &std::rc::Rc<[[u16; 256]; 3]>,
    ) -> Result<(), RenderError> {
        Err(RenderError::Unsupported)
    }

    fn timestamp_frequency(&self) -> Option<u64> {
        None
    }
    fn timestamp(&mut self) -> Result<GpuTimestamp, RenderError> {
        Err(RenderError::Unsupported)
    }

    /// Submit pending work without waiting for completion or manufacturing another fence.
    fn submit_pending(&mut self) -> Result<(), RenderError> {
        Ok(())
    }
    /// Reclaim unused cached resources without changing the contents of live images.
    fn compact(&mut self) -> Result<(), RenderError> {
        Ok(())
    }
    /// After an accepted copy/fill, supply a fence for this submission. A
    /// synchronous backend has no outstanding work.
    fn blit_completion(&mut self) -> Result<Option<BlitCompletion>, RenderError> {
        Ok(None)
    }
    /// Draw a slice of immutable vertex storage. The first vertex is relative to
    /// the allocation; an immediate renderer can consume the supplied slice.
    fn draw_static(
        &mut self,
        draw: Draw<'_>,
        _storage: &std::rc::Rc<[DrawVertex]>,
        _first: u32,
    ) -> Result<(), RenderError> {
        self.draw(draw)
    }
    /// Draw the current state with geometry belonging to this exact snapshot.
    fn draw_prepared(&mut self, prepared: PreparedDraw<'_>) -> Result<(), RenderError> {
        self.draw(prepared.draw)
    }
    fn draw(&mut self, draw: Draw<'_>) -> Result<(), RenderError>;
    fn clear(&mut self, clear: Clear<'_>) -> Result<(), RenderError>;
    /// Write one component of a depth/stencil attachment. Each source word holds
    /// a normalized f32 depth as bits, or a stencil byte in its low eight bits.
    fn write_depth_plane(
        &mut self,
        _target: &Image,
        _rect: Rect,
        _stencil: bool,
        _words: &[u32],
    ) -> Result<(), RenderError> {
        Err(RenderError::Unsupported)
    }

    /// Replace depth from the matching source coordinates, preserving stencil.
    fn copy_depth_field(
        &mut self,
        _field: &Image,
        _depth: &Image,
        _rects: &[Rect],
    ) -> Result<(), RenderError> {
        Err(RenderError::Unsupported)
    }
    fn preload(&mut self, _image: &Image) -> Result<(), RenderError> {
        Err(RenderError::Unsupported)
    }
    fn evict(&mut self, _image: &Image) -> Result<(), RenderError> {
        Err(RenderError::Unsupported)
    }
    fn resolve_indexed(
        &mut self,
        _indices: &Image,
        _palette: &Image,
    ) -> Result<Image, RenderError> {
        Err(RenderError::Unsupported)
    }
    fn blit_source_key(&mut self, _blit: SourceKeyBlit<'_>) -> Result<(), RenderError> {
        Err(RenderError::Unsupported)
    }
    fn stretch_rect(
        &mut self,
        _src: &Image,
        _source: Rect,
        _dst: &Image,
        _target: Rect,
        _linear: bool,
    ) -> Result<(), RenderError> {
        Err(RenderError::Unsupported)
    }
    /// Copy one native-format rectangle without a CPU visibility boundary.
    fn copy_rect(
        &mut self,
        _source: &Image,
        _region: Rect,
        _dest: &Image,
        _x: u32,
        _y: u32,
    ) -> Result<(), RenderError> {
        Err(RenderError::Unsupported)
    }
}

/// Backend completion of an issued blit. Queue retirement is independent of
/// whether a presentation has reached the display.
#[derive(Debug, Default)]
struct Completion {
    retired: std::sync::atomic::AtomicBool,
    waiters: std::sync::OnceLock<std::sync::Mutex<Vec<std::task::Waker>>>,
}
#[derive(Clone, Debug, Default)]
pub struct BlitCompletion(std::sync::Arc<Completion>);
impl BlitCompletion {
    pub fn complete(&self) {
        if self
            .0
            .retired
            .swap(true, std::sync::atomic::Ordering::AcqRel)
        {
            return;
        }
        if let Some(waiters) = self.0.waiters.get() {
            let list = std::mem::take(&mut *waiters.lock().unwrap());
            for waiter in list {
                waiter.wake();
            }
        }
    }
    pub fn is_complete(&self) -> bool {
        self.0.retired.load(std::sync::atomic::Ordering::Acquire)
    }
    /// Suspend the requesting guest call until this particular GPU submission retires.
    pub async fn wait(&self) {
        std::future::poll_fn(|cx| {
            if self.is_complete() {
                return std::task::Poll::Ready(());
            }
            let mut waiters = self.0.waiters.get_or_init(Default::default).lock().unwrap();
            if self.is_complete() {
                return std::task::Poll::Ready(());
            }
            if !waiters.iter().any(|w| w.will_wake(cx.waker())) {
                waiters.push(cx.waker().clone());
            }
            std::task::Poll::Pending
        })
        .await
    }
}

/// A timestamp published once the GPU has reached a marker and its value is readable.
#[derive(Clone, Default, Debug)]
pub struct GpuTimestamp(std::sync::Arc<std::sync::OnceLock<Result<u64, RenderError>>>);
impl GpuTimestamp {
    pub fn finish(&self, value: Result<u64, RenderError>) {
        let _ = self.0.set(value);
    }
    pub fn read(&self) -> Option<Result<u64, RenderError>> {
        self.0.get().copied()
    }
}
