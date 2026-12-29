use super::BlitCompletion;
use super::{Image, PixelFormat};

#[derive(Clone, Copy, Debug)]
pub struct BufferImageCopy {
    pub offset: u32,
    pub pitch: u32,
    pub region: Rect,
    pub to_image: bool,
}

impl BufferImageCopy {
    pub fn byte_len(self, image: &Image) -> Option<u32> {
        self.plane_byte_len(image, super::modern::TextureAspect::Color)
    }

    pub(crate) fn plane_byte_len(
        self,
        image: &Image,
        aspect: super::modern::TextureAspect,
    ) -> Option<u32> {
        use super::modern::TextureAspect::*;
        let format = image.format();
        let (row, rows, alignment) = if aspect == Color {
            let region = image.region_layout(self.region).ok()?;
            if format.is_depth() || format.block_bytes() == 0 {
                return None;
            }
            (
                u32::try_from(region.row_bytes).ok()?,
                region.rows as u32,
                format.block_bytes(),
            )
        } else {
            if self.region != image.bounds() {
                return None;
            }
            let bytes = match (format, aspect) {
                (PixelFormat::Z16, Depth) => 2,
                (PixelFormat::Z24S8 | PixelFormat::Z32FloatS8, Stencil) => 1,
                (PixelFormat::Z24S8 | PixelFormat::Z32Float | PixelFormat::Z32FloatS8, Depth) => 4,
                _ => return None,
            };
            (image.width().checked_mul(bytes)?, image.height(), 4)
        };
        if image.sample_count() != 1
            || !self.offset.is_multiple_of(alignment)
            || !self.pitch.is_multiple_of(256)
            || self.pitch < row
        {
            return None;
        }
        (rows - 1).checked_mul(self.pitch)?.checked_add(row)
    }
}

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

/// Source crop and axis-aligned placement in destination pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PresentationTransform {
    /// [0, 0] selects the entire source.
    pub source_extent: [u32; 2],
    pub scale: [f32; 2],
    pub offset: [f32; 2],
}

impl PresentationTransform {
    pub fn is_identity(&self) -> bool {
        self.source_extent == [0; 2] && self.scale == [1.0; 2] && self.offset == [0.0; 2]
    }
}

