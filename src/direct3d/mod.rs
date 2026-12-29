//! Direct3D Immediate Mode. A device keeps the public DirectDraw surface bound;
//! commands resolve that surface's current allocation when they are accepted.
mod buffer;
mod caps;
mod clear;
pub mod d3d12;
pub mod programmed;
pub mod retained;
pub use caps::{HAL_GUID, RGB_GUID};
mod draw;
mod execute;
mod factory;
pub use factory::{DeviceClass, Direct3D};
mod state;
#[cfg(test)]
mod tests;
mod texture;
mod viewport;
pub use viewport::{LightData, TransformData};
mod views;
pub use views::{DeviceView, Immediate1, Immediate2, Immediate3, Immediate7};
mod transform;
mod vertex;
use crate::directdraw::{self, Surface};
use crate::graphics::{DrawTopology, PixelFormat, Rect, RenderError, Renderer};
pub use buffer::{BufferCaps, VertexBuffer, VertexBufferDesc};
pub use execute::{
    DecodeStatistics, ExecuteBuffer, ExecuteData, ExecuteFault, ExecuteRuntime, ExecuteStatus,
    PickRecord, ValidateCallback,
};
pub use state::BlockKind;
use state::{Block, Key, Values};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU32, Ordering};
use std::{cell::RefCell, rc::Rc};
pub use transform::{IDENTITY, Light, LightType, Material, Matrix, Viewport, ViewportProjection};
pub use vertex::{FVF_LVERTEX, FVF_TLVERTEX, FVF_VERTEX, Stream, StridedVertices, VertexFormat};

