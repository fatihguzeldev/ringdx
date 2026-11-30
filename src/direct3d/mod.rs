mod calls;
mod draw;
mod execute;
pub mod programmed;
mod run;
mod state;
mod vertices;

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
};

use serde::{Deserialize, Serialize};

use crate::{
    directdraw::{
        self, DirectDraw, Handle as SurfaceHandle, Interface as DrawInterface, SurfaceForDraw,
    },
    graphics::{Arena, Blit, Clear, Command, Graphics, PixelFormat, Rect},
};

pub use calls::{Direct3dRequest, Direct3dResponse, VertexBufferDesc};
pub use draw::{ClipStatus, Statistics};
pub use execute::{ExecuteData, ExecuteFault, ExecuteStatus};
pub use state::StateBlockKind;
pub use vertices::{
    Light, LightType, Material, Matrix, Stream, StridedVertices, Viewport, ViewportProjection,
};

use draw::{
    DrawInput, PreparedDraw, active_lights, check_viewport, prepare, transform_for, viewport_rect,
};
use execute::{ExecutePlan, decode};
use state::{STAGES, State, StateKey};
use vertices::{FVF_LVERTEX, FVF_TLVERTEX, FVF_VERTEX, IDENTITY, InputVertex, VertexFormat};

pub type Result<T> = std::result::Result<T, Direct3dError>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Direct3dError(pub u32);

impl Direct3dError {
    pub const INVALID_PARAMETERS: Self = Self(0x8007_0057);
    pub const NO_INTERFACE: Self = Self(0x8000_4002);
    pub const OUT_OF_MEMORY: Self = Self(0x8007_000e);
    pub const INVALID_DEVICE: Self = Self::legacy(705);
    pub const EXECUTE_LOCKED: Self = Self::legacy(714);
    pub const EXECUTE_NOT_LOCKED: Self = Self::legacy(715);
    pub const EXECUTE_FAILED: Self = Self::legacy(716);
    pub const TEXTURE_LOAD_FAILED: Self = Self::legacy(725);
    pub const TEXTURE_SWAP_FAILED: Self = Self::legacy(726);
    pub const INVALID_VIEWPORT: Self = Self::legacy(735);
    pub const INVALID_PRIMITIVE: Self = Self::legacy(736);
    pub const INVALID_VERTEX_TYPE: Self = Self::legacy(737);
    pub const LIGHT_HAS_VIEWPORT: Self = Self::legacy(751);
    pub const LIGHT_NOT_IN_VIEWPORT: Self = Self::legacy(752);
    pub const IN_SCENE: Self = Self::legacy(760);
    pub const NOT_IN_SCENE: Self = Self::legacy(761);
    pub const IN_BEGIN: Self = Self::legacy(770);
    pub const NOT_IN_BEGIN: Self = Self::legacy(771);
    pub const NO_VIEWPORTS: Self = Self::legacy(772);
    pub const VIEWPORT_NOT_SET: Self = Self::legacy(773);
    pub const NO_CURRENT_VIEWPORT: Self = Self::legacy(775);
    pub const INVALID_VERTEX: Self = Self::legacy(2048);
    pub const VERTEX_BUFFER_LOCKED: Self = Self::legacy(2062);
    pub const VERTEX_BUFFER_UNLOCK_FAILED: Self = Self::legacy(2063);
    pub const DEPTH_MISSING: Self = Self::legacy(2070);
    pub const STENCIL_MISSING: Self = Self::legacy(2071);
    pub const WRONG_TEXTURE_FORMAT: Self = Self::legacy(2072);
    pub const UNSUPPORTED_COLOR_OPERATION: Self = Self::legacy(2073);
    pub const CONFLICTING_RENDER_STATE: Self = Self::legacy(2081);
    pub const UNSUPPORTED_TEXTURE_FILTER: Self = Self::legacy(2082);
    pub const TOO_MANY_PRIMITIVES: Self = Self::legacy(2083);
    pub const INVALID_MATRIX: Self = Self::legacy(2084);
    pub const TOO_MANY_VERTICES: Self = Self::legacy(2085);
    pub const INVALID_STATE_BLOCK: Self = Self::legacy(2100);
    pub const IN_STATE_BLOCK: Self = Self::legacy(2101);
    pub const NOT_IN_STATE_BLOCK: Self = Self::legacy(2102);

    const fn legacy(code: u32) -> Self {
        Self(0x8876_0000 | code)
    }
    pub const fn hresult(self) -> u32 {
        self.0
    }
}

impl fmt::Display for Direct3dError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Direct3D error {:#010x}", self.0)
    }
}

impl std::error::Error for Direct3dError {}

impl From<directdraw::Error> for Direct3dError {
    fn from(value: directdraw::Error) -> Self {
        Self(value.hresult())
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Hash, Serialize)]
#[serde(transparent)]
pub struct Handle(pub u64);

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Version {
    V1,
    V2,
    V3,
    #[default]
    V7,
}