impl Default for PresentationTransform {
    fn default() -> Self {
        Self {
            source_extent: [0; 2],
            scale: [1.0; 2],
            offset: [0.0; 2],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FlipTiming {
    pub presents: u32,
    pub refresh: u32,
    pub clock_ns: u64,
}

#[derive(Clone)]
pub struct PresentOutputRestriction {
    monitor: u64,
    retired: BlitCompletion,
}

impl PresentOutputRestriction {
    pub fn new(monitor: u64, retired: BlitCompletion) -> Self {
        Self { monitor, retired }
    }

    pub fn live_monitor(&self) -> Option<u64> {
        (!self.retired.is_complete()).then_some(self.monitor)
    }

    pub fn allows(&self, monitor: u64) -> bool {
        self.live_monitor() == Some(monitor)
    }
}

/// A decoder slice and its presentation geometry, captured by the accepted frame.
pub struct VideoPresentation<'a> {
    pub luma: &'a Image,
    pub chroma: &'a Image,
    pub source: Rect,
    pub target: SignedRect,
    pub extent: [u32; 2],
    pub color_flags: u32,
    pub ten_bit: bool,
    pub chroma_siting: [f32; 2],
    pub interval: u8,
    pub restart: bool,
    pub restricted_output: Option<&'a PresentOutputRestriction>,
    pub statistics: &'a FlipStatistics,
    pub surface_lease: std::rc::Rc<dyn std::any::Any>,
}

#[derive(Default)]
struct FlipSequence {
    presents: u32,
    latest: Option<FlipTiming>,
    queried: bool,
}

#[derive(Clone, Default)]
pub struct FlipStatistics(std::rc::Rc<std::cell::RefCell<FlipSequence>>);

impl FlipStatistics {
    pub fn record(&self, refresh: u32, clock_ns: u64) {
        let mut sequence = self.0.borrow_mut();
        if sequence.latest.is_some_and(|t| clock_ns < t.clock_ns) {
            sequence.queried = false;
        }
        sequence.presents = sequence.presents.wrapping_add(1);
        sequence.latest = Some(FlipTiming {
            presents: sequence.presents,
            refresh,
            clock_ns,
        });
    }

    pub fn latest(&self) -> Option<FlipTiming> {
        self.0.borrow().latest
    }

    pub(crate) fn query(&self) -> Option<FlipTiming> {
        let mut sequence = self.0.borrow_mut();
        if std::mem::replace(&mut sequence.queried, true) {
            sequence.latest
        } else {
            None
        }
    }

    pub(crate) fn replacement(&self) -> Self {
        let next = Self::default();
        next.0.borrow_mut().presents = self.0.borrow().presents;
        next
    }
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

/// Integer nearest-neighbor color blit. Keys and the ROP3 truth table
/// operate on native words. A missing source contributes zero.
pub struct NativeBlit<'a> {
    pub source: Option<&'a Image>,
    pub palette: Option<&'a Image>,
    pub source_rect: Rect,
    pub destination: &'a Image,
    pub destination_rect: [i32; 4],
    pub clips: &'a [Rect],
    pub source_key: Option<(u32, u32)>,
    pub destination_key: Option<(u32, u32)>,
    pub mirror: [bool; 2],
    pub table: u8,
    pub pattern: u32,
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
    Src1Color,
    InvSrc1Color,
    Src1Alpha,
    InvSrc1Alpha,
}

impl BlendFactor {
    pub(crate) fn uses_second_source(self) -> bool {
        matches!(
            self,
            Self::Src1Color | Self::InvSrc1Color | Self::Src1Alpha | Self::InvSrc1Alpha
        )
    }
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
    pub texture_array_layers: u32,
    pub buffer_bytes: u64,
    pub streams: u32,
    pub stride: u32,
    pub render_targets: u32,
    pub multisample_four: bool,
}
impl Default for DeviceLimits {
    fn default() -> Self {
        Self {
            texture_2d: 8192,
            texture_3d: 256,
            texture_array_layers: 256,
            buffer_bytes: 256 << 20,
            streams: 8,
            stride: 2048,
            render_targets: 4,
            multisample_four: false,
        }
    }
}
#[cfg(test)]
#[test]
fn pitched_copy_counts_only_the_live_bytes_of_the_last_block_row() {
    use crate::graphics::{CompressedFormat, PixelFormat};
    let image = Image::new(9, 5, PixelFormat::Compressed(CompressedFormat::Bc1Unorm)).unwrap();
    let mut copy = BufferImageCopy {
        offset: 8,
        pitch: 256,
        region: image.bounds(),
        to_image: true,
    };
    assert_eq!(copy.byte_len(&image), Some(256 + 24));
    copy.region.left = 1;
    assert_eq!(copy.byte_len(&image), None);
    copy.region.left = 4;
    copy.offset = 4;
    assert_eq!(copy.byte_len(&image), None);
    copy.offset = 0;
    copy.pitch = 255;
    assert_eq!(copy.byte_len(&image), None);
    copy.pitch = u32::MAX - 255;
    copy.region.top = 4;
    assert_eq!(copy.byte_len(&image), Some(16));
    let linear = Image::new(9, 5, PixelFormat::Abgr8888).unwrap();
    copy.region = linear.bounds();
    assert_eq!(copy.byte_len(&linear), None);
}

#[cfg(test)]
#[test]
fn renderer_loss_retires_an_operation_even_when_its_work_never_completes() {
    use std::future::{Future, pending};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use std::task::{Context, Poll, Wake, Waker};

    #[derive(Default)]
    struct Guest(AtomicUsize);
    impl Wake for Guest {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    let loss = DeviceLoss::default();
    let guest = Arc::new(Guest::default());
    let waker = Waker::from(guest.clone());
    let mut context = Context::from_waker(&waker);
    let mut operation = std::pin::pin!(loss.while_live(pending::<()>()));
    assert!(operation.as_mut().poll(&mut context).is_pending());

    loss.report();
    loss.report();
    assert_eq!(guest.0.load(Ordering::Relaxed), 1);
    assert_eq!(
        operation.as_mut().poll(&mut context),
        Poll::Ready(Err(RenderError::DeviceLost))
    );
}

/// Shared with logical devices so loss is observable before the next queue operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum DeviceLossReason {
    Removed = 1,
    DriverInternal = 2,
}

pub(crate) trait LossListener: Send + Sync {
    fn lost(&self);
}

#[derive(Default)]
struct DeviceLossState {
    backend: Option<DeviceLoss>,
    listeners: std::sync::Mutex<Vec<std::sync::Weak<dyn LossListener>>>,
    completion: BlitCompletion,
    reason: std::sync::atomic::AtomicU8,
}

impl DeviceLossState {
    fn report_reason(&self, reason: DeviceLossReason) {
        use std::sync::atomic::Ordering;
        if self
            .reason
            .compare_exchange(0, reason as u8, Ordering::Release, Ordering::Relaxed)
            .is_ok()
        {
            let listeners = std::mem::take(&mut *self.listeners.lock().unwrap());
            for listener in listeners
                .into_iter()
                .filter_map(|listener| listener.upgrade())
            {
                listener.lost();
            }
            self.completion.complete();
        }
    }
}

impl LossListener for DeviceLossState {
    fn lost(&self) {
        self.report_reason(
            self.backend
                .as_ref()
                .and_then(DeviceLoss::reason)
                .unwrap_or(DeviceLossReason::Removed),
        );
    }
}

pub(crate) struct WeakDeviceLoss(std::sync::Weak<DeviceLossState>);

impl WeakDeviceLoss {
    pub(crate) fn upgrade(&self) -> Option<DeviceLoss> {
        self.0.upgrade().map(DeviceLoss)
    }
}

#[derive(Clone, Default)]
pub struct DeviceLoss(std::sync::Arc<DeviceLossState>);
impl DeviceLoss {
    pub(crate) fn same_device(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.0, &other.0)
    }

    pub fn report(&self) {
        self.report_reason(DeviceLossReason::Removed);
    }

    pub fn report_reason(&self, reason: DeviceLossReason) {
        self.0.report_reason(reason);
    }

    pub(crate) fn scoped(backend: Option<&Self>) -> Self {
        let loss = Self(std::sync::Arc::new(DeviceLossState {
            backend: backend.cloned(),
            ..Default::default()
        }));
        if let Some(parent) = backend
            && parent
                .listen(std::sync::Arc::downgrade(&loss.0) as _)
                .is_err()
        {
            loss.0.lost();
        }
        loss
    }

    pub(crate) fn downgrade(&self) -> WeakDeviceLoss {
        WeakDeviceLoss(std::sync::Arc::downgrade(&self.0))
    }

    pub(crate) fn backend(&self) -> Option<&Self> {
        self.0.backend.as_ref()
    }

    #[cfg(test)]
    pub(crate) fn on_loss(&self, callback: impl FnOnce() + Send + 'static) {
        self.0.completion.on_complete(callback);
    }

    // Do not keep retired fences or one callback per fence until the device dies.
    pub(crate) fn listen(
        &self,
        listener: std::sync::Weak<dyn LossListener>,
    ) -> Result<(), RenderError> {
        let mut listeners = self.0.listeners.lock().unwrap();
        if self.is_lost() {
            return Err(RenderError::DeviceLost);
        }
        if listeners.len() == listeners.capacity() {
            listeners.retain(|entry| entry.strong_count() > 0);
            listeners
                .try_reserve(1)
                .map_err(|_| RenderError::OutOfMemory)?;
        }
        listeners.push(listener);
        Ok(())
    }

    pub fn reason(&self) -> Option<DeviceLossReason> {
        use std::sync::atomic::Ordering;
        match self.0.reason.load(Ordering::Acquire) {
            1 => Some(DeviceLossReason::Removed),
            2 => Some(DeviceLossReason::DriverInternal),
            _ => self.0.backend.as_ref().and_then(DeviceLoss::reason),
        }
    }

    pub fn is_lost(&self) -> bool {
        self.reason().is_some()
    }

    pub(crate) async fn while_live<T>(
        &self,
        operation: impl std::future::Future<Output = T>,
    ) -> Result<T, RenderError> {
        use std::{
            future::{Future, poll_fn},
            pin::pin,
            task::Poll,
        };
        let mut operation = pin!(operation);
        let mut loss = pin!(self.0.completion.wait());
        poll_fn(|cx| {
            if self.is_lost() {
                return Poll::Ready(Err(RenderError::DeviceLost));
            }
            match operation.as_mut().poll(cx) {
                Poll::Ready(_) if self.is_lost() => Poll::Ready(Err(RenderError::DeviceLost)),
                Poll::Ready(value) => Poll::Ready(Ok(value)),
                Poll::Pending => loss
                    .as_mut()
                    .poll(cx)
                    .map(|()| Err(RenderError::DeviceLost)),
            }
        })
        .await
    }
}

pub struct FlipPresentation<'a> {
    pub interval: u8,
    pub restart: bool,
    pub rotation: u32,
    pub gamma: Option<&'a std::rc::Rc<[[u16; 256]; 3]>>,
    pub background: [f32; 4],
    pub alpha: u32,
    pub scaling: u32,
    pub restricted_output: Option<&'a PresentOutputRestriction>,
    pub layout: PresentationTransform,
    pub statistics: Option<&'a FlipStatistics>,
    pub window_lease: Option<&'a std::rc::Rc<()>>,
    pub surface_lease: Option<&'a std::rc::Rc<dyn std::any::Any>>,
}

