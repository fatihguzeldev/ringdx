//! Direct3D Immediate Mode. A device keeps the public DirectDraw surface bound;
//! commands resolve that surface's current allocation when they are accepted.
mod buffer;
mod caps;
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
pub use viewport::TransformData;
mod views;
pub use views::{DeviceView, Immediate1, Immediate2, Immediate3, Immediate7};
mod transform;
mod vertex;
use crate::directdraw::{self, Surface};
use crate::graphics::{Clear, DrawTopology, PixelFormat, Rect, RenderError, Renderer};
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
            textures: &[Index8, Rgb555, Rgb565, Bgr24, Xrgb8888, Argb8888],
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
    viewport: Viewport,
    background: Option<u32>,
    background_depth: Option<Surface>,
    lights: Vec<(u32, Light)>,
}
impl ViewportObject {
    pub fn new(viewport: Viewport) -> Result<Self> {
        viewport.validate()?;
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
        self.data.borrow().viewport
    }
    pub fn set(&self, viewport: Viewport) -> Result<()> {
        viewport.validate()?;
        self.data.borrow_mut().viewport = viewport;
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
pub struct Device {
    id: u32,
    version: Version,
    execute_runtime: ExecuteRuntime,
    class: DeviceClass,
    target: Surface,
    state: Values,
    scene: bool,
    pending: Option<StreamDraw>,
    viewports: Vec<ViewportObject>,
    current: Option<ViewportObject>,
    materials: BTreeMap<u32, Material>,
    textures: BTreeMap<u32, Surface>,
    color_keys: RefCell<[Option<Rc<texture::ColorKey>>; 2]>,
    matrices: BTreeMap<u32, Matrix>,
    recording: Option<Block>,
    blocks: BTreeMap<u32, Block>,
    stats: Statistics,
    clip: ClipStatus,
    picks: Vec<PickRecord>,
    execute_writes: Option<BTreeSet<Key>>,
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
            viewports: Vec::new(),
            current: None,
            materials: BTreeMap::new(),
            textures: BTreeMap::new(),
            color_keys: Default::default(),
            matrices: BTreeMap::new(),
            recording: None,
            blocks: BTreeMap::new(),
            stats: Statistics::default(),
            clip: ClipStatus::default(),
            picks: Vec::new(),
            execute_writes: None,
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
        if clip.flags & !7 != 0 || !clip.extent.into_iter().all(f32::is_finite) {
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
    fn write(&mut self, key: Key) -> &mut Values {
        if let Some(changed) = &mut self.execute_writes {
            changed.insert(key);
        }
        if let Some(block) = &mut self.recording {
            block.keys.insert(key);
            &mut block.values
        } else {
            &mut self.state
        }
    }
    pub fn set_viewport(&mut self, v: Viewport) -> Result<()> {
        self.at_least(Version::V7)?;
        v.validate()?;
        if self.recording.is_none() {
            self.current = None;
        }
        self.write(Key::Viewport).viewport = v;
        Ok(())
    }
    pub fn transform(&self, slot: u32) -> Result<Matrix> {
        self.state.get_matrix(slot)
    }
    pub fn set_transform(&mut self, slot: u32, m: Matrix) -> Result<()> {
        self.state.get_matrix(slot)?;
        if !m.iter().flatten().all(|f| f.is_finite()) {
            return Err(Direct3dError::INVALID_MATRIX);
        }
        let state = self.write(Key::Matrix(slot));
        *state.matrix(slot)? = m;
        if (1..=3).contains(&slot) {
            state.matrix_handles[slot as usize - 1] = None;
        }
        Ok(())
    }
    pub fn multiply_transform(&mut self, slot: u32, m: Matrix) -> Result<()> {
        self.set_transform(slot, transform::multiply(m, self.transform(slot)?))
    }
    pub fn register_matrix(&mut self, m: Matrix) -> Result<u32> {
        self.legacy()?;
        if !m.iter().flatten().all(|f| f.is_finite()) {
            return Err(Direct3dError::INVALID_MATRIX);
        }
        let k = token()?;
        self.matrices.insert(k, m);
        Ok(k)
    }
    pub fn matrix_value(&self, k: u32) -> Result<Matrix> {
        self.matrices
            .get(&k)
            .copied()
            .ok_or(Direct3dError::INVALID_MATRIX)
    }
    pub fn update_matrix(&mut self, k: u32, m: Matrix) -> Result<()> {
        if !m.iter().flatten().all(|f| f.is_finite()) {
            return Err(Direct3dError::INVALID_MATRIX);
        }
        *self
            .matrices
            .get_mut(&k)
            .ok_or(Direct3dError::INVALID_MATRIX)? = m;
        for (slot, handle) in self.state.matrix_handles.into_iter().enumerate() {
            if handle == Some(k) {
                let slot = slot as u32 + 1;
                *self.write(Key::Matrix(slot)).matrix(slot)? = m;
            }
        }
        Ok(())
    }
    pub fn delete_matrix(&mut self, k: u32) -> Result<()> {
        self.matrices
            .remove(&k)
            .ok_or(Direct3dError::INVALID_MATRIX)?;
        for handle in &mut self.state.matrix_handles {
            if *handle == Some(k) {
                *handle = None;
            }
        }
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
            self.state.textures[0] = self.textures.get(&active).cloned();
        }
        Ok(())
    }
    fn check_texture(&self, t: &Surface) -> Result<()> {
        if !self.target.same_device(t) {
            return Err(Direct3dError::INVALID_PARAMETERS);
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
    pub fn begin_state_block(&mut self) -> Result<()> {
        self.at_least(Version::V7)?;
        if self.recording.is_some() {
            return Err(Direct3dError::IN_STATE_BLOCK);
        }
        self.recording = Some(Block::capture(&self.state, BTreeSet::new()));
        Ok(())
    }
    pub fn end_state_block(&mut self) -> Result<u32> {
        let id = token()?;
        let b = self
            .recording
            .take()
            .ok_or(Direct3dError::NOT_IN_STATE_BLOCK)?;
        self.blocks.insert(id, b);
        Ok(id)
    }
    pub fn create_state_block(&mut self, kind: BlockKind) -> Result<u32> {
        self.at_least(Version::V7)?;
        if self.recording.is_some() {
            return Err(Direct3dError::IN_STATE_BLOCK);
        }
        let keys = self.state.keys().filter(|k| k.included(kind)).collect();
        let id = token()?;
        self.blocks.insert(id, Block::capture(&self.state, keys));
        Ok(id)
    }
    pub fn capture_state_block(&mut self, id: u32) -> Result<()> {
        if self.recording.is_some() {
            return Err(Direct3dError::IN_STATE_BLOCK);
        }
        let block = self
            .blocks
            .get_mut(&id)
            .ok_or(Direct3dError::INVALID_STATE_BLOCK)?;
        for &k in &block.keys {
            block.values.copy_key(&self.state, k)
        }
        Ok(())
    }
    pub fn apply_state_block(&mut self, id: u32) -> Result<()> {
        if self.recording.is_some() {
            return Err(Direct3dError::IN_STATE_BLOCK);
        }
        let b = self
            .blocks
            .get(&id)
            .ok_or(Direct3dError::INVALID_STATE_BLOCK)?;
        let mut active = self.state.enabled.clone();
        for &key in &b.keys {
            if let Key::LightEnabled(n) = key {
                if b.values.enabled.contains(&n) {
                    active.insert(n);
                } else {
                    active.remove(&n);
                }
            }
        }
        if active.len() > 8 {
            return Err(Direct3dError::UNSUPPORTED);
        }
        if b.keys.contains(&Key::Viewport) {
            self.current = None;
        }
        for &k in &b.keys {
            self.state.copy_key(&b.values, k)
        }
        Ok(())
    }
    pub fn delete_state_block(&mut self, id: u32) -> Result<()> {
        self.blocks
            .remove(&id)
            .map(|_| ())
            .ok_or(Direct3dError::INVALID_STATE_BLOCK)
    }
    pub fn clear(
        &self,
        renderer: &mut impl Renderer,
        rects: &[Rect],
        color: Option<u32>,
        z: Option<f32>,
        stencil: Option<u8>,
    ) -> Result<()> {
        let v = self.viewport();
        self.clear_view(
            renderer,
            v,
            rects,
            color,
            z.map(viewport::ClearDepth::Value),
            stencil,
        )
    }
    fn clear_view(
        &self,
        renderer: &mut impl Renderer,
        v: Viewport,
        rects: &[Rect],
        color: Option<u32>,
        z: Option<viewport::ClearDepth>,
        stencil: Option<u8>,
    ) -> Result<()> {
        let target = self.target.render_image()?;
        let depth = self.target.depth_image()?;
        if matches!(&z, Some(viewport::ClearDepth::Value(n)) if !(0.0..=1.0).contains(n)) {
            return Err(Direct3dError::INVALID_PARAMETERS);
        }
        if z.is_some() && depth.is_none() {
            return Err(Direct3dError::DEPTH_MISSING);
        }
        if stencil.is_some()
            && depth
                .as_ref()
                .is_none_or(|d| d.format() != PixelFormat::Z24S8)
        {
            return Err(Direct3dError::STENCIL_MISSING);
        }
        let bound = Rect {
            left: v.x,
            top: v.y,
            right: (v.x + v.width).min(target.width()),
            bottom: (v.y + v.height).min(target.height()),
        };
        let mut visible = Vec::new();
        let input = if rects.is_empty() {
            std::slice::from_ref(&bound)
        } else {
            rects
        };
        for r in input {
            let part = Rect {
                left: r.left.max(bound.left),
                top: r.top.max(bound.top),
                right: r.right.min(bound.right),
                bottom: r.bottom.min(bound.bottom),
            };
            if part.left < part.right && part.top < part.bottom {
                visible.push(part)
            }
        }
        if !visible.is_empty() {
            let z = match z {
                Some(viewport::ClearDepth::Field(field)) => {
                    viewport::restore_depth_field(
                        renderer,
                        &field,
                        depth.as_ref().unwrap(),
                        &visible,
                    )?;
                    None
                }
                Some(viewport::ClearDepth::Value(value)) => Some(value),
                None => None,
            };
            if color.is_none() && stencil.is_none() && z.is_none() {
                return Ok(());
            }
            renderer.clear(Clear {
                target: &target,
                depth: depth.as_ref(),
                rects: &visible,
                color: color.map(transform::argb),
                z,
                stencil,
            })?;
        }
        Ok(())
    }
}