pub type Result<T> = std::result::Result<T, Direct3dError>;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Direct3dError(pub u32);
impl Direct3dError {
    pub const INVALID_PARAMETERS: Self = Self(0x8007_0057);
    pub const NO_INTERFACE: Self = Self(0x8000_4002);
    pub const UNSUPPORTED: Self = Self(0x8000_4001);
    pub const OUT_OF_MEMORY: Self = Self(0x8007_000e);
    pub const EXECUTE_LOCKED: Self = Self::legacy(714);
    pub const EXECUTE_NOT_LOCKED: Self = Self::legacy(715);
    pub const EXECUTE_FAILED: Self = Self::legacy(716);
    pub const INVALID_VIEWPORT: Self = Self::legacy(735);
    pub const INVALID_PRIMITIVE: Self = Self::legacy(736);
    pub const INVALID_VERTEX_TYPE: Self = Self::legacy(737);
    pub const IN_SCENE: Self = Self::legacy(760);
    pub const NOT_IN_SCENE: Self = Self::legacy(761);
    pub const IN_BEGIN: Self = Self::legacy(770);
    pub const NOT_IN_BEGIN: Self = Self::legacy(771);
    pub const VIEWPORT_DATA_NOT_SET: Self = Self::legacy(773);
    pub const VIEWPORT_HAS_NO_DEVICE: Self = Self::legacy(774);
    pub const NO_CURRENT_VIEWPORT: Self = Self::legacy(775);
    pub const INVALID_VERTEX: Self = Self::legacy(2048);
    pub const BUFFER_LOCKED: Self = Self::legacy(2062);
    pub const DEPTH_MISSING: Self = Self::legacy(2070);
    pub const STENCIL_MISSING: Self = Self::legacy(2071);
    pub const CONFLICTING_RENDER_STATE: Self = Self::legacy(2081);
    pub const INVALID_MATRIX: Self = Self::legacy(2084);
    pub const INVALID_STATE_BLOCK: Self = Self::legacy(2100);
    pub const IN_STATE_BLOCK: Self = Self::legacy(2101);
    pub const NOT_IN_STATE_BLOCK: Self = Self::legacy(2102);
    pub const TOO_MANY_VERTICES: Self = Self::legacy(2085);
    const fn legacy(code: u32) -> Self {
        Self(0x8876_0000 | code)
    }
}
impl From<directdraw::Error> for Direct3dError {
    fn from(e: directdraw::Error) -> Self {
        Self(e.hresult() as u32)
    }
}
impl From<RenderError> for Direct3dError {
    fn from(e: RenderError) -> Self {
        match e {
            RenderError::InvalidCall => Self::INVALID_PARAMETERS,
            RenderError::Unsupported => Self::UNSUPPORTED,
            RenderError::DeviceLost => directdraw::Error::SurfaceLost.into(),
            RenderError::WouldBlock => directdraw::Error::WasStillDrawing.into(),
            RenderError::OutOfMemory => Self::OUT_OF_MEMORY,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Version {
    V1,
    V2,
    V3,
    V7,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capabilities {
    pub render_targets: &'static [PixelFormat],
    pub textures: &'static [PixelFormat],
    pub depth_formats: &'static [PixelFormat],
    pub max_texture_stages: u32,
    pub user_clip_planes: u32,
}
impl Version {
    pub fn capabilities(self) -> Capabilities {
        use PixelFormat::*;
        Capabilities {
            render_targets: &[Rgb555, Rgb565, Bgr24, Xrgb8888, Argb8888],
            textures: if self >= Version::V3 {
                &[
                    Index8, Rgb555, Rgb565, Bgr24, Xrgb8888, Argb8888, V8U8, L6V5U5,
                ]
            } else {
                &[Index8, Rgb555, Rgb565, Bgr24, Xrgb8888, Argb8888]
            },
            depth_formats: &[Z16, Z24S8],
            max_texture_stages: if self >= Version::V3 { 2 } else { 1 },
            user_clip_planes: if self == Version::V7 { 6 } else { 0 },
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Primitive {
    Points,
    Lines,
    LineStrip,
    Triangles,
    TriangleStrip,
    TriangleFan,
}
impl Primitive {
    fn topology(self) -> DrawTopology {
        match self {
            Self::Points => DrawTopology::PointList,
            Self::Lines | Self::LineStrip => DrawTopology::LineList,
            _ => DrawTopology::TriangleList,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VertexType {
    Unlit,
    Lit,
    Transformed,
}
impl VertexType {
    fn fvf(self) -> u32 {
        match self {
            Self::Unlit => FVF_VERTEX,
            Self::Lit => FVF_LVERTEX,
            Self::Transformed => FVF_TLVERTEX,
        }
    }
}
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Statistics {
    pub draws: u64,
    pub points: u64,
    pub lines: u64,
    pub triangles: u64,
    pub processed_vertices: u64,
}
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ClipStatus {
    pub flags: u32,
    pub status: u32,
    pub extent: [f32; 6],
}
fn token() -> Result<u32> {
    static NEXT: AtomicU32 = AtomicU32::new(1);
    NEXT.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
        .map_err(|_| Direct3dError::OUT_OF_MEMORY)
}

#[derive(Clone)]
pub struct ViewportObject {
    id: u32,
    data: Rc<RefCell<ViewportData>>,
}
struct ViewportData {
    owner: Option<u32>,
    viewport: Option<Viewport>,
    background: Option<u32>,
    background_depth: Option<Surface>,
    lights: Vec<(u32, Light)>,
}
impl ViewportObject {
    pub fn new(viewport: Viewport) -> Result<Self> {
        viewport.validate()?;
        Self::with_viewport(Some(viewport))
    }
    fn with_viewport(viewport: Option<Viewport>) -> Result<Self> {
        Ok(Self {
            id: token()?,
            data: Rc::new(RefCell::new(ViewportData {
                owner: None,
                viewport,
                background: None,
                background_depth: None,
                lights: Vec::new(),
            })),
        })
    }
    pub fn id(&self) -> u32 {
        self.id
    }
    pub fn get(&self) -> Viewport {
        self.data.borrow().viewport.unwrap_or(Viewport::full(0, 0))
    }
    fn configured(&self) -> Result<Viewport> {
        self.data
            .borrow()
            .viewport
            .ok_or(Direct3dError::VIEWPORT_DATA_NOT_SET)
    }
    pub fn set(&self, viewport: Viewport) -> Result<()> {
        viewport.validate()?;
        self.data.borrow_mut().viewport = Some(viewport);
        Ok(())
    }
    pub fn set_background(&self, material: Option<u32>) {
        self.data.borrow_mut().background = material
    }
    pub fn attach_light(&self, light: Light) -> Result<u32> {
        light.validate()?;
        let id = token()?;
        if self.data.borrow().lights.len() >= 8 {
            return Err(Direct3dError::UNSUPPORTED);
        }
        self.data.borrow_mut().lights.push((id, light));
        Ok(id)
    }
    pub fn remove_light(&self, id: u32) -> Result<()> {
        let mut v = self.data.borrow_mut();
        let i = v
            .lights
            .iter()
            .position(|x| x.0 == id)
            .ok_or(Direct3dError::INVALID_PARAMETERS)?;
        v.lights.remove(i);
        Ok(())
    }
}
struct StreamDraw {
    primitive: Primitive,
    format: VertexFormat,
    data: Vec<u8>,
    indices: Option<Vec<u16>>,
}
#[derive(Default)]
struct ExecuteEdits {
    state: BTreeSet<Key>,
    texture_keys: BTreeMap<u64, texture::ColorKeys>,
}
pub struct Device {
    id: u32,
    version: Version,
    execute_runtime: ExecuteRuntime,
    class: DeviceClass,
    target: Surface,
    state: Values,
    scene: bool,
    pending: Option<StreamDraw>,
    strided: draw::strided::Cache,
    fan: RefCell<draw::FanCache>,
    viewports: Vec<ViewportObject>,
    current: Option<ViewportObject>,
    materials: BTreeMap<u32, Material>,
    textures: BTreeMap<u32, Surface>,
    color_keys: RefCell<[Option<Rc<texture::ColorKey>>; 2]>,
    texture_readback: Option<crate::graphics::Image>,
    suspended_load: RefCell<Option<texture::PendingTransfers<texture::Load>>>,
    suspended_preload: RefCell<Option<texture::PendingTransfers<(u64, crate::graphics::Image)>>>,
    matrices: BTreeMap<u32, Matrix>,
    recording: Option<Block>,
    blocks: BTreeMap<u32, Block>,
    stats: Statistics,
    clip: ClipStatus,
    picks: Vec<PickRecord>,
    execute_edits: Option<ExecuteEdits>,
}
impl Drop for Device {
    fn drop(&mut self) {
        for v in &self.viewports {
            v.data.borrow_mut().owner = None
        }
    }
}
impl Device {
    pub fn new(version: Version, target: Surface) -> Result<Self> {
        Self::with_execute_runtime(version, target, ExecuteRuntime::DirectX7)
    }
    pub fn with_execute_runtime(
        version: Version,
        target: Surface,
        execute_runtime: ExecuteRuntime,
    ) -> Result<Self> {
        Self::create(version, target, DeviceClass::Hal, execute_runtime)
    }
    fn create(
        version: Version,
        target: Surface,
        class: DeviceClass,
        execute_runtime: ExecuteRuntime,
    ) -> Result<Self> {
        if execute_runtime != ExecuteRuntime::DirectX7 && version != Version::V1 {
            return Err(Direct3dError::NO_INTERFACE);
        }
        if version == Version::V7 && !target.creator().supports_d3d7() {
            return Err(Direct3dError::NO_INTERFACE);
        }
        let image = target.render_image()?;
        if !version
            .capabilities()
            .render_targets
            .contains(&image.format())
        {
            return Err(Direct3dError::UNSUPPORTED);
        }
        class.check_target(&target)?;
        let depth = target.depth_image()?.is_some();
        Ok(Self {
            id: token()?,
            version,
            execute_runtime,
            class,
            state: Values::new(Viewport::full(image.width(), image.height()), depth),
            target,
            scene: false,
            pending: None,
            strided: Default::default(),
            fan: Default::default(),
            viewports: Vec::new(),
            current: None,
            materials: BTreeMap::new(),
            textures: BTreeMap::new(),
            color_keys: Default::default(),
            texture_readback: None,
            suspended_load: RefCell::default(),
            suspended_preload: RefCell::default(),
            matrices: BTreeMap::new(),
            recording: None,
            blocks: BTreeMap::new(),
            stats: Statistics::default(),
            clip: ClipStatus {
                status: 0x01ff_f000,
                ..Default::default()
            },
            picks: Vec::new(),
            execute_edits: None,
        })
    }
    pub fn id(&self) -> u32 {
        self.id
    }
    pub fn version(&self) -> Version {
        self.version
    }
    fn at_least(&self, v: Version) -> Result<()> {
        if self.version >= v {
            Ok(())
        } else {
            Err(Direct3dError::NO_INTERFACE)
        }
    }
    fn legacy(&self) -> Result<()> {
        if self.version == Version::V7 {
            Err(Direct3dError::NO_INTERFACE)
        } else {
            Ok(())
        }
    }
    pub fn render_target(&self) -> Surface {
        self.target.clone()
    }
    pub fn set_render_target(&mut self, target: Surface) -> Result<()> {
        self.at_least(Version::V2)?;
        if !self.target.same_device(&target) {
            return Err(Direct3dError::INVALID_PARAMETERS);
        }
        if !self
            .version
            .capabilities()
            .render_targets
            .contains(&target.render_image()?.format())
        {
            return Err(Direct3dError::UNSUPPORTED);
        }
        target.depth_image()?;
        self.class.check_target(&target)?;
        self.target = target;
        Ok(())
    }
    pub fn begin_scene(&mut self) -> Result<()> {
        if self.scene {
            return Err(Direct3dError::IN_SCENE);
        }
        self.scene = true;
        Ok(())
    }
    pub fn end_scene(&mut self) -> Result<()> {
        if !self.scene {
            return Err(Direct3dError::NOT_IN_SCENE);
        }
        if self.pending.is_some() {
            return Err(Direct3dError::IN_BEGIN);
        }
        self.strided.end_scene();
        if self.version == Version::V7
            && let Some(stats) = self.target.texture_stats()
        {
            stats.end_scene();
        }
        self.scene = false;
        Ok(())
    }
    pub fn statistics(&self) -> Statistics {
        self.stats
    }
    pub fn clip_status(&self) -> ClipStatus {
        self.clip
    }
    pub fn set_clip_status(&mut self, clip: ClipStatus) -> Result<()> {
        let n = if clip.flags & 4 != 0 {
            6
        } else if clip.flags & 2 != 0 {
            4
        } else {
            0
        };
        if clip.flags & !7 != 0
            || clip.flags & 6 == 6
            || !clip.extent[..n].iter().all(|v| v.is_finite())
        {
            return Err(Direct3dError::INVALID_PARAMETERS);
        }
        self.clip = clip;
        Ok(())
    }
    pub fn add_viewport(&mut self, v: &ViewportObject) -> Result<()> {
        self.legacy()?;
        if v.data.borrow().owner.is_some()
            || v.data
                .borrow()
                .background_depth
                .as_ref()
                .is_some_and(|s| !self.target.same_device(s))
        {
            return Err(Direct3dError::INVALID_VIEWPORT);
        }
        v.data.borrow_mut().owner = Some(self.id);
        self.viewports.push(v.clone());
        Ok(())
    }
    pub fn delete_viewport(&mut self, v: &ViewportObject) -> Result<()> {
        self.legacy()?;
        let i = self
            .viewports
            .iter()
            .position(|x| x.id == v.id)
            .ok_or(Direct3dError::INVALID_VIEWPORT)?;
        if self.current.as_ref().is_some_and(|x| x.id == v.id) {
            self.current = None;
        }
        self.viewports.remove(i);
        v.data.borrow_mut().owner = None;
        Ok(())
    }
    pub fn viewports(&self) -> &[ViewportObject] {
        &self.viewports
    }
    pub fn set_current_viewport(&mut self, v: &ViewportObject) -> Result<()> {
        self.legacy()?;
        self.at_least(Version::V2)?;
        if v.data.borrow().owner != Some(self.id) {
            return Err(Direct3dError::INVALID_VIEWPORT);
        }
        self.current = Some(v.clone());
        Ok(())
    }
    pub fn current_viewport(&self) -> Option<ViewportObject> {
        self.current.clone()
    }
    pub fn viewport(&self) -> Viewport {
        self.current
            .as_ref()
            .map_or(self.state.viewport, ViewportObject::get)
    }
    pub fn set_viewport(&mut self, v: Viewport) -> Result<()> {
        self.at_least(Version::V7)?;
        v.validate()?;
        let target = self.target.descriptor();
        if v.x + v.width > target.width || v.y + v.height > target.height {
            return Err(Direct3dError::INVALID_PARAMETERS);
        }
        if self.recording.is_none() {
            self.current = None;
        }
        self.write(Key::Viewport).viewport = v;
        Ok(())
    }
    pub fn register_material(&mut self, m: Material) -> Result<u32> {
        self.legacy()?;
        m.validate()?;
        let h = token()?;
        self.materials.insert(h, m);
        Ok(h)
    }
    pub fn update_material(&mut self, h: u32, material: Material) -> Result<()> {
        material.validate()?;
        *self
            .materials
            .get_mut(&h)
            .ok_or(Direct3dError::INVALID_PARAMETERS)? = material;
        Ok(())
    }
    pub fn release_material(&mut self, h: u32) -> Result<()> {
        self.materials
            .remove(&h)
            .map(|_| ())
            .ok_or(Direct3dError::INVALID_PARAMETERS)
    }
    pub fn release_texture_handle(&mut self, h: u32) -> Result<()> {
        self.textures
            .remove(&h)
            .map(|_| ())
            .ok_or(Direct3dError::INVALID_PARAMETERS)
    }
    pub fn register_texture(&mut self, t: &Surface) -> Result<u32> {
        self.legacy()?;
        self.check_texture(t)?;
        let h = token()?;
        self.textures.insert(h, t.clone());
        Ok(h)
    }
    pub fn swap_texture_handles(&mut self, a: u32, b: u32) -> Result<()> {
        self.legacy()?;
        let x = self
            .textures
            .get(&a)
            .cloned()
            .ok_or(Direct3dError::INVALID_PARAMETERS)?;
        let y = self
            .textures
            .get(&b)
            .cloned()
            .ok_or(Direct3dError::INVALID_PARAMETERS)?;
        self.textures.insert(a, y);
        self.textures.insert(b, x);
        let active = self.state.render[1];
        if active == a || active == b {
            self.state.writing(Key::Texture(0)).textures[0] = self.textures.get(&active).cloned();
            self.prune_color_keys();
        }
        Ok(())
    }
    fn check_texture(&self, t: &Surface) -> Result<()> {
        if !self.target.same_device(t) {
            return Err(Direct3dError::INVALID_PARAMETERS);
        }
        if t.descriptor().format.is_bump() && self.version < Version::V3 {
            return Err(Direct3dError::UNSUPPORTED);
        }
        t.texture_image()?;
        Ok(())
    }
    pub fn set_texture(&mut self, n: usize, t: Option<&Surface>) -> Result<()> {
        self.at_least(Version::V3)?;
        if n >= 8 {
            return Err(Direct3dError::INVALID_PARAMETERS);
        }
        if let Some(t) = t {
            self.check_texture(t)?;
        }
        self.write(Key::Texture(n)).textures[n] = t.cloned();
        if self.version == Version::V7
            && let Some(stats) = self.target.texture_stats()
        {
            stats.record(|a| a.sets = a.sets.wrapping_add(1));
        }
        self.prune_color_keys();
        Ok(())
    }
    pub fn texture(&self, n: usize) -> Result<Option<Surface>> {
        self.state
            .textures
            .get(n)
            .cloned()
            .ok_or(Direct3dError::INVALID_PARAMETERS)
    }
    pub fn set_material(&mut self, m: Material) -> Result<()> {
        self.at_least(Version::V7)?;
        m.validate()?;
        let state = self.write(Key::Material);
        state.material = m;
        state.material_handle = 0;
        Ok(())
    }
    pub fn material(&self) -> Material {
        self.state.material
    }
    pub fn set_light(&mut self, n: u32, l: Light) -> Result<()> {
        self.at_least(Version::V7)?;
        if l.kind == LightType::ParallelPoint {
            return Err(Direct3dError::INVALID_PARAMETERS);
        }
        l.validate()?;
        self.write(Key::Light(n)).lights.insert(n, l);
        Ok(())
    }
    pub fn light(&self, n: u32) -> Result<Light> {
        self.state
            .lights
            .get(&n)
            .copied()
            .ok_or(Direct3dError::INVALID_PARAMETERS)
    }
    pub fn enable_light(&mut self, n: u32, enabled: bool) -> Result<()> {
        self.at_least(Version::V7)?;
        if enabled
            && self.recording.is_none()
            && !self.state.enabled.contains(&n)
            && self.state.enabled.len() >= 8
        {
            return Err(Direct3dError::UNSUPPORTED);
        }
        if !self.state.lights.contains_key(&n)
            && self
                .recording
                .as_ref()
                .is_none_or(|b| !b.values.lights.contains_key(&n))
        {
            self.set_light(n, Light::default())?;
        }
        let active = &mut self.write(Key::LightEnabled(n)).enabled;
        if enabled {
            active.insert(n);
        } else {
            active.remove(&n);
        }
        Ok(())
    }
    pub fn light_enabled(&self, n: u32) -> bool {
        self.state.enabled.contains(&n)
    }
    pub fn set_clip_plane(&mut self, n: usize, plane: [f32; 4]) -> Result<()> {
        self.at_least(Version::V7)?;
        if n >= 6 || !plane.into_iter().all(f32::is_finite) {
            return Err(Direct3dError::INVALID_PARAMETERS);
        }
        self.write(Key::Plane(n)).planes[n] = plane;
        Ok(())
    }
    pub fn clip_plane(&self, n: usize) -> Result<[f32; 4]> {
        self.state
            .planes
            .get(n)
            .copied()
            .ok_or(Direct3dError::INVALID_PARAMETERS)
    }
}