/// The prior flip history is private to the swap chain and can be updated after retirement.
pub struct FlipUpdate<'a> {
    pub source: &'a Image,
    pub dirty: &'a [Rect],
    pub scroll: Option<FlipScrollCopy<'a>>,
}

pub struct FlipScrollCopy<'a> {
    pub source: Rect,
    pub destination: [u32; 2],
    pub scratch: &'a Image,
}

#[derive(Clone, Copy, Debug)]
pub struct ImageCopy<'a> {
    pub source: &'a Image,
    pub region: Rect,
    pub destination: [u32; 2],
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CommandAnnotation {
    Marker { label: std::rc::Rc<str>, value: i32 },
    Begin { label: std::rc::Rc<str>, value: i32 },
    End,
}

/// One bounded window of draw or dispatch arguments. Offsets, stride and width are bytes.
pub struct CountedIndirect<'a> {
    pub source: &'a super::modern::BufferMemory,
    pub offset: u32,
    pub stride: u32,
    pub count: &'a super::modern::BufferMemory,
    pub count_offset: u32,
    pub first: u32,
    pub records: u32,
    pub width: u32,
}

impl CountedIndirect<'_> {
    // The addressed draw table reserves its first 32 IDs for constant
    // buffers. Each raster stage gets one SRV bank. UAVs are shared.
    pub(crate) const STORAGE_ROOT: u32 = 32;

    pub(crate) fn srv_root(stage: crate::shaders::dxbc::ResourceStage, slot: u32) -> u32 {
        Self::STORAGE_ROOT + 128 * stage.sampled_metadata_lane() as u32 + slot
    }

    pub(crate) fn uav_root(slot: u32) -> u32 {
        Self::STORAGE_ROOT + 5 * 128 + slot
    }
}

/// A GPU-provided 64-bit address may select part of one captured allocation.
pub struct IndirectView<'a> {
    pub args: &'a super::modern::BufferMemory,
    pub offset: u32,
    pub base: u64,
    pub buffer: &'a super::modern::BufferMemory,
    pub start: u32,
    pub bytes: u32,
    pub scratch: &'a super::modern::BufferMemory,
    pub constant: bool,
    pub write_back: bool,
}

pub trait Renderer {
    fn transfer_indirect_view(&mut self, _view: IndirectView<'_>) -> Result<(), RenderError> {
        Err(RenderError::Unsupported)
    }

    /// Submit the ordered overlay together, preserving GPU-produced source images.
    fn overlay(&mut self, _frame: &super::overlay::Overlay) -> Result<(), RenderError> {
        Err(RenderError::Unsupported)
    }
    fn annotate_commands(&mut self, _annotation: &CommandAnnotation) -> Result<(), RenderError> {
        Ok(())
    }

    fn device_loss(&self) -> Option<DeviceLoss> {
        None
    }
    fn device_limits(&self) -> DeviceLimits {
        DeviceLimits::default()
    }
    fn adapter_description(&self) -> Option<&str> {
        None
    }
    fn video_support(&self) -> super::VideoSupport {
        Default::default()
    }
    fn process_video(&mut self, _operation: &super::VideoProcess) -> Result<(), RenderError> {
        Err(RenderError::Unsupported)
    }
    fn supports_decode_presentation(&self, _ten_bit: bool) -> bool {
        false
    }
    fn present_decode_image(
        &mut self,
        _metadata: VideoPresentation<'_>,
    ) -> Result<Option<BlitCompletion>, RenderError> {
        Err(RenderError::Unsupported)
    }
    fn is_fallback_adapter(&self) -> Option<bool> {
        None
    }

    fn image_resident(&self, _image: &Image) -> bool {
        false
    }
    /// Bring the complete immutable stream snapshot into the ordinary draw cache.
    fn preload_buffer(&mut self, _data: &std::rc::Rc<[u8]>) -> Result<(), RenderError> {
        Err(RenderError::Unsupported)
    }
    fn evict_buffer(&mut self, _data: &std::rc::Rc<[u8]>) -> Result<(), RenderError> {
        Err(RenderError::Unsupported)
    }
    fn buffer_resident(&self, _data: &std::rc::Rc<[u8]>) -> bool {
        false
    }

    fn modern_buffer_resident(&self, _buffer: &super::modern::BufferMemory) -> bool {
        false
    }