impl Version {
    fn factory(self) -> directdraw::Version {
        match self {
            Self::V1 => directdraw::Version::V1,
            Self::V2 => directdraw::Version::V2,
            Self::V3 => directdraw::Version::V3,
            Self::V7 => directdraw::Version::V7,
        }
    }

    fn surface(self) -> directdraw::Version {
        match self {
            Self::V1 | Self::V2 => directdraw::Version::V1,
            Self::V3 => directdraw::Version::V4,
            Self::V7 => directdraw::Version::V7,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceClass {
    Rgb,
    #[default]
    Hal,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct DeviceCaps {
    pub class: DeviceClass,
    pub hardware_rasterization: bool,
    pub hardware_transform_and_light: bool,
    pub max_texture_stages: u8,
    pub max_lights: u8,
    pub max_clip_planes: u8,
    pub max_vertices: u16,
    pub max_texture_extent: u32,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct DeviceView {
    pub handle: Handle,
    pub version: Version,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub struct PickRecord {
    pub opcode: u8,
    pub offset: u32,
    pub depth: f32,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub struct Sphere {
    pub center: [f32; 3],
    pub radius: f32,
}

struct Owned<T> {
    refs: u32,
    value: T,
}

impl<T> Owned<T> {
    fn new(value: T) -> Self {
        Self { refs: 1, value }
    }
}

#[derive(Default)]
pub struct Direct3d {
    devices: Arena<Owned<Device>>,
    viewports: Arena<Owned<ViewportObject>>,
    materials: Arena<Owned<Material>>,
    lights: Arena<Owned<LightObject>>,
    vertex_buffers: Arena<Owned<VertexBuffer>>,
    execute_buffers: Arena<Owned<ExecuteBuffer>>,
}

struct Device {
    owner: SurfaceHandle,
    target: SurfaceHandle,
    class: DeviceClass,
    scene: bool,
    state: State,
    viewports: Vec<Handle>,
    current_viewport: Option<Handle>,
    material_handles: BTreeMap<u32, Handle>,
    texture_handles: BTreeMap<u32, SurfaceHandle>,
    matrices: BTreeMap<u32, Matrix>,
    matrix_bindings: [Option<u32>; 3],
    light_states: [u32; 9],
    stats: Statistics,
    clip_status: ClipStatus,
    immediate: Option<Immediate>,
    state_blocks: BTreeMap<u32, StateBlock>,
    capture: Option<StateBlock>,
    picks: Vec<PickRecord>,
}

struct ViewportObject {
    value: Option<Viewport>,
    device: Option<Handle>,
    lights: Vec<Handle>,
    background: Option<u32>,
    depth: Option<SurfaceHandle>,
}

struct LightObject {
    value: Light,
    viewport: Option<Handle>,
}

struct Immediate {
    primitive: u32,
    format: VertexFormat,
    vertices: Vec<InputVertex>,
    indices: Option<Vec<u16>>,
}

struct VertexBuffer {
    desc: VertexBufferDesc,
    bytes: Vec<u8>,
    decoded: Option<Arc<[InputVertex]>>,
    locked: bool,
}

impl VertexBuffer {
    fn decoded(&mut self) -> Result<Arc<[InputVertex]>> {
        if self.locked {
            return Err(Direct3dError::VERTEX_BUFFER_LOCKED);
        }
        if let Some(vertices) = &self.decoded {
            return Ok(vertices.clone());
        }
        let format = VertexFormat::new(self.desc.fvf)?;
        let decoded: Arc<[InputVertex]> = format
            .decode(&self.bytes, self.desc.count, format.size())?
            .into();
        self.decoded = Some(decoded.clone());
        Ok(decoded)
    }
}

struct ExecuteBuffer {
    bytes: Vec<u8>,
    data: ExecuteData,
    plan: Option<Arc<ExecutePlan>>,
    locked: bool,
}

impl ExecuteBuffer {
    fn plan(&mut self) -> std::result::Result<Arc<ExecutePlan>, ExecuteFault> {
        if let Some(plan) = &self.plan {
            return Ok(plan.clone());
        }
        let plan = decode(&self.bytes, self.data)?;
        self.plan = Some(plan.clone());
        Ok(plan)
    }
}

struct StateBlock {
    state: State,
    keys: BTreeSet<StateKey>,
}

static NEXT_LOCAL_HANDLE: AtomicU32 = AtomicU32::new(1);

fn local_handle() -> Result<u32> {
    NEXT_LOCAL_HANDLE
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |handle| {
            handle.checked_add(1)
        })
        .map_err(|_| Direct3dError::OUT_OF_MEMORY)
}

fn object<T>(arena: &Arena<Owned<T>>, handle: Handle) -> Result<&T> {
    arena
        .get(handle.0)
        .map(|owned| &owned.value)
        .ok_or(Direct3dError::INVALID_PARAMETERS)
}

fn object_mut<T>(arena: &mut Arena<Owned<T>>, handle: Handle) -> Result<&mut T> {
    arena
        .get_mut(handle.0)
        .map(|owned| &mut owned.value)
        .ok_or(Direct3dError::INVALID_PARAMETERS)
}

fn add_object<T>(arena: &mut Arena<Owned<T>>, value: T) -> Handle {
    Handle(arena.insert(Owned::new(value)))
}

fn contain<T>(arena: &Arena<Owned<T>>, handle: Handle) -> bool {
    arena.contains(handle.0)
}

fn retain<T>(arena: &mut Arena<Owned<T>>, handle: Handle) -> Result<u32> {
    let owned = arena
        .get_mut(handle.0)
        .ok_or(Direct3dError::INVALID_PARAMETERS)?;
    owned.refs = owned
        .refs
        .checked_add(1)
        .ok_or(Direct3dError::OUT_OF_MEMORY)?;
    Ok(owned.refs)
}

fn release<T>(arena: &mut Arena<Owned<T>>, handle: Handle) -> Result<(u32, Option<T>)> {
    let owned = arena
        .get_mut(handle.0)
        .ok_or(Direct3dError::INVALID_PARAMETERS)?;
    owned.refs -= 1;
    if owned.refs == 0 {
        Ok((0, arena.remove(handle.0).map(|o| o.value)))
    } else {
        Ok((owned.refs, None))
    }
}

fn caps(graphics: &Graphics, class: DeviceClass) -> DeviceCaps {
    DeviceCaps {
        class,
        hardware_rasterization: class == DeviceClass::Hal,
        hardware_transform_and_light: false,
        max_texture_stages: STAGES as u8,
        max_lights: 8,
        max_clip_planes: 6,
        max_vertices: u16::MAX,
        max_texture_extent: graphics.max_extent(),
    }
}

fn check_target(draw: &DirectDraw, target: SurfaceHandle) -> Result<SurfaceForDraw> {
    let surface = draw.surface_for_draw(target)?;
    if !surface.render_target_eligible
        || surface.texture.desc().format.is_depth()
        || surface.texture.desc().format == PixelFormat::Indexed8
    {
        return Err(Direct3dError::INVALID_DEVICE);
    }
    Ok(surface)
}

fn check_texture(
    draw: &DirectDraw,
    owner: SurfaceHandle,
    target: SurfaceHandle,
) -> Result<SurfaceForDraw> {
    let surface = draw.surface_for_draw(target)?;
    if !surface.texture_eligible || surface.owner != owner {
        return Err(Direct3dError::WRONG_TEXTURE_FORMAT);
    }
    Ok(surface)
}

impl Device {
    fn write_state(&mut self) -> &mut State {
        if let Some(capture) = &mut self.capture {
            &mut capture.state
        } else {
            &mut self.state
        }
    }

    fn changed(&mut self, keys: impl IntoIterator<Item = StateKey>) {
        if let Some(capture) = &mut self.capture {
            capture.keys.extend(keys);
        }
    }
}

impl Direct3d {
    pub fn new() -> Self {
        Self::default()
    }

    fn device(&self, handle: Handle) -> Result<&Device> {
        object(&self.devices, handle).map_err(|_| Direct3dError::INVALID_DEVICE)
    }

    fn device_mut(&mut self, handle: Handle) -> Result<&mut Device> {
        object_mut(&mut self.devices, handle).map_err(|_| Direct3dError::INVALID_DEVICE)
    }

    fn retain(&mut self, handle: Handle) -> Result<u32> {
        if contain(&self.devices, handle) {
            retain(&mut self.devices, handle)
        } else if contain(&self.viewports, handle) {
            retain(&mut self.viewports, handle)
        } else if contain(&self.materials, handle) {
            retain(&mut self.materials, handle)
        } else if contain(&self.lights, handle) {
            retain(&mut self.lights, handle)
        } else if contain(&self.vertex_buffers, handle) {
            retain(&mut self.vertex_buffers, handle)
        } else {
            retain(&mut self.execute_buffers, handle)
        }
    }

    fn release(&mut self, handle: Handle, draw: &mut DirectDraw) -> Result<u32> {
        if contain(&self.devices, handle) {
            let (refs, device) = release(&mut self.devices, handle)?;
            if let Some(device) = device {
                for viewport in device.viewports {
                    object_mut(&mut self.viewports, viewport)?.device = None;
                    self.release(viewport, draw)?;
                }
                for material in device.material_handles.into_values() {
                    self.release(material, draw)?;
                }
                for texture in device
                    .texture_handles
                    .into_values()
                    .chain(device.state.textures.into_iter().flatten())
                {
                    draw.release(texture)?;
                }
                for block in device.state_blocks.into_values() {
                    drop_block(draw, &block)?;
                }
                if let Some(capture) = device.capture {
                    for texture in capture.state.textures.into_iter().flatten() {
                        draw.release(texture)?;
                    }
                }
                draw.release(device.target)?;
                draw.release(device.owner)?;
            }
            Ok(refs)
        } else if contain(&self.viewports, handle) {
            let (refs, viewport) = release(&mut self.viewports, handle)?;
            if let Some(viewport) = viewport {
                for light in viewport.lights {
                    object_mut(&mut self.lights, light)?.viewport = None;
                    self.release(light, draw)?;
                }
                if let Some(depth) = viewport.depth {
                    draw.release(depth)?;
                }
            }
            Ok(refs)
        } else if contain(&self.materials, handle) {
            Ok(release(&mut self.materials, handle)?.0)
        } else if contain(&self.lights, handle) {
            Ok(release(&mut self.lights, handle)?.0)
        } else if contain(&self.vertex_buffers, handle) {
            Ok(release(&mut self.vertex_buffers, handle)?.0)
        } else {
            Ok(release(&mut self.execute_buffers, handle)?.0)
        }
    }

    fn create_device(
        &mut self,
        draw: &mut DirectDraw,
        target: SurfaceHandle,
        class: DeviceClass,
    ) -> Result<Handle> {
        let surface = check_target(draw, target)?;
        let desc = surface.texture.desc();
        draw.retain(surface.owner)?;
        if let Err(error) = draw.retain(target) {
            draw.release(surface.owner)?;
            return Err(error.into());
        }
        let mut light_states = [0; 9];
        light_states[3] = 2;
        light_states[6] = 1.0_f32.to_bits();
        light_states[7] = 1.0_f32.to_bits();
        light_states[8] = 1;
        Ok(add_object(
            &mut self.devices,
            Device {
                owner: surface.owner,
                target,
                class,
                scene: false,
                state: State::new(
                    Viewport::full(desc.width, desc.height),
                    surface.depth.is_some(),
                ),
                viewports: Vec::new(),
                current_viewport: None,
                material_handles: BTreeMap::new(),
                texture_handles: BTreeMap::new(),
                matrices: BTreeMap::new(),
                matrix_bindings: [None; 3],
                light_states,
                stats: Statistics::default(),
                clip_status: ClipStatus::default(),
                immediate: None,
                state_blocks: BTreeMap::new(),
                capture: None,
                picks: Vec::new(),
            },
        ))
    }
}

fn retained_surface(
    draw: &mut DirectDraw,
    surface: Option<SurfaceHandle>,
) -> Result<Direct3dResponse> {
    if let Some(surface) = surface {
        draw.retain(surface)?;
    }
    Ok(Direct3dResponse::Surface(surface))
}

fn drop_block(draw: &mut DirectDraw, block: &StateBlock) -> Result<()> {
    for key in &block.keys {
        if let StateKey::Texture(stage) = *key
            && let Some(texture) = block.state.textures[stage]
        {
            draw.release(texture)?;
        }
    }
    Ok(())
}

impl Direct3d {
    fn set_target(
        &mut self,
        draw: &mut DirectDraw,
        device: Handle,
        target: SurfaceHandle,
    ) -> Result<()> {
        let device = self.device_mut(device)?;
        if device.target == target {
            return Ok(());
        }
        let surface = check_target(draw, target)?;
        if surface.owner != device.owner {
            return Err(Direct3dError::INVALID_DEVICE);
        }
        let current = draw.describe_surface(device.target)?;
        let desc = surface.texture.desc();
        let mut viewport = device.state.viewport;
        if device.current_viewport.is_none()
            && viewport == Viewport::full(current.width, current.height)
        {
            viewport = Viewport::full(desc.width, desc.height);
        }
        check_viewport_values(viewport, desc.width, desc.height)?;
        draw.retain(target)?;
        let old = std::mem::replace(&mut device.target, target);
        device.state.viewport = viewport;
        draw.release(old)?;
        Ok(())
    }

    fn set_render(
        &mut self,
        draw: &mut DirectDraw,
        handle: Handle,
        state: u32,
        value: u32,
    ) -> Result<()> {
        let device = self.device_mut(handle)?;
        if state == 1 {
            let texture = if value == 0 {
                None
            } else {
                Some(
                    *device
                        .texture_handles
                        .get(&value)
                        .ok_or(Direct3dError::WRONG_TEXTURE_FORMAT)?,
                )
            };
            set_texture(draw, device, 0, texture)?;
        }
        let changed = device.write_state().set_render(state, value)?;
        device.changed(changed);
        Ok(())
    }

    fn set_light_state(&mut self, handle: Handle, state: u32, value: u32) -> Result<()> {
        let device = object_mut(&mut self.devices, handle)?;
        let changed = if let Some(capture) = &mut device.capture {
            light_state(
                &self.materials,
                &device.material_handles,
                &mut capture.state,
                state,
                value,
            )?
        } else {
            let changed = light_state(
                &self.materials,
                &device.material_handles,
                &mut device.state,
                state,
                value,
            )?;
            device.light_states[state as usize] = value;
            changed
        };
        device.changed(changed);
        Ok(())
    }

    fn viewport_set(&mut self, draw: &DirectDraw, viewport: Handle, value: Viewport) -> Result<()> {
        value.validate()?;
        let object = object_mut(&mut self.viewports, viewport)?;
        if let Some(owner) = object.device {
            let device = object_mut(&mut self.devices, owner)?;
            if device.current_viewport == Some(viewport) {
                let extent = check_target(draw, device.target)?.texture.desc();
                check_viewport_values(value, extent.width, extent.height)?;
                device.state.viewport = value;
                device.changed([StateKey::Viewport]);
            }
        }
        object.value = Some(value);
        Ok(())
    }

    fn add_viewport(&mut self, device: Handle, viewport: Handle) -> Result<()> {
        self.device(device)?;
        if object(&self.viewports, viewport)?.device.is_some() {
            return Err(Direct3dError::INVALID_VIEWPORT);
        }
        retain(&mut self.viewports, viewport)?;
        object_mut(&mut self.viewports, viewport)?.device = Some(device);
        self.device_mut(device)?.viewports.push(viewport);
        Ok(())
    }

    fn delete_viewport(
        &mut self,
        draw: &mut DirectDraw,
        device: Handle,
        viewport: Handle,
    ) -> Result<()> {
        let state = self.device_mut(device)?;
        let index = state
            .viewports
            .iter()
            .position(|&entry| entry == viewport)
            .ok_or(Direct3dError::INVALID_VIEWPORT)?;
        state.viewports.remove(index);
        if state.current_viewport == Some(viewport) {
            state.current_viewport = None;
        }
        object_mut(&mut self.viewports, viewport)?.device = None;
        self.release(viewport, draw)?;
        Ok(())
    }

    fn select_viewport(
        &mut self,
        draw: &DirectDraw,
        device: Handle,
        viewport: Handle,
    ) -> Result<()> {
        let value = self
            .bound_viewport(device, viewport)?
            .value
            .ok_or(Direct3dError::VIEWPORT_NOT_SET)?;
        let device = self.device_mut(device)?;
        let extent = check_target(draw, device.target)?.texture.desc();
        check_viewport_values(value, extent.width, extent.height)?;
        device.state.viewport = value;
        device.current_viewport = Some(viewport);
        device.changed([StateKey::Viewport]);
        Ok(())
    }

    fn bound_viewport(&self, device: Handle, viewport: Handle) -> Result<&ViewportObject> {
        let view = object(&self.viewports, viewport)?;
        if view.device != Some(device) {
            return Err(Direct3dError::INVALID_VIEWPORT);
        }
        Ok(view)
    }

    fn state_with_viewport(&self, device: Handle, viewport: Option<Handle>) -> Result<State> {
        let mut state = self.device(device)?.state.clone();
        if let Some(viewport) = viewport {
            state.viewport = self
                .bound_viewport(device, viewport)?
                .value
                .ok_or(Direct3dError::VIEWPORT_NOT_SET)?;
        }
        Ok(state)
    }

    fn target(
        &self,
        draw: &DirectDraw,
        device: Handle,
        override_viewport: Option<Handle>,
    ) -> Result<SurfaceForDraw> {
        let info = self.device(device)?;
        let mut target = check_target(draw, info.target)?;
        if let Some(viewport) = override_viewport.or(info.current_viewport)
            && let Some(depth) = self.bound_viewport(device, viewport)?.depth
        {
            let depth = draw.surface_for_draw(depth)?;
            let depth_desc = depth.texture.desc();
            if !depth_desc.format.is_depth() || depth.owner != target.owner {
                return Err(Direct3dError::INVALID_VIEWPORT);
            }
            target.depth = Some(depth.texture);
        }
        if let Some(depth) = &target.depth {
            let depth_size = depth.desc();
            let color_size = target.texture.desc();
            if depth_size.width != color_size.width || depth_size.height != color_size.height {
                return Err(Direct3dError::INVALID_VIEWPORT);
            }
        }
        Ok(target)
    }

    fn lights(
        &self,
        device: Handle,
        viewport: Option<Handle>,
        state: &State,
    ) -> Result<Vec<Light>> {
        let mut lights = active_lights(state);
        if let Some(viewport) = viewport.or(self.device(device)?.current_viewport) {
            let view = self.bound_viewport(device, viewport)?;
            for &light in &view.lights {
                lights.push(object(&self.lights, light)?.value);
            }
        }
        if lights.len() > 8 {
            return Err(Direct3dError::INVALID_PARAMETERS);
        }
        Ok(lights)
    }

    fn attach_light(&mut self, viewport: Handle, light: Handle) -> Result<()> {
        if object(&self.lights, light)?.viewport.is_some() {
            return Err(Direct3dError::LIGHT_HAS_VIEWPORT);
        }
        let view = object_mut(&mut self.viewports, viewport)?;
        if view.lights.len() >= 8 {
            return Err(Direct3dError::INVALID_PARAMETERS);
        }
        retain(&mut self.lights, light)?;
        object_mut(&mut self.lights, light)?.viewport = Some(viewport);
        view.lights.push(light);
        Ok(())
    }

    fn detach_light(&mut self, viewport: Handle, light: Handle) -> Result<()> {
        let view = object_mut(&mut self.viewports, viewport)?;
        let index = view
            .lights
            .iter()
            .position(|&entry| entry == light)
            .ok_or(Direct3dError::LIGHT_NOT_IN_VIEWPORT)?;
        view.lights.remove(index);
        object_mut(&mut self.lights, light)?.viewport = None;
        release(&mut self.lights, light)?;
        Ok(())
    }

    fn draw(
        &mut self,
        graphics: &mut Graphics,
        draw: &DirectDraw,
        handle: Handle,
        primitive: u32,
        vertices: &[InputVertex],
        indices: Option<&[u16]>,
    ) -> Result<()> {
        let device = self.device(handle)?;
        if device.immediate.is_some() {
            return Err(Direct3dError::IN_BEGIN);
        }
        let target = self.target(draw, handle, None)?;
        let lights = self.lights(handle, None, &device.state)?;
        let PreparedDraw {
            command,
            statistics,
            clip_status,
        } = prepare(
            &device.state,
            &lights,
            target,
            draw,
            DrawInput {
                primitive,
                vertices,
                indices,
            },
            device.clip_status,
        )?;
        if let Some(command) = command {
            graphics.record(Command::Draw(command));
        }
        let device = self.device_mut(handle)?;
        device.stats.add(statistics);
        device.clip_status = clip_status;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn transform_vertices(
        &self,
        draw: &DirectDraw,
        device: Handle,
        viewport: Option<Handle>,
        vertices: &[InputVertex],
        light: bool,
        destination_format: u32,
    ) -> Result<Vec<u8>> {
        let mut state = self.state_with_viewport(device, viewport)?;
        self.refresh_material(device, &mut state)?;
        let extent = self.target(draw, device, viewport)?.texture.desc();
        check_viewport(&state, extent.width, extent.height)?;
        let lights = self.lights(device, viewport, &state)?;
        let mut transform = transform_for(&state, &lights, extent.width, extent.height);
        transform.lighting = light;
        let format = VertexFormat::new(destination_format)?;
        let mut bytes = Vec::with_capacity(vertices.len() * format.size());
        for &input in vertices {
            let result = transform.process(input)?;
            let mut transformed = result.transformed()?;
            if destination_format == FVF_LVERTEX {
                transformed.position = input.position;
                transformed.transformed = false;
            }
            format.encode(&transformed, &mut bytes);
        }
        Ok(bytes)
    }

    fn refresh_material(&self, device: Handle, state: &mut State) -> Result<()> {
        let device = self.device(device)?;
        if let Some(&handle) = device.material_handles.get(&device.light_states[1]) {
            state.material = *object(&self.materials, handle)?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn process_vertex_buffer(
        &mut self,
        draw: &DirectDraw,
        device: Handle,
        target: Handle,
        target_start: usize,
        vertices: &[InputVertex],
        flags: u32,
    ) -> Result<()> {
        if flags & !0x40d != 0 || flags & 1 == 0 {
            return Err(Direct3dError::INVALID_PARAMETERS);
        }
        let info = object(&self.vertex_buffers, target)?;
        if info.locked {
            return Err(Direct3dError::VERTEX_BUFFER_LOCKED);
        }
        if target_start
            .checked_add(vertices.len())
            .is_none_or(|end| end > info.desc.count)
            || info.desc.fvf & 0x0e != 4
        {
            return Err(Direct3dError::INVALID_VERTEX);
        }
        let destination_format = info.desc.fvf;
        let bytes = self.transform_vertices(
            draw,
            device,
            None,
            vertices,
            flags & 0x400 != 0,
            destination_format,
        )?;
        let size = VertexFormat::new(destination_format)?.size();
        let start = target_start * size;
        let info = object_mut(&mut self.vertex_buffers, target)?;
        info.bytes[start..start + bytes.len()].copy_from_slice(&bytes);
        info.decoded = None;
        Ok(())
    }
}

fn check_viewport_values(viewport: Viewport, width: u32, height: u32) -> Result<()> {
    viewport.validate()?;
    if viewport.x + viewport.width > width || viewport.y + viewport.height > height {
        Err(Direct3dError::INVALID_PARAMETERS)
    } else {
        Ok(())
    }
}

fn next_object(objects: &[Handle], previous: Option<Handle>, last: bool) -> Result<Option<Handle>> {
    if let Some(previous) = previous {
        let index = objects
            .iter()
            .position(|&entry| entry == previous)
            .ok_or(Direct3dError::INVALID_PARAMETERS)?;
        return Ok(objects.get(index + 1).copied());
    }
    Ok(if last {
        objects.last().copied()
    } else {
        objects.first().copied()
    })
}

fn set_texture(
    draw: &mut DirectDraw,
    device: &mut Device,
    stage: usize,
    texture: Option<SurfaceHandle>,
) -> Result<()> {
    let owner = device.owner;
    let current = device
        .write_state()
        .textures
        .get_mut(stage)
        .ok_or(Direct3dError::INVALID_PARAMETERS)?;
    if *current == texture {
        device.changed([StateKey::Texture(stage)]);
        return Ok(());
    }
    if let Some(texture) = texture {
        check_texture(draw, owner, texture)?;
        draw.retain(texture)?;
    }
    if let Some(old) = std::mem::replace(current, texture) {
        draw.release(old)?;
    }
    device.changed([StateKey::Texture(stage)]);
    Ok(())
}

fn set_transform(
    device: &mut Device,
    state: u32,
    matrix: Matrix,
    multiply_current: bool,
) -> Result<()> {
    device
        .write_state()
        .set_matrix(state, matrix, multiply_current)?;
    if device.capture.is_none() && (1..=3).contains(&state) {
        device.matrix_bindings[state as usize - 1] = None;
    }
    device.changed([StateKey::Transform(state)]);
    Ok(())
}

fn set_matrix(device: &mut Device, handle: u32, matrix: Matrix) -> Result<()> {
    if !matrix.into_iter().flatten().all(f32::is_finite) {
        return Err(Direct3dError::INVALID_MATRIX);
    }
    *device
        .matrices
        .get_mut(&handle)
        .ok_or(Direct3dError::INVALID_MATRIX)? = matrix;
    let mut changed = Vec::new();
    for (index, binding) in device.matrix_bindings.into_iter().enumerate() {
        if binding == Some(handle) {
            let state = index as u32 + 1;
            device.state.set_matrix(state, matrix, false)?;
            changed.push(StateKey::Transform(state));
        }
    }
    device.changed(changed);
    Ok(())
}

fn light_state(
    materials: &Arena<Owned<Material>>,
    material_handles: &BTreeMap<u32, Handle>,
    target: &mut State,
    state: u32,
    value: u32,
) -> Result<Vec<StateKey>> {
    let changed = match state {
        1 => {
            target.material = if value == 0 {
                Material::default()
            } else {
                *object(
                    materials,
                    *material_handles
                        .get(&value)
                        .ok_or(Direct3dError::INVALID_PARAMETERS)?,
                )?
            };
            vec![StateKey::Material]
        }
        2 => target.set_render(139, value)?,
        3 if value == 2 => Vec::new(),
        4 => target.set_render(140, value)?,
        5..=7 => target.set_render(state + 31, value)?,
        8 => target.set_render(141, value)?,
        _ => return Err(Direct3dError::INVALID_PARAMETERS),
    };
    Ok(changed)
}

fn clear(
    surface: SurfaceForDraw,
    rectangles: Vec<Rect>,
    color: Option<u32>,
    depth: Option<f32>,
    stencil: Option<u32>,
    viewport: Rect,
) -> Result<Clear> {
    let shape = surface.texture.desc();
    let target_bounds = Rect {
        left: 0,
        top: 0,
        right: shape.width as i32,
        bottom: shape.height as i32,
    };
    let viewport = target_bounds
        .intersect(viewport)
        .ok_or(Direct3dError::INVALID_VIEWPORT)?;
    if color.is_none() && depth.is_none() && stencil.is_none()
        || depth.is_some_and(|d| !(0.0..=1.0).contains(&d))
        || stencil.is_some_and(|s| s > 255)
        || rectangles
            .iter()
            .any(|r| r.right < r.left || r.bottom < r.top)
    {
        return Err(Direct3dError::INVALID_PARAMETERS);
    }
    if depth.is_some() && surface.depth.is_none() {
        return Err(Direct3dError::DEPTH_MISSING);
    }
    if stencil.is_some()
        && surface
            .depth
            .as_ref()
            .is_none_or(|d| d.desc().format != PixelFormat::Depth24Stencil8)
    {
        return Err(Direct3dError::STENCIL_MISSING);
    }
    let rects = if rectangles.is_empty() {
        vec![viewport]
    } else {
        rectangles
            .into_iter()
            .filter_map(|r| viewport.intersect(r))
            .collect()
    };
    Ok(Clear {
        target: color.map(|_| surface.texture),
        depth: surface.depth,
        rects,
        color,
        depth_value: depth,
        stencil_value: stencil,
    })
}

fn texture_load(
    draw: &DirectDraw,
    owner: SurfaceHandle,
    source: SurfaceHandle,
    target: SurfaceHandle,
    source_rect: Option<Rect>,
    destination: Option<[i32; 2]>,
) -> Result<Vec<Command>> {
    let source_view = check_texture(draw, owner, source)?;
    let target_view = check_texture(draw, owner, target)?;
    let (_, mut sources) = draw.texture_mip_chain(source)?;
    let (_, mut targets) = draw.texture_mip_chain(target)?;
    if sources.is_empty() {
        sources.push(source_view.texture);
    }
    if targets.is_empty() {
        targets.push(target_view.texture);
    }
    let target_size = targets[0].desc();
    let offset = sources.iter().position(|level| {
        let desc = level.desc();
        desc.width == target_size.width && desc.height == target_size.height
    });
    let offset = if source_rect.is_none() && destination.is_none() {
        offset.unwrap_or(0)
    } else {
        0
    };
    if sources.len() - offset < targets.len() {
        return Err(Direct3dError::TEXTURE_LOAD_FAILED);
    }
    let [dx, dy] = destination.unwrap_or([0, 0]);
    let mut records = Vec::with_capacity(targets.len());
    for (mip, (src, dst)) in sources.into_iter().skip(offset).zip(targets).enumerate() {
        let source_size = src.desc();
        let target_size = dst.desc();
        if source_size.format != target_size.format {
            return Err(Direct3dError::WRONG_TEXTURE_FORMAT);
        }
        let divisor = 1_i32
            .checked_shl(mip as u32)
            .ok_or(Direct3dError::TEXTURE_LOAD_FAILED)?;
        let source_rect = source_rect.map_or_else(
            || source_size.rect(),
            |rect| Rect {
                left: rect.left.div_euclid(divisor),
                top: rect.top.div_euclid(divisor),
                right: div_ceil(rect.right, divisor),
                bottom: div_ceil(rect.bottom, divisor),
            },
        );
        if !source_size.rect().contains(source_rect) {
            return Err(Direct3dError::TEXTURE_LOAD_FAILED);
        }
        let x = dx.div_euclid(divisor);
        let y = dy.div_euclid(divisor);
        let right = x
            .checked_add(source_rect.width() as i32)
            .ok_or(Direct3dError::TEXTURE_LOAD_FAILED)?;
        let bottom = y
            .checked_add(source_rect.height() as i32)
            .ok_or(Direct3dError::TEXTURE_LOAD_FAILED)?;
        let target_rect = Rect {
            left: x,
            top: y,
            right,
            bottom,
        };
        if !target_size.rect().contains(target_rect) {
            return Err(Direct3dError::TEXTURE_LOAD_FAILED);
        }
        records.push(Command::Blit(Blit {
            source: Some(src),
            target: dst,
            source_rect,
            target_rect,
            clips: vec![target_rect],
            source_palette: source_view.palette.clone(),
            target_palette: target_view.palette.clone(),
            source_key: None,
            target_key: None,
            fill: None,
            rop: 0xcc,
            mirror_x: false,
            mirror_y: false,
        }));
    }
    Ok(records)
}

fn div_ceil(value: i32, divisor: i32) -> i32 {
    value.div_euclid(divisor) + i32::from(value.rem_euclid(divisor) != 0)
}

fn retain_state_textures(
    draw: &mut DirectDraw,
    keys: &BTreeSet<StateKey>,
    state: &State,
) -> Result<()> {
    let mut retained = Vec::new();
    for &key in keys {
        if let StateKey::Texture(stage) = key
            && let Some(texture) = state.textures[stage]
        {
            if let Err(error) = draw.retain(texture) {
                for held in retained {
                    draw.release(held)?;
                }
                return Err(error.into());
            }
            retained.push(texture);
        }
    }
    Ok(())
}

fn insert_block(
    draw: &mut DirectDraw,
    device: &mut Device,
    keys: BTreeSet<StateKey>,
) -> Result<u32> {
    let handle = local_handle()?;
    retain_state_textures(draw, &keys, &device.state)?;
    device.state_blocks.insert(
        handle,
        StateBlock {
            state: device.state.clone(),
            keys,
        },
    );
    Ok(handle)
}

fn capture_block(draw: &mut DirectDraw, device: &mut Device, handle: u32) -> Result<()> {
    let current = device
        .state_blocks
        .get_mut(&handle)
        .ok_or(Direct3dError::INVALID_STATE_BLOCK)?;
    retain_state_textures(draw, &current.keys, &device.state)?;
    let previous = std::mem::replace(&mut current.state, device.state.clone());
    for &key in &current.keys {
        if let StateKey::Texture(stage) = key
            && let Some(texture) = previous.textures[stage]
        {
            draw.release(texture)?;
        }
    }
    Ok(())
}

fn apply_block(draw: &mut DirectDraw, device: &mut Device, handle: u32) -> Result<()> {
    if device.capture.is_some() {
        return Err(Direct3dError::IN_STATE_BLOCK);
    }
    let block = device
        .state_blocks
        .get(&handle)
        .ok_or(Direct3dError::INVALID_STATE_BLOCK)?;
    retain_state_textures(draw, &block.keys, &block.state)?;
    let keys = block.keys.clone();
    for &key in &keys {
        if let StateKey::Texture(stage) = key
            && let Some(texture) = device.state.textures[stage]
        {
            draw.release(texture)?;
        }
        if let StateKey::Transform(state @ 1..=3) = key {
            device.matrix_bindings[state as usize - 1] = None;
        }
        device.state.copy_state(&block.state, key);
    }
    device.changed(keys);
    Ok(())
}