    /// Start or poll a guest-requested image read without waiting for its completion.
    fn try_synchronize_image(&mut self, image: &Image) -> Result<(), RenderError> {
        if image.cpu_is_current() {
            Ok(())
        } else {
            Err(RenderError::WouldBlock)
        }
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

    fn present_display_image(
        &mut self,
        image: &Image,
        rotation: u32,
        gamma: Option<&std::rc::Rc<[[u16; 256]; 3]>>,
    ) -> Result<(), RenderError> {
        if rotation > 1 {
            return Err(RenderError::Unsupported);
        }
        if let Some(gamma) = gamma {
            self.present_gamma_image(image, gamma)
        } else {
            self.present_image(image)
        }
    }

    fn validate_flip_target(&self, _alpha: u32) -> Result<(), RenderError> {
        Ok(())
    }

    /// Whether queued flip submissions take ownership of the host surface through retirement.
    fn retains_flip_surface(&self) -> bool {
        false
    }

    /// Submit a flip-model frame for a later compositor opportunity. The receipt
    /// retains its source until GPU preparation and the compositor have retired it.
    fn present_flip_image(
        &mut self,
        image: &Image,
        metadata: FlipPresentation<'_>,
    ) -> Result<Option<BlitCompletion>, RenderError> {
        self.present_display_image(image, metadata.rotation, metadata.gamma)?;
        self.blit_completion()
    }

    fn supports_flip_history_update(&self) -> bool {
        false
    }

    /// Reserve admission before mutating the retired history. An error leaves its pixels intact.
    fn present_updated_flip_image(
        &mut self,
        _history: &Image,
        _update: FlipUpdate<'_>,
        _metadata: FlipPresentation<'_>,
    ) -> Result<BlitCompletion, RenderError> {
        Err(RenderError::Unsupported)
    }

    /// Encode ordered, non-aliasing texture updates as one submission where possible.
    fn copy_image_regions(
        &mut self,
        destination: &Image,
        copies: &[ImageCopy<'_>],
    ) -> Result<(), RenderError> {
        for copy in copies {
            self.copy_rect(
                copy.source,
                copy.region,
                destination,
                copy.destination[0],
                copy.destination[1],
            )?;
        }
        Ok(())
    }

    /// A restartable sequence lets the backend validate every region before
    /// encoding any copies, without a temporary array of borrowed images.
    fn copy_image_sequence<'a>(
        &mut self,
        destination: &Image,
        copies: impl Iterator<Item = ImageCopy<'a>> + Clone,
    ) -> Result<(), RenderError>
    where
        Self: Sized,
    {
        // Keep borrowed images on this call's stack. Renderers implementing
        // copy_image_regions can submit several ordered copies per call.
        let mut copies = copies;
        let Some(first) = copies.next() else {
            return Ok(());
        };
        let mut batch = [first; 32];
        let mut used = 1;
        for copy in copies {
            if used == batch.len() {
                self.copy_image_regions(destination, &batch)?;
                used = 0;
            }
            batch[used] = copy;
            used += 1;
        }
        self.copy_image_regions(destination, &batch[..used])
    }

    /// Resolves if this output hides or is detached. This is independent of GPU retirement.
    fn output_hidden(&self, _window: u64, _primary: u64) -> Option<BlitCompletion> {
        None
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

    /// Emit a queue-ordered timestamp that can be copied without a host readback.
    fn timestamp_buffer(&mut self) -> Result<super::modern::BufferMemory, RenderError> {
        let ticks = self.timestamp()?.read().ok_or(RenderError::Unsupported)??;
        Ok(super::modern::BufferMemory::new(ticks.to_le_bytes().into()))
    }

    /// Snapshot a 64-bit predicate into an immutable zero/nonzero scope.
    fn predicate_scope(
        &mut self,
        source: &super::modern::BufferMemory,
        offset: u32,
    ) -> Result<super::modern::BufferMemory, RenderError> {
        let bytes = source.cpu_contents().ok_or(RenderError::Unsupported)?;
        let selected = bytes
            .get(offset as usize..)
            .and_then(|bytes| bytes.get(..8))
            .ok_or(RenderError::InvalidCall)?;
        let value = u32::from(selected.iter().any(|v| *v != 0));
        Ok(super::modern::BufferMemory::new(value.to_le_bytes().into()))
    }

    /// Submit pending work without waiting for completion or manufacturing another fence.
    fn submit_pending(&mut self) -> Result<(), RenderError> {
        Ok(())
    }
    /// Reclaim unused cached resources without changing the contents of live images.
    fn compact(&mut self) -> Result<(), RenderError> {
        Ok(())
    }
    /// The indicated pixels become undefined at this point in the command
    /// stream. None covers all aspects. A backend may keep the physical bytes.
    fn discard_image_region(
        &mut self,
        _image: &Image,
        _aspect: Option<super::modern::TextureAspect>,
        _region: Rect,
    ) {
    }
    /// The same hint for the named byte interval of a physical allocation.
    fn discard_buffer_region(
        &mut self,
        _buffer: &super::modern::BufferMemory,
        _range: std::ops::Range<u32>,
    ) {
    }

    fn discard_offered_images(&mut self, _images: &[Image]) -> Result<(), RenderError> {
        Ok(())
    }

    fn discard_offered_buffer(
        &mut self,
        _buffer: &super::modern::BufferMemory,
        _cursor: Option<&super::modern::BufferMemory>,
    ) -> Result<(), RenderError> {
        Ok(())
    }

    fn restore_offered_images(
        &mut self,
        images: &[Image],
    ) -> impl std::future::Future<Output = Result<(), RenderError>>
    where
        Self: Sized,
    {
        std::future::ready(images.iter().try_for_each(|image| {
            image
                .restore_cpu_storage()
                .map_err(|_| RenderError::OutOfMemory)
        }))
    }

    fn restore_offered_buffer(
        &mut self,
        _buffer: &super::modern::BufferMemory,
        _cursor: Option<&super::modern::BufferMemory>,
    ) -> impl std::future::Future<Output = Result<(), RenderError>>
    where
        Self: Sized,
    {
        std::future::ready(Ok(()))
    }
    /// Release reconstructible staging storage after pending work has been submitted.
    fn trim_resources(&mut self) -> Result<(), RenderError> {
        self.compact()
    }
    /// Whether a queue marker can report when preceding work has retired.
    fn supports_queue_completion(&self) -> bool {
        false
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
    fn modern_vertex_streams(&self) -> u32 {
        self.device_limits().streams
    }
    fn modern_texture_support(&self, _format: PixelFormat) -> super::modern::TextureSupport {
        super::modern::TextureSupport::default()
    }
    fn supports_modern_draw(&self) -> bool {
        false
    }
    /// The renderer can preserve attachment contents across raster and
    /// compute work and resolve color, depth and stencil regions on the GPU.
    fn supports_render_pass_emulation(&self) -> bool {
        false
    }
    fn supports_versioned_transfers(&self) -> bool {
        false
    }
    fn supports_default_resource_mapping(&self) -> bool {
        false
    }
    fn tiled_resources_tier(&self) -> u32 {
        0
    }
    fn supports_tiled_format(&self, _format: PixelFormat) -> bool {
        self.tiled_resources_tier() != 0
    }
    fn supports_min_max_filtering(&self) -> bool {
        false
    }
    /// Inclusive lane counts for native subgroup operations on this device.
    /// Omit the range if the backend cannot establish both bounds.
    fn subgroup_range(&self) -> Option<[u32; 2]> {
        None
    }
    /// Native fragment subgroups.
    fn supports_pixel_waves(&self) -> bool {
        false
    }
    /// Compute rasterization can replay side-effect-free pixel waves.
    fn supports_software_pixel_waves(&self) -> bool {
        false
    }
    /// Custom coverage positions for color draws, independent of depth and
    /// resolve support required to publish a D3D12 feature tier.
    fn supports_color_sample_positions(&self) -> bool {
        false
    }
    fn supports_forced_sampling(&self) -> bool {
        false
    }
    fn d3d11_3_raster_capabilities(&self) -> super::modern::RasterCapabilities {
        super::modern::RasterCapabilities::default()
    }
    fn supports_output_logic(&self) -> bool {
        false
    }
    fn supports_shader_buffer_views(&self) -> bool {
        false
    }
    fn supports_depth_shader_views(&self) -> bool {
        false
    }
    fn supports_stream_output(&self) -> bool {
        false
    }
    fn supports_texture_comparison(&self) -> bool {
        false
    }
    fn supports_texture_gather(&self) -> bool {
        false
    }
    fn draw_modern(&mut self, _draw: &super::modern::Draw<'_>) -> Result<(), RenderError> {
        Err(RenderError::Unsupported)
    }
    fn supports_occlusion_predicates(&self) -> bool {
        false
    }
    fn draw_modern_with_occlusion(
        &mut self,
        _draw: &super::modern::Draw<'_>,
        _scopes: &[super::modern::BufferMemory],
    ) -> Result<(), RenderError> {
        Err(RenderError::Unsupported)
    }
    fn draw_modern_indirect(
        &mut self,
        _draw: &super::modern::Draw<'_>,
        _arguments: &super::modern::BufferMemory,
        _offset: u32,
        _scopes: &[super::modern::BufferMemory],
    ) -> Result<(), RenderError> {
        Err(RenderError::Unsupported)
    }
    /// Execute a GPU-selected number of draw records, preserving record order.
    fn draw_modern_counted(
        &mut self,
        _draw: &super::modern::Draw<'_>,
        _span: CountedIndirect<'_>,
        _scopes: &[super::modern::BufferMemory],
    ) -> Result<(), RenderError> {
        Err(RenderError::Unsupported)
    }
    /// Maximum address table, input bytes and record stream in a single binding.
    fn addressed_indirect_limit(&self) -> u64 {
        0
    }
    fn draw_modern_addressed(
        &mut self,
        _draw: &super::modern::Draw<'_>,
        _span: CountedIndirect<'_>,
        _scopes: &[super::modern::BufferMemory],
    ) -> Result<(), RenderError> {
        Err(RenderError::Unsupported)
    }
    fn draw_modern_indirect_with_readback(
        &mut self,
        draw: &super::modern::Draw<'_>,
        arguments: &super::modern::BufferMemory,
        offset: u32,
        scopes: &[super::modern::BufferMemory],
    ) -> impl std::future::Future<Output = Result<(), RenderError>>
    where
        Self: Sized,
    {
        std::future::ready(self.draw_modern_indirect(draw, arguments, offset, scopes))
    }
    fn draw_modern_auto(
        &mut self,
        _draw: &super::modern::Draw<'_>,
        _cursor: &super::modern::BufferMemory,
        _offset_stride_capacity: [u32; 3],
        _scopes: &[super::modern::BufferMemory],
    ) -> Result<(), RenderError> {
        Err(RenderError::Unsupported)
    }
    fn supports_counted_occlusion(&self) -> bool {
        false
    }
    /// Counted occlusion and pipeline statistics for profiles without writable UAVs.
    fn supports_counted_draws_without_uavs(&self) -> bool {
        false
    }
    fn finish_counted_occlusion(
        &mut self,
        _scope: &super::modern::BufferMemory,
    ) -> Result<GpuOcclusionCount, RenderError> {
        Err(RenderError::Unsupported)
    }
    fn finish_stream_output_statistics(
        &mut self,
        _scope: &super::modern::BufferMemory,
    ) -> Result<GpuStreamOutputStatistics, RenderError> {
        Err(RenderError::Unsupported)
    }
    fn supports_pipeline_statistics(&self) -> bool {
        false
    }
    fn supports_d3d11_compute_limits(&self) -> bool {
        false
    }
    /// Maximum square atlas edge for virtual sampled views. A zero value
    /// restricts packed views to the native texture array layer count.
    fn sampled_atlas_extent(&self) -> u32 {
        0
    }
    /// The sampled atlas can span dense planes across sheets without changing
    /// shader-visible dimensions or requiring another texture binding.
    fn supports_folded_atlas_planes(&self) -> bool {
        false
    }
    fn supports_d3d11_resource_limits(&self) -> bool {
        false
    }
    fn supports_d3d11_1_unordered_access(&self) -> bool {
        false
    }
    fn supports_mesh_statistics(&self) -> bool {
        false
    }
    /// Project the internal mesh producer and raster counters onto a guest query.
    fn resolve_mesh_statistics(
        &mut self,
        _primary: &super::modern::BufferMemory,
        _amplification: &super::modern::BufferMemory,
        _mesh: &super::modern::BufferMemory,
        _result: &super::modern::BufferMemory,
    ) -> Result<(), RenderError> {
        Err(RenderError::Unsupported)
    }
    fn finish_pipeline_statistics(
        &mut self,
        _scope: &super::modern::BufferMemory,
    ) -> Result<GpuPipelineStatistics, RenderError> {
        Err(RenderError::Unsupported)
    }
    fn finish_occlusion(
        &mut self,
        _scope: &super::modern::BufferMemory,
    ) -> Result<GpuPredicate, RenderError> {
        Err(RenderError::Unsupported)
    }
    /// Inactive records become zero commands. Consume this transient before the next window.
    fn normalize_indirect(
        &mut self,
        _span: CountedIndirect<'_>,
    ) -> Result<super::modern::BufferMemory, RenderError> {
        Err(RenderError::Unsupported)
    }
    /// Per-buffer storage limit for GPU-planned mesh windows, or zero when
    /// the backend cannot plan them without inspecting the command on CPU.
    fn indirect_mesh_buffer_limit(&self) -> u64 {
        0
    }
    fn expand_mesh_primitives(
        &mut self,
        _layout: super::modern::MeshPrimitiveLayout,
        _buffers: [&super::modern::BufferMemory; 3],
        _grid: &super::modern::BufferMemory,
    ) -> Result<(), RenderError> {
        Err(RenderError::Unsupported)
    }
    fn plan_mesh_children(
        &mut self,
        _batch: &super::modern::MeshChildren<'_>,
    ) -> Result<(), RenderError> {
        Err(RenderError::Unsupported)
    }
    /// Split one 12-byte grid into ordered 32-byte records. The caller proves
    /// the window count from captured arguments or the legal grid maximum.
    /// Words 0..4 are [logical X, logical Y, first group, live count].
    /// Words 4..7 are the flattened indirect dispatch, followed by padding.
    fn plan_indirect_mesh(
        &mut self,
        _record: CountedIndirect<'_>,
        _capacity: u32,
        _windows: u32,
    ) -> Result<super::modern::BufferMemory, RenderError> {
        Err(RenderError::Unsupported)
    }
    fn dispatch_modern(
        &mut self,
        _dispatch: &super::modern::Dispatch<'_>,
    ) -> Result<(), RenderError> {
        Err(RenderError::Unsupported)
    }
    fn supports_feedback_transcode(&self, _plane: super::modern::FeedbackPlane) -> bool {
        false
    }
    fn transcode_feedback(
        &mut self,
        _request: super::modern::FeedbackTranscode<'_>,
        _predicate: Option<&super::modern::Predicate>,
    ) -> Result<(), RenderError> {
        Err(RenderError::Unsupported)
    }
    /// Pattern clears include sub-word edges, typed repeats and predicates.
    fn supports_pattern_clear(&self) -> bool {
        false
    }
    fn clear_modern_buffer(
        &mut self,
        _buffer: &super::modern::BufferMemory,
        _range: std::ops::Range<u32>,
        _word: u32,
        _predicate: Option<&super::modern::Predicate>,
    ) -> Result<(), RenderError> {
        Err(RenderError::Unsupported)
    }
    fn clear_modern_buffer_pattern(
        &mut self,
        buffer: &super::modern::BufferMemory,
        range: std::ops::Range<u32>,
        pattern: &[u32],
        predicate: Option<&super::modern::Predicate>,
    ) -> Result<(), RenderError> {
        let [word] = pattern else {
            return Err(RenderError::Unsupported);
        };
        self.clear_modern_buffer(buffer, range, *word, predicate)
    }
    fn clear_modern_texture_pattern(
        &mut self,
        _images: &[Image],
        _pattern: &[u32],
        _predicate: Option<&super::modern::Predicate>,
    ) -> Result<(), RenderError> {
        Err(RenderError::Unsupported)
    }
    fn clear_modern_texture_pattern_rects(
        &mut self,
        images: &[Image],
        pattern: &[u32],
        predicate: Option<&super::modern::Predicate>,
        rects: &[Rect],
    ) -> Result<(), RenderError> {
        if rects.is_empty() {
            self.clear_modern_texture_pattern(images, pattern, predicate)
        } else {
            Err(RenderError::Unsupported)
        }
    }

    fn supports_depth_plane_copy(&self) -> bool {
        false
    }

    fn copy_depth_plane(
        &mut self,
        _memory: &super::modern::BufferMemory,
        _image: &Image,
        _layout: BufferImageCopy,
        _aspect: super::modern::TextureAspect,
    ) -> Result<(), RenderError> {
        Err(RenderError::Unsupported)
    }

    /// Copy native texel bytes with a padded row stride in device memory.
    fn copy_buffer_image(
        &mut self,
        _memory: &super::modern::BufferMemory,
        _image: &Image,
        _layout: BufferImageCopy,
    ) -> Result<(), RenderError> {
        Err(RenderError::Unsupported)
    }

    fn copy_modern_buffer(
        &mut self,
        _source: &super::modern::BufferMemory,
        _source_offset: u32,
        _dest: &super::modern::BufferMemory,
        _dest_offset: u32,
        _size: u32,
    ) -> Result<(), RenderError> {
        Err(RenderError::Unsupported)
    }
    fn copy_modern_buffer_predicated(
        &mut self,
        source: &super::modern::BufferMemory,
        source_offset: u32,
        dest: &super::modern::BufferMemory,
        dest_offset: u32,
        size: u32,
        predicate: &super::modern::Predicate,
    ) -> Result<(), RenderError> {
        predicate
            .when_known(|| self.copy_modern_buffer(source, source_offset, dest, dest_offset, size))
    }
    fn copy_tile_buffers(
        &mut self,
        copies: &[super::tiled::TileBufferCopy],
        predicate: Option<&super::modern::Predicate>,
    ) -> Result<(), RenderError> {
        'copy: for copy in copies {
            for test in predicate.into_iter().chain(&copy.predicates) {
                match test.known_passes().ok_or(RenderError::Unsupported)?? {
                    true => {}
                    false => continue 'copy,
                }
            }
            self.copy_modern_buffer(
                &copy.source,
                copy.source_offset,
                &copy.destination,
                copy.destination_offset,
                copy.size,
            )?;
        }
        Ok(())
    }
    /// Snapshot an ordered byte interval now. The receipt covers delivery to the
    /// caller, including the preceding publication for the same mapped allocation.
    fn publish_buffer_range(
        &mut self,
        memory: &super::modern::BufferMemory,
        range: std::ops::Range<u32>,
        after: Option<BlitCompletion>,
        publish: impl FnOnce(Result<&[u8], RenderError>) + 'static,
    ) -> Result<BlitCompletion, RenderError>
    where
        Self: Sized,
    {
        if after.is_some_and(|m| !m.is_complete()) {
            return Err(RenderError::WouldBlock);
        }
        let cpu = memory.cpu_contents().ok_or(RenderError::Unsupported)?;
        let bytes = cpu
            .get(range.start as usize..range.end as usize)
            .ok_or(RenderError::InvalidCall)?;
        publish(Ok(bytes));
        let done = BlitCompletion::default();
        done.complete();
        Ok(done)
    }

    /// Start or poll a guest-requested buffer read without waiting for its completion.
    fn try_synchronize_modern_buffer(
        &mut self,
        buffer: &super::modern::BufferMemory,
    ) -> Result<(), RenderError> {
        if buffer.cpu_contents().is_some() {
            Ok(())
        } else {
            Err(RenderError::WouldBlock)
        }
    }

    fn synchronize_modern_buffer(
        &mut self,
        buffer: &super::modern::BufferMemory,
    ) -> impl std::future::Future<Output = Result<(), RenderError>>
    where
        Self: Sized,
    {
        std::future::ready(if buffer.cpu_contents().is_some() {
            Ok(())
        } else {
            Err(RenderError::Unsupported)
        })
    }
    fn mutate_texture_predicated(
        &mut self,
        operation: super::modern::TextureMutation<'_>,
        predicate: &super::modern::Predicate,
    ) -> Result<(), RenderError> {
        use super::modern::TextureMutation;
        predicate.when_known(|| match operation {
            TextureMutation::ClearColor(target, color, rects) => self.clear(Clear {
                target,
                depth: None,
                rects,
                color: Some(color),
                z: None,
                stencil: None,
            }),
            TextureMutation::ClearDepthStencil(target, z, stencil, rects) => {
                self.clear_depth_stencil_rects(target, z, stencil, rects)
            }
            TextureMutation::Copy {
                source,
                region,
                dest,
                origin: [x, y],
            } => self.copy_rect(source, region, dest, x, y),
            TextureMutation::GenerateMip {
                source,
                adjacent,
                dest,
            } => self.generate_mip(source, adjacent, dest),
            TextureMutation::Resolve { source, dest } => self.resolve_color(source, dest),
        })
    }

    fn clear(&mut self, clear: Clear<'_>) -> Result<(), RenderError>;

    // The bound-RTV operation supplies signed or unsigned channels directly.
    // A floating point clear would lose low bits of 32-bit integer targets.
    fn supports_integer_target_clear(&self) -> bool {
        false
    }
    fn clear_integer_target(
        &mut self,
        _target: &Image,
        _value: [u32; 4],
        _rects: &[Rect],
        _predicate: Option<&super::modern::Predicate>,
    ) -> Result<(), RenderError> {
        Err(RenderError::Unsupported)
    }

    fn clear_depth_stencil(
        &mut self,
        _depth: &Image,
        _z: Option<f32>,
        _stencil: Option<u8>,
    ) -> Result<(), RenderError> {
        Err(RenderError::Unsupported)
    }
    fn clear_depth_stencil_rects(
        &mut self,
        depth: &Image,
        z: Option<f32>,
        stencil: Option<u8>,
        rects: &[Rect],
    ) -> Result<(), RenderError> {
        if rects.is_empty() {
            self.clear_depth_stencil(depth, z, stencil)
        } else {
            Err(RenderError::Unsupported)
        }
    }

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

    /// Prepare fresh zero-initialized surfaces before the API publishes a new buffer set.
    fn prepare_images(
        &mut self,
        images: &[Image],
    ) -> impl std::future::Future<Output = Result<(), RenderError>>
    where
        Self: Sized,
    {
        std::future::ready(images.iter().try_for_each(|image| self.preload(image)))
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
    fn blit_native(&mut self, _blit: NativeBlit<'_>) -> Result<(), RenderError> {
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

    fn copy_display_image(
        &mut self,
        source: &Image,
        destination: &Image,
        rotation: u32,
    ) -> Result<(), RenderError> {
        if rotation > 1 {
            return Err(RenderError::Unsupported);
        }
        if source.format() == destination.format() && source.bounds() == destination.bounds() {
            return self.copy_rect(source, source.bounds(), destination, 0, 0);
        }
        self.stretch_rect(
            source,
            source.bounds(),
            destination,
            destination.bounds(),
            false,
        )
    }

    fn generate_mip(
        &mut self,
        source: &Image,
        adjacent: Option<(&Image, f32)>,
        dest: &Image,
    ) -> Result<(), RenderError> {
        if adjacent.is_some() {
            return Err(RenderError::Unsupported);
        }
        self.stretch_rect(source, source.bounds(), dest, dest.bounds(), true)
    }
    fn resolve_color(&mut self, _source: &Image, _dest: &Image) -> Result<(), RenderError> {
        Err(RenderError::Unsupported)
    }
    /// Report support before any command in a submission is encoded. A region
    /// may need a different path from a full-surface color resolve.
    fn supports_resolve_region(&self, _request: super::modern::ResolveRegion<'_>) -> bool {
        false
    }
    fn resolve_region(
        &mut self,
        _request: super::modern::ResolveRegion<'_>,
        _predicate: Option<&super::modern::Predicate>,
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

#[cfg(target_arch = "wasm32")]
type QueryCompletion<T> = Box<dyn FnOnce(Result<T, RenderError>) + Send>;
#[cfg(target_arch = "wasm32")]
type QueryRead<T> = Box<dyn FnOnce(QueryCompletion<T>)>;

#[derive(Default)]
struct QueryResult<T> {
    value: std::sync::OnceLock<Result<T, RenderError>>,
    #[cfg(target_arch = "wasm32")]
    ready: std::sync::atomic::AtomicBool,
}

#[derive(Clone, Default)]
struct GpuQuery<T> {
    result: std::sync::Arc<QueryResult<T>>,
    #[cfg(target_arch = "wasm32")]
    readback: std::rc::Rc<std::cell::RefCell<Option<QueryRead<T>>>>,
}

impl<T: Copy + Send + Sync + 'static> GpuQuery<T> {
    fn finish(&self, value: Result<T, RenderError>) {
        let _ = self.result.value.set(value);
    }

    fn ready(&self) -> bool {
        #[cfg(target_arch = "wasm32")]
        if self.result.ready.load(std::sync::atomic::Ordering::Acquire) {
            return true;
        }
        self.result.value.get().is_some()
    }

    fn request(&self) {
        #[cfg(target_arch = "wasm32")]
        {
            let start = self.readback.borrow_mut().take();
            if let Some(start) = start {
                let result = std::sync::Arc::downgrade(&self.result);
                start(Box::new(move |value| {
                    if let Some(result) = result.upgrade() {
                        let _ = result.value.set(value);
                    }
                }));
            }
        }
    }

    fn read(&self) -> Option<Result<T, RenderError>> {
        self.request();
        self.result.value.get().copied()
    }

    #[cfg(target_arch = "wasm32")]
    fn defer(
        &self,
        read: impl FnOnce(QueryCompletion<T>) + 'static,
    ) -> impl FnOnce() + Send + 'static {
        *self.readback.borrow_mut() = Some(Box::new(read));
        let result = std::sync::Arc::downgrade(&self.result);
        move || {
            if let Some(result) = result.upgrade() {
                result
                    .ready
                    .store(true, std::sync::atomic::Ordering::Release);
            }
        }
    }
}

impl<T: Copy + Send + Sync + 'static> std::fmt::Debug for GpuQuery<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GpuQuery")
            .field("ready", &self.ready())
            .field("read", &self.result.value.get().is_some())
            .finish()
    }
}

macro_rules! gpu_query {
    ($name:ident, $result:ty) => {
        #[derive(Clone, Default, Debug)]
        pub struct $name(GpuQuery<$result>);

        impl $name {
            pub fn finish(&self, value: Result<$result, RenderError>) {
                self.0.finish(value);
            }

            pub fn read(&self) -> Option<Result<$result, RenderError>> {
                self.0.read()
            }

            pub(crate) fn ready(&self) -> bool {
                self.0.ready()
            }

            pub(crate) fn request_read(&self) {
                self.0.request();
            }

            #[cfg(target_arch = "wasm32")]
            pub(crate) fn defer(
                &self,
                read: impl FnOnce(QueryCompletion<$result>) + 'static,
            ) -> impl FnOnce() + Send + 'static {
                self.0.defer(read)
            }
        }
    };
}

gpu_query!(GpuTimestamp, u64);

impl GpuTimestamp {
    pub(crate) fn error(&self) -> Option<RenderError> {
        self.0.result.value.get()?.as_ref().err().copied()
    }
}

gpu_query!(GpuOcclusionCount, u64);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StreamOutputStatistics {
    pub primitives_written: u64,
    pub primitives_storage_needed: u64,
}

gpu_query!(GpuStreamOutputStatistics, StreamOutputStatistics);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PipelineStatistics {
    pub ia_vertices: u64,
    pub ia_primitives: u64,
    pub vs_invocations: u64,
    pub gs_invocations: u64,
    pub gs_primitives: u64,
    pub clipping_invocations: u64,
    pub clipping_primitives: u64,
    pub ps_invocations: u64,
    pub hs_invocations: u64,
    pub ds_invocations: u64,
    pub cs_invocations: u64,
}

impl PipelineStatistics {
    pub const SIZE: usize = std::mem::size_of::<Self>();

    pub(crate) const fn counters(self) -> [u64; 11] {
        [
            self.ia_vertices,
            self.ia_primitives,
            self.vs_invocations,
            self.gs_invocations,
            self.gs_primitives,
            self.clipping_invocations,
            self.clipping_primitives,
            self.ps_invocations,
            self.hs_invocations,
            self.ds_invocations,
            self.cs_invocations,
        ]
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn from_counters(counters: [u64; 11]) -> Self {
        let [
            ia_vertices,
            ia_primitives,
            vs_invocations,
            gs_invocations,
            gs_primitives,
            clipping_invocations,
            clipping_primitives,
            ps_invocations,
            hs_invocations,
            ds_invocations,
            cs_invocations,
        ] = counters;
        Self {
            ia_vertices,
            ia_primitives,
            vs_invocations,
            gs_invocations,
            gs_primitives,
            clipping_invocations,
            clipping_primitives,
            ps_invocations,
            hs_invocations,
            ds_invocations,
            cs_invocations,
        }
    }
}

gpu_query!(GpuPipelineStatistics, PipelineStatistics);
gpu_query!(GpuPredicate, bool);

impl GpuPredicate {
    pub(crate) fn peek(&self) -> Option<Result<bool, RenderError>> {
        self.0.result.value.get().copied()
    }
}

#[cfg(test)]
#[test]
fn backend_loss_is_visible_to_sibling_devices_during_notification() {
    let backend = DeviceLoss::default();
    let first = DeviceLoss::scoped(Some(&backend));
    let second = DeviceLoss::scoped(Some(&backend));
    first.0.completion.on_complete(move || {
        assert_eq!(second.reason(), Some(DeviceLossReason::DriverInternal));
    });
    backend.report_reason(DeviceLossReason::DriverInternal);
}

#[cfg(test)]
#[test]
fn copy_sequences_batch_in_order_and_survive_nested_submissions() {
    #[derive(Default)]
    struct Recorder {
        sizes: Vec<usize>,
        offsets: Vec<u32>,
    }
    impl Renderer for Recorder {
        fn draw(&mut self, _: Draw<'_>) -> Result<(), RenderError> {
            unreachable!()
        }
        fn clear(&mut self, _: Clear<'_>) -> Result<(), RenderError> {
            unreachable!()
        }
        fn copy_image_regions(
            &mut self,
            dst: &Image,
            regions: &[ImageCopy<'_>],
        ) -> Result<(), RenderError> {
            self.sizes.push(regions.len());
            if self.sizes.len() == 1 {
                self.copy_image_sequence(dst, std::iter::once(regions[1]))?;
            }
            self.offsets
                .extend(regions.iter().map(|r| r.destination[0]));
            Ok(())
        }
    }
    let src = Image::new(1, 1, PixelFormat::Abgr8888).unwrap();
    let dst = Image::new(65, 1, PixelFormat::Abgr8888).unwrap();
    let mut recorder = Recorder::default();
    recorder
        .copy_image_sequence(&dst, std::iter::empty())
        .unwrap();
    let copies = (0..65).map(|x| ImageCopy {
        source: &src,
        region: src.bounds(),
        destination: [x, 0],
    });
    recorder.copy_image_sequence(&dst, copies).unwrap();
    assert_eq!(recorder.sizes, [32, 1, 32, 1]);
    assert!(
        recorder
            .offsets
            .into_iter()
            .eq([1].into_iter().chain(0..65))
    );
}
