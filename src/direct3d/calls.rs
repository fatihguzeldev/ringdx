use super::*;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Direct3dRequest {
    EnumDevices,
    FindDevice {
        class: DeviceClass,
    },
    CreateDevice {
        target: SurfaceHandle,
        #[serde(default)]
        version: Version,
        #[serde(default)]
        class: DeviceClass,
    },
    QueryDevice {
        device: Handle,
        version: Version,
    },
    Retain {
        handle: Handle,
    },
    Release {
        handle: Handle,
    },
    GetDirect3d {
        device: Handle,
        version: Version,
    },
    GetCaps {
        device: Handle,
    },
    EnumTextureFormats {
        device: Handle,
    },
    EnumZBufferFormats {
        class: DeviceClass,
    },
    SetRenderTarget {
        device: Handle,
        target: SurfaceHandle,
    },
    GetRenderTarget {
        device: Handle,
        #[serde(default)]
        version: Version,
    },
    BeginScene {
        device: Handle,
    },
    EndScene {
        device: Handle,
    },
    GetStats {
        device: Handle,
    },
    SetRenderState {
        device: Handle,
        state: u32,
        value: u32,
    },
    GetRenderState {
        device: Handle,
        state: u32,
    },
    SetTextureStageState {
        device: Handle,
        stage: usize,
        state: u32,
        value: u32,
    },
    GetTextureStageState {
        device: Handle,
        stage: usize,
        state: u32,
    },
    SetTexture {
        device: Handle,
        stage: usize,
        texture: Option<SurfaceHandle>,
    },
    GetTexture {
        device: Handle,
        stage: usize,
    },
    GetTextureHandle {
        device: Handle,
        texture: SurfaceHandle,
    },
    SwapTextureHandles {
        device: Handle,
        a: u32,
        b: u32,
    },
    SetLightState {
        device: Handle,
        state: u32,
        value: u32,
    },
    GetLightState {
        device: Handle,
        state: u32,
    },
    SetTransform {
        device: Handle,
        state: u32,
        matrix: Matrix,
    },
    MultiplyTransform {
        device: Handle,
        state: u32,
        matrix: Matrix,
    },
    GetTransform {
        device: Handle,
        state: u32,
    },
    CreateMatrix {
        device: Handle,
    },
    SetMatrix {
        device: Handle,
        handle: u32,
        matrix: Matrix,
    },
    GetMatrix {
        device: Handle,
        handle: u32,
    },
    DeleteMatrix {
        device: Handle,
        handle: u32,
    },
    SetViewport {
        device: Handle,
        viewport: Viewport,
    },
    GetViewport {
        device: Handle,
    },
    CreateViewport {
        viewport: Option<Viewport>,
    },
    SetViewportObject {
        viewport: Handle,
        value: Viewport,
    },
    GetViewportObject {
        viewport: Handle,
    },
    AddViewport {
        device: Handle,
        viewport: Handle,
    },
    DeleteViewport {
        device: Handle,
        viewport: Handle,
    },
    NextViewport {
        device: Handle,
        previous: Option<Handle>,
        #[serde(default)]
        last: bool,
    },
    SetCurrentViewport {
        device: Handle,
        viewport: Handle,
    },
    GetCurrentViewport {
        device: Handle,
    },
    SetBackground {
        viewport: Handle,
        material: Option<u32>,
    },
    SetBackgroundDepth {
        viewport: Handle,
        depth: Option<SurfaceHandle>,
    },
    GetBackground {
        viewport: Handle,
    },
    GetBackgroundDepth {
        viewport: Handle,
    },
    SetMaterial {
        device: Handle,
        material: Material,
    },
    GetMaterial {
        device: Handle,
    },
    CreateMaterial {
        #[serde(default)]
        material: Material,
    },
    SetMaterialObject {
        material: Handle,
        value: Material,
    },
    GetMaterialObject {
        material: Handle,
    },
    GetMaterialHandle {
        device: Handle,
        material: Handle,
    },
    SetLight {
        device: Handle,
        index: u32,
        light: Light,
    },
    GetLight {
        device: Handle,
        index: u32,
    },
    LightEnable {
        device: Handle,
        index: u32,
        enabled: bool,
    },
    GetLightEnable {
        device: Handle,
        index: u32,
    },
    CreateLight {
        #[serde(default)]
        light: Light,
    },
    SetLightObject {
        light: Handle,
        value: Light,
    },
    GetLightObject {
        light: Handle,
    },
    AddLight {
        viewport: Handle,
        light: Handle,
    },
    DeleteLight {
        viewport: Handle,
        light: Handle,
    },
    NextLight {
        viewport: Handle,
        previous: Option<Handle>,
        #[serde(default)]
        last: bool,
    },
    SetClipPlane {
        device: Handle,
        index: u32,
        equation: [f32; 4],
    },
    GetClipPlane {
        device: Handle,
        index: u32,
    },
    SetClipStatus {
        device: Handle,
        status: ClipStatus,
    },
    GetClipStatus {
        device: Handle,
    },
    ComputeSphereVisibility {
        device: Handle,
        spheres: Vec<Sphere>,
    },
    DrawPrimitive {
        device: Handle,
        primitive: u32,
        fvf: u32,
        #[serde(with = "serde_bytes")]
        vertices: Vec<u8>,
        count: usize,
        #[serde(default)]
        stride: Option<usize>,
        #[serde(default)]
        indices: Option<Vec<u16>>,
    },
    DrawPrimitiveStrided {
        device: Handle,
        primitive: u32,
        fvf: u32,
        streams: StridedVertices,
        count: usize,
        #[serde(default)]
        indices: Option<Vec<u16>>,
    },
    Begin {
        device: Handle,
        primitive: u32,
        vertex_type: u32,
        #[serde(default, with = "optional_bytes")]
        indexed_vertices: Option<Vec<u8>>,
    },
    Vertex {
        device: Handle,
        #[serde(with = "serde_bytes")]
        bytes: Vec<u8>,
    },
    Index {
        device: Handle,
        index: u16,
    },
    End {
        device: Handle,
    },
    Clear {
        device: Handle,
        #[serde(default)]
        rectangles: Vec<Rect>,
        color: Option<u32>,
        depth: Option<f32>,
        stencil: Option<u32>,
    },
    ClearViewport {
        device: Handle,
        viewport: Handle,
        #[serde(default)]
        rectangles: Vec<Rect>,
        color: Option<u32>,
        depth: Option<f32>,
        stencil: Option<u32>,
    },
    Load {
        device: Handle,
        source: SurfaceHandle,
        target: SurfaceHandle,
        source_rect: Option<Rect>,
        destination: Option<[i32; 2]>,
    },
    Preload {
        device: Handle,
        texture: SurfaceHandle,
    },
    EvictManagedTextures {
        device: Handle,
    },
    ValidateDevice {
        device: Handle,
    },
    CreateVertexBuffer {
        fvf: u32,
        count: usize,
        #[serde(default)]
        caps: u32,
    },
    LockVertexBuffer {
        buffer: Handle,
        #[serde(default)]
        discard: bool,
    },
    UnlockVertexBuffer {
        buffer: Handle,
        #[serde(with = "serde_bytes")]
        bytes: Vec<u8>,
    },
    GetVertexBufferDesc {
        buffer: Handle,
    },
    OptimizeVertexBuffer {
        buffer: Handle,
    },
    DrawVertexBuffer {
        device: Handle,
        buffer: Handle,
        primitive: u32,
        start: usize,
        count: usize,
        #[serde(default)]
        indices: Option<Vec<u16>>,
    },
    ProcessVertexBuffer {
        device: Handle,
        source: Handle,
        target: Handle,
        source_start: usize,
        target_start: usize,
        count: usize,
        flags: u32,
    },
    ProcessVertexBufferStrided {
        device: Handle,
        fvf: u32,
        streams: StridedVertices,
        target: Handle,
        target_start: usize,
        count: usize,
        flags: u32,
    },
    TransformVertices {
        device: Handle,
        viewport: Option<Handle>,
        fvf: u32,
        #[serde(with = "serde_bytes")]
        bytes: Vec<u8>,
        count: usize,
        #[serde(default)]
        light: bool,
    },
    LightElements {
        device: Handle,
        viewport: Option<Handle>,
        #[serde(with = "serde_bytes")]
        vertices: Vec<u8>,
        count: usize,
    },
    CreateExecuteBuffer {
        byte_length: usize,
    },
    LockExecuteBuffer {
        buffer: Handle,
    },
    UnlockExecuteBuffer {
        buffer: Handle,
        #[serde(with = "serde_bytes")]
        bytes: Vec<u8>,
    },
    SetExecuteData {
        buffer: Handle,
        data: ExecuteData,
    },
    GetExecuteData {
        buffer: Handle,
    },
    ValidateExecuteBuffer {
        buffer: Handle,
    },
    OptimizeExecuteBuffer {
        buffer: Handle,
    },
    Execute {
        device: Handle,
        buffer: Handle,
        viewport: Option<Handle>,
    },
    Pick {
        device: Handle,
        buffer: Handle,
        viewport: Option<Handle>,
        rectangle: Rect,
    },
    GetPickRecords {
        device: Handle,
        max_count: Option<usize>,
    },
    BeginStateBlock {
        device: Handle,
    },
    EndStateBlock {
        device: Handle,
    },
    CreateStateBlock {
        device: Handle,
        block_kind: StateBlockKind,
    },
    ApplyStateBlock {
        device: Handle,
        block: u32,
    },
    CaptureStateBlock {
        device: Handle,
        block: u32,
    },
    DeleteStateBlock {
        device: Handle,
        block: u32,
    },
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum Direct3dResponse {
    None,
    Handle(Handle),
    OptionalHandle(Option<Handle>),
    Surface(Option<SurfaceHandle>),
    SurfaceView(directdraw::View),
    Device(DeviceView),
    Caps(DeviceCaps),
    Devices(Vec<DeviceCaps>),
    Formats(Vec<PixelFormat>),
    Number(u32),
    Numbers(Vec<u32>),
    Bool(bool),
    Viewport(Viewport),
    Matrix(Matrix),
    Material(Material),
    Light(Light),
    Plane([f32; 4]),
    ClipStatus(ClipStatus),
    Statistics(Statistics),
    Bytes(#[serde(with = "serde_bytes")] Vec<u8>),
    VertexBufferDesc(VertexBufferDesc),
    ExecuteData(ExecuteData),
    ExecuteValidation(Option<ExecuteFault>),
    PickRecords(Vec<PickRecord>),
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct VertexBufferDesc {
    pub fvf: u32,
    pub count: usize,
    pub caps: u32,
}

impl Direct3d {
    pub fn call(
        &mut self,
        request: Direct3dRequest,
        graphics: &mut Graphics,
        draw: &mut DirectDraw,
    ) -> Result<Direct3dResponse> {
        use Direct3dRequest as Q;
        use Direct3dResponse as A;
        let response = match request {
            Q::EnumDevices => A::Devices(
                [DeviceClass::Rgb, DeviceClass::Hal]
                    .map(|class| caps(graphics, class))
                    .into(),
            ),
            Q::FindDevice { class } => A::Caps(caps(graphics, class)),
            Q::CreateDevice {
                target,
                version,
                class,
            } => A::Device(DeviceView {
                handle: self.create_device(draw, target, class)?,
                version,
            }),
            Q::QueryDevice { device, version } => {
                self.device(device)?;
                self.retain(device)?;
                A::Device(DeviceView {
                    handle: device,
                    version,
                })
            }
            Q::Retain { handle } => A::Number(self.retain(handle)?),
            Q::Release { handle } => A::Number(self.release(handle, draw)?),
            Q::GetDirect3d { device, version } => A::SurfaceView(draw.query_interface(
                self.device(device)?.owner,
                DrawInterface::Direct3D(version.factory()),
            )?),
            Q::GetCaps { device } => A::Caps(caps(graphics, self.device(device)?.class)),
            Q::EnumTextureFormats { device } => {
                self.device(device)?;
                A::Formats(vec![
                    PixelFormat::Indexed8,
                    PixelFormat::Rgb555,
                    PixelFormat::Rgb565,
                    PixelFormat::Argb1555,
                    PixelFormat::Argb4444,
                    PixelFormat::Xrgb8888,
                    PixelFormat::Argb8888,
                ])
            }
            Q::EnumZBufferFormats { .. } => A::Formats(vec![
                PixelFormat::Depth16,
                PixelFormat::Depth24Stencil8,
                PixelFormat::Depth32,
            ]),
            Q::SetRenderTarget { device, target } => {
                self.set_target(draw, device, target)?;
                A::None
            }
            Q::GetRenderTarget { device, version } => A::SurfaceView(draw.query_interface(
                self.device(device)?.target,
                DrawInterface::Surface(version.surface()),
            )?),
            Q::BeginScene { device } => {
                let device = self.device_mut(device)?;
                if device.scene {
                    return Err(Direct3dError::IN_SCENE);
                }
                device.scene = true;
                A::None
            }
            Q::EndScene { device } => {
                let device = self.device_mut(device)?;
                if !device.scene {
                    return Err(Direct3dError::NOT_IN_SCENE);
                }
                if device.immediate.is_some() {
                    return Err(Direct3dError::IN_BEGIN);
                }
                device.scene = false;
                A::None
            }
            Q::GetStats { device } => A::Statistics(self.device(device)?.stats),
            Q::SetRenderState {
                device,
                state,
                value,
            } => {
                self.set_render(draw, device, state, value)?;
                A::None
            }
            Q::GetRenderState { device, state } => {
                A::Number(self.device(device)?.state.render(state)?)
            }
            Q::SetTextureStageState {
                device,
                stage,
                state,
                value,
            } => {
                let device = self.device_mut(device)?;
                let keys = device.write_state().set_stage(stage, state, value)?;
                device.changed(keys);
                A::None
            }
            Q::GetTextureStageState {
                device,
                stage,
                state,
            } => A::Number(self.device(device)?.state.stage(stage, state)?),
            Q::SetTexture {
                device,
                stage,
                texture,
            } => {
                set_texture(draw, self.device_mut(device)?, stage, texture)?;
                A::None
            }
            Q::GetTexture { device, stage } => retained_surface(
                draw,
                self.device(device)?
                    .state
                    .textures
                    .get(stage)
                    .copied()
                    .ok_or(Direct3dError::INVALID_PARAMETERS)?,
            )?,
            Q::GetTextureHandle { device, texture } => {
                let device = self.device_mut(device)?;
                check_texture(draw, device.owner, texture)?;
                let existing = device
                    .texture_handles
                    .iter()
                    .find_map(|(&key, &surface)| (surface == texture).then_some(key));
                let handle = if let Some(existing) = existing {
                    existing
                } else {
                    let handle = local_handle()?;
                    draw.retain(texture)?;
                    device.texture_handles.insert(handle, texture);
                    handle
                };
                A::Number(handle)
            }
            Q::SwapTextureHandles { device, a, b } => {
                let device = self.device_mut(device)?;
                let &first = device
                    .texture_handles
                    .get(&a)
                    .ok_or(Direct3dError::TEXTURE_SWAP_FAILED)?;
                let &second = device
                    .texture_handles
                    .get(&b)
                    .ok_or(Direct3dError::TEXTURE_SWAP_FAILED)?;
                let active = device.state.get(1);
                if active == a || active == b {
                    set_texture(
                        draw,
                        device,
                        0,
                        Some(if active == a { second } else { first }),
                    )?;
                }
                device.texture_handles.insert(a, second);
                device.texture_handles.insert(b, first);
                A::None
            }
            Q::SetLightState {
                device,
                state,
                value,
            } => {
                self.set_light_state(device, state, value)?;
                A::None
            }
            Q::GetLightState { device, state } => {
                let device = self.device(device)?;
                if !(1..=8).contains(&state) {
                    return Err(Direct3dError::INVALID_PARAMETERS);
                }
                A::Number(device.light_states[state as usize])
            }
            Q::SetTransform {
                device,
                state,
                matrix,
            } => {
                set_transform(self.device_mut(device)?, state, matrix, false)?;
                A::None
            }
            Q::MultiplyTransform {
                device,
                state,
                matrix,
            } => {
                set_transform(self.device_mut(device)?, state, matrix, true)?;
                A::None
            }
            Q::GetTransform { device, state } => {
                A::Matrix(self.device(device)?.state.matrix(state)?)
            }
            Q::CreateMatrix { device } => {
                let device = self.device_mut(device)?;
                let handle = local_handle()?;
                device.matrices.insert(handle, IDENTITY);
                A::Number(handle)
            }
            Q::SetMatrix {
                device,
                handle,
                matrix,
            } => {
                let device = self.device_mut(device)?;
                set_matrix(device, handle, matrix)?;
                A::None
            }
            Q::GetMatrix { device, handle } => A::Matrix(
                *self
                    .device(device)?
                    .matrices
                    .get(&handle)
                    .ok_or(Direct3dError::INVALID_MATRIX)?,
            ),
            Q::DeleteMatrix { device, handle } => {
                let device = self.device_mut(device)?;
                if device.matrix_bindings.contains(&Some(handle))
                    || device.matrices.remove(&handle).is_none()
                {
                    return Err(Direct3dError::INVALID_MATRIX);
                }
                A::None
            }
            Q::SetViewport { device, viewport } => {
                let device = self.device_mut(device)?;
                let extent = check_target(draw, device.target)?.texture.desc();
                check_viewport_values(viewport, extent.width, extent.height)?;
                device.write_state().viewport = viewport;
                device.changed([StateKey::Viewport]);
                A::None
            }
            Q::GetViewport { device } => A::Viewport(self.device(device)?.state.viewport),
            Q::CreateViewport { viewport } => {
                if let Some(value) = viewport {
                    value.validate()?;
                }
                A::Handle(add_object(
                    &mut self.viewports,
                    ViewportObject {
                        value: viewport,
                        lights: Vec::new(),
                        device: None,
                        background: None,
                        depth: None,
                    },
                ))
            }
            Q::SetViewportObject { viewport, value } => {
                self.viewport_set(draw, viewport, value)?;
                A::None
            }
            Q::GetViewportObject { viewport } => A::Viewport(
                object(&self.viewports, viewport)?
                    .value
                    .ok_or(Direct3dError::VIEWPORT_NOT_SET)?,
            ),
            Q::AddViewport { device, viewport } => {
                self.add_viewport(device, viewport)?;
                A::None
            }
            Q::DeleteViewport { device, viewport } => {
                self.delete_viewport(draw, device, viewport)?;
                A::None
            }
            Q::NextViewport {
                device,
                previous,
                last,
            } => {
                let next = next_object(&self.device(device)?.viewports, previous, last)?;
                if let Some(next) = next {
                    retain(&mut self.viewports, next)?;
                }
                A::OptionalHandle(next)
            }
            Q::SetCurrentViewport { device, viewport } => {
                self.select_viewport(draw, device, viewport)?;
                A::None
            }
            Q::GetCurrentViewport { device } => {
                let current = self
                    .device(device)?
                    .current_viewport
                    .ok_or(Direct3dError::NO_CURRENT_VIEWPORT)?;
                retain(&mut self.viewports, current)?;
                A::Handle(current)
            }
            Q::SetBackground { viewport, material } => {
                let view = object_mut(&mut self.viewports, viewport)?;
                if let Some(material) = material {
                    let owner = view.device.ok_or(Direct3dError::INVALID_VIEWPORT)?;
                    if !object(&self.devices, owner)?
                        .material_handles
                        .contains_key(&material)
                    {
                        return Err(Direct3dError::INVALID_PARAMETERS);
                    }
                }
                view.background = material;
                A::None
            }
            Q::SetBackgroundDepth { viewport, depth } => {
                let view = object_mut(&mut self.viewports, viewport)?;
                if let Some(depth) = depth {
                    let selected = draw.surface_for_draw(depth)?;
                    if !selected.texture.desc().format.is_depth()
                        || view.device.is_some_and(|d| {
                            object(&self.devices, d)
                                .is_ok_and(|device| device.owner != selected.owner)
                        })
                    {
                        return Err(Direct3dError::INVALID_PARAMETERS);
                    }
                    draw.retain(depth)?;
                }
                if let Some(old) = std::mem::replace(&mut view.depth, depth) {
                    draw.release(old)?;
                }
                A::None
            }
            Q::GetBackground { viewport } => {
                A::Number(object(&self.viewports, viewport)?.background.unwrap_or(0))
            }
            Q::GetBackgroundDepth { viewport } => {
                retained_surface(draw, object(&self.viewports, viewport)?.depth)?
            }
            Q::SetMaterial { device, material } => {
                material.validate()?;
                let device = self.device_mut(device)?;
                device.write_state().material = material;
                device.changed([StateKey::Material]);
                A::None
            }
            Q::GetMaterial { device } => A::Material(self.device(device)?.state.material),
            Q::CreateMaterial { material } => {
                material.validate()?;
                A::Handle(add_object(&mut self.materials, material))
            }
            Q::SetMaterialObject { material, value } => {
                value.validate()?;
                *object_mut(&mut self.materials, material)? = value;
                A::None
            }
            Q::GetMaterialObject { material } => A::Material(*object(&self.materials, material)?),
            Q::GetMaterialHandle { device, material } => {
                object(&self.materials, material)?;
                let device_info = object_mut(&mut self.devices, device)?;
                if let Some((&handle, _)) = device_info
                    .material_handles
                    .iter()
                    .find(|(_, object)| **object == material)
                {
                    A::Number(handle)
                } else {
                    let handle = local_handle()?;
                    retain(&mut self.materials, material)?;
                    device_info.material_handles.insert(handle, material);
                    A::Number(handle)
                }
            }
            Q::SetLight {
                device,
                index,
                light,
            } => {
                light.validate()?;
                let device = self.device_mut(device)?;
                let state = device.write_state();
                if state.lights.len() >= 4096 && !state.lights.contains_key(&index) {
                    return Err(Direct3dError::OUT_OF_MEMORY);
                }
                state.lights.insert(index, light);
                device.changed([StateKey::Light(index)]);
                A::None
            }
            Q::GetLight { device, index } => A::Light(
                *self
                    .device(device)?
                    .state
                    .lights
                    .get(&index)
                    .ok_or(Direct3dError::INVALID_PARAMETERS)?,
            ),
            Q::LightEnable {
                device,
                index,
                enabled,
            } => {
                let device = self.device_mut(device)?;
                let state = device.write_state();
                let mut changes = vec![StateKey::LightEnable(index)];
                if enabled {
                    if state.enabled_lights.len() >= 8 && !state.enabled_lights.contains(&index) {
                        return Err(Direct3dError::INVALID_PARAMETERS);
                    }
                    if let std::collections::btree_map::Entry::Vacant(light) =
                        state.lights.entry(index)
                    {
                        light.insert(Light::default());
                        changes.push(StateKey::Light(index));
                    }
                    state.enabled_lights.insert(index);
                } else {
                    state.enabled_lights.remove(&index);
                }
                device.changed(changes);
                A::None
            }
            Q::GetLightEnable { device, index } => {
                A::Bool(self.device(device)?.state.enabled_lights.contains(&index))
            }
            Q::CreateLight { light } => {
                light.validate()?;
                A::Handle(add_object(
                    &mut self.lights,
                    LightObject {
                        value: light,
                        viewport: None,
                    },
                ))
            }
            Q::SetLightObject { light, value } => {
                value.validate()?;
                object_mut(&mut self.lights, light)?.value = value;
                A::None
            }
            Q::GetLightObject { light } => A::Light(object(&self.lights, light)?.value),
            Q::AddLight { viewport, light } => {
                self.attach_light(viewport, light)?;
                A::None
            }
            Q::DeleteLight { viewport, light } => {
                self.detach_light(viewport, light)?;
                A::None
            }
            Q::NextLight {
                viewport,
                previous,
                last,
            } => {
                let next = next_object(&object(&self.viewports, viewport)?.lights, previous, last)?;
                if let Some(next) = next {
                    retain(&mut self.lights, next)?;
                }
                A::OptionalHandle(next)
            }
            Q::SetClipPlane {
                device,
                index,
                equation,
            } => {
                if index >= 6 || !equation.into_iter().all(f32::is_finite) {
                    return Err(Direct3dError::INVALID_PARAMETERS);
                }
                let device = self.device_mut(device)?;
                device.write_state().clip_planes.insert(index, equation);
                device.changed([StateKey::ClipPlane(index)]);
                A::None
            }
            Q::GetClipPlane { device, index } => A::Plane(
                *self
                    .device(device)?
                    .state
                    .clip_planes
                    .get(&index)
                    .ok_or(Direct3dError::INVALID_PARAMETERS)?,
            ),
            Q::SetClipStatus { device, status } => {
                status.validate()?;
                self.device_mut(device)?.clip_status = status;
                A::None
            }
            Q::GetClipStatus { device } => A::ClipStatus(self.device(device)?.clip_status),
            Q::ComputeSphereVisibility { device, spheres } => {
                let state = &self.device(device)?.state;
                let flags = spheres
                    .iter()
                    .map(|sphere| draw::sphere_visibility(state, sphere.center, sphere.radius))
                    .collect::<Result<_>>()?;
                A::Numbers(flags)
            }
            Q::DrawPrimitive {
                device,
                primitive,
                fvf,
                vertices,
                count,
                stride,
                indices,
            } => {
                let format = VertexFormat::new(fvf)?;
                let vertices = format.decode(&vertices, count, stride.unwrap_or(format.size()))?;
                self.draw(
                    graphics,
                    draw,
                    device,
                    primitive,
                    &vertices,
                    indices.as_deref(),
                )?;
                A::None
            }
            Q::DrawPrimitiveStrided {
                device,
                primitive,
                fvf,
                streams,
                count,
                indices,
            } => {
                let vertices = VertexFormat::new(fvf)?.decode_strided(&streams, count)?;
                self.draw(
                    graphics,
                    draw,
                    device,
                    primitive,
                    &vertices,
                    indices.as_deref(),
                )?;
                A::None
            }
            Q::Begin {
                device,
                primitive,
                vertex_type,
                indexed_vertices,
            } => {
                let device = self.device_mut(device)?;
                if device.immediate.is_some() {
                    return Err(Direct3dError::IN_BEGIN);
                }
                if !(1..=6).contains(&primitive) {
                    return Err(Direct3dError::INVALID_PRIMITIVE);
                }
                let format = VertexFormat::new(VertexFormat::legacy(vertex_type)?)?;
                let (vertices, indices) = if let Some(bytes) = indexed_vertices {
                    if !bytes.len().is_multiple_of(format.size()) {
                        return Err(Direct3dError::INVALID_VERTEX);
                    }
                    (
                        format.decode(&bytes, bytes.len() / format.size(), format.size())?,
                        Some(Vec::new()),
                    )
                } else {
                    (Vec::new(), None)
                };
                device.immediate = Some(Immediate {
                    primitive,
                    format,
                    vertices,
                    indices,
                });
                A::None
            }
            Q::Vertex { device, bytes } => {
                let immediate = self
                    .device_mut(device)?
                    .immediate
                    .as_mut()
                    .ok_or(Direct3dError::NOT_IN_BEGIN)?;
                if immediate.indices.is_some() {
                    return Err(Direct3dError::INVALID_PARAMETERS);
                }
                if immediate.vertices.len() >= u16::MAX as usize {
                    return Err(Direct3dError::TOO_MANY_VERTICES);
                }
                if bytes.len() != immediate.format.size() {
                    return Err(Direct3dError::INVALID_VERTEX);
                }
                immediate.vertices.push(
                    immediate
                        .format
                        .decode(&bytes, 1, immediate.format.size())?[0],
                );
                A::None
            }
            Q::Index { device, index } => {
                let immediate = self
                    .device_mut(device)?
                    .immediate
                    .as_mut()
                    .ok_or(Direct3dError::NOT_IN_BEGIN)?;
                if usize::from(index) >= immediate.vertices.len() {
                    return Err(Direct3dError::INVALID_VERTEX);
                }
                let indices = immediate
                    .indices
                    .as_mut()
                    .ok_or(Direct3dError::INVALID_PARAMETERS)?;
                if indices.len() >= 3 * u16::MAX as usize {
                    return Err(Direct3dError::TOO_MANY_PRIMITIVES);
                }
                indices.push(index);
                A::None
            }
            Q::End { device } => {
                let immediate = self
                    .device_mut(device)?
                    .immediate
                    .take()
                    .ok_or(Direct3dError::NOT_IN_BEGIN)?;
                self.draw(
                    graphics,
                    draw,
                    device,
                    immediate.primitive,
                    &immediate.vertices,
                    immediate.indices.as_deref(),
                )?;
                A::None
            }
            Q::Clear {
                device,
                rectangles,
                color,
                depth,
                stencil,
            } => {
                let target = self.target(draw, device, None)?;
                let state = &self.device(device)?.state;
                let command = clear(
                    target,
                    rectangles,
                    color,
                    depth,
                    stencil,
                    viewport_rect(state),
                )?;
                if !command.rects.is_empty() {
                    graphics.record(Command::Clear(command));
                }
                A::None
            }
            Q::ClearViewport {
                device,
                viewport,
                rectangles,
                color,
                depth,
                stencil,
            } => {
                let target = self.target(draw, device, Some(viewport))?;
                let state = self.state_with_viewport(device, Some(viewport))?;
                let command = clear(
                    target,
                    rectangles,
                    color,
                    depth,
                    stencil,
                    viewport_rect(&state),
                )?;
                if !command.rects.is_empty() {
                    graphics.record(Command::Clear(command));
                }
                A::None
            }
            Q::Load {
                device,
                source,
                target,
                source_rect,
                destination,
            } => {
                let owner = self.device(device)?.owner;
                for command in texture_load(draw, owner, source, target, source_rect, destination)?
                {
                    graphics.record(command);
                }
                A::None
            }
            Q::Preload { device, texture } => {
                let base = check_texture(draw, self.device(device)?.owner, texture)?;
                let (_, levels) = draw.texture_mip_chain(texture)?;
                if levels.is_empty() {
                    graphics.record(Command::Preload(base.texture));
                } else {
                    for level in levels {
                        graphics.record(Command::Preload(level));
                    }
                }
                A::None
            }
            Q::EvictManagedTextures { device } => {
                self.device(device)?;
                graphics.record(Command::EvictManaged);
                A::None
            }
            Q::ValidateDevice { device } => {
                let target = self.target(draw, device, None)?;
                let state = &self.device(device)?.state;
                state.raster(target.depth.is_some())?;
                state.stages(draw, target.owner, target.texture.id())?;
                A::Number(1)
            }
            Q::CreateVertexBuffer { fvf, count, caps } => {
                let format = VertexFormat::new(fvf)?;
                if count == 0 || count > u16::MAX as usize || caps & !0x8001_0801 != 0 {
                    return Err(Direct3dError::INVALID_PARAMETERS);
                }
                A::Handle(add_object(
                    &mut self.vertex_buffers,
                    VertexBuffer {
                        desc: VertexBufferDesc { fvf, count, caps },
                        bytes: vec![0; count * format.size()],
                        decoded: None,
                        locked: false,
                    },
                ))
            }
            Q::LockVertexBuffer { buffer, discard } => {
                let buffer = object_mut(&mut self.vertex_buffers, buffer)?;
                if buffer.locked {
                    return Err(Direct3dError::VERTEX_BUFFER_LOCKED);
                }
                buffer.locked = true;
                A::Bytes(if discard {
                    vec![0; buffer.bytes.len()]
                } else {
                    buffer.bytes.clone()
                })
            }
            Q::UnlockVertexBuffer { buffer, bytes } => {
                let buffer = object_mut(&mut self.vertex_buffers, buffer)?;
                if !buffer.locked || bytes.len() != buffer.bytes.len() {
                    return Err(Direct3dError::VERTEX_BUFFER_UNLOCK_FAILED);
                }
                buffer.bytes = bytes;
                buffer.decoded = None;
                buffer.locked = false;
                A::None
            }
            Q::GetVertexBufferDesc { buffer } => {
                A::VertexBufferDesc(object(&self.vertex_buffers, buffer)?.desc)
            }
            Q::OptimizeVertexBuffer { buffer } => {
                let buffer = object_mut(&mut self.vertex_buffers, buffer)?;
                buffer.decoded()?;
                buffer.desc.caps |= 0x8000_0000;
                A::None
            }
            Q::DrawVertexBuffer {
                device,
                buffer,
                primitive,
                start,
                count,
                indices,
            } => {
                let vertices = object_mut(&mut self.vertex_buffers, buffer)?.decoded()?;
                let end = start
                    .checked_add(count)
                    .ok_or(Direct3dError::INVALID_VERTEX)?;
                self.draw(
                    graphics,
                    draw,
                    device,
                    primitive,
                    vertices
                        .get(start..end)
                        .ok_or(Direct3dError::INVALID_VERTEX)?,
                    indices.as_deref(),
                )?;
                A::None
            }
            Q::ProcessVertexBuffer {
                device,
                source,
                target,
                source_start,
                target_start,
                count,
                flags,
            } => {
                let vertices = object_mut(&mut self.vertex_buffers, source)?.decoded()?;
                let source_end = source_start
                    .checked_add(count)
                    .ok_or(Direct3dError::INVALID_VERTEX)?;
                let input = vertices
                    .get(source_start..source_end)
                    .ok_or(Direct3dError::INVALID_VERTEX)?;
                self.process_vertex_buffer(draw, device, target, target_start, input, flags)?;
                A::None
            }
            Q::ProcessVertexBufferStrided {
                device,
                fvf,
                streams,
                target,
                target_start,
                count,
                flags,
            } => {
                let vertices = VertexFormat::new(fvf)?.decode_strided(&streams, count)?;
                self.process_vertex_buffer(draw, device, target, target_start, &vertices, flags)?;
                A::None
            }
            Q::TransformVertices {
                device,
                viewport,
                fvf,
                bytes,
                count,
                light,
            } => {
                let format = VertexFormat::new(fvf)?;
                let vertices = format.decode(&bytes, count, format.size())?;
                A::Bytes(self.transform_vertices(
                    draw,
                    device,
                    viewport,
                    &vertices,
                    light,
                    FVF_TLVERTEX,
                )?)
            }
            Q::LightElements {
                device,
                viewport,
                vertices,
                count,
            } => {
                let format = VertexFormat::new(FVF_VERTEX)?;
                let vertices = format.decode(&vertices, count, format.size())?;
                A::Bytes(self.transform_vertices(
                    draw,
                    device,
                    viewport,
                    &vertices,
                    true,
                    FVF_LVERTEX,
                )?)
            }
            Q::CreateExecuteBuffer { byte_length } => {
                if !(4..=execute::MAX_EXECUTE_BYTES).contains(&byte_length) {
                    return Err(Direct3dError::INVALID_PARAMETERS);
                }
                A::Handle(add_object(
                    &mut self.execute_buffers,
                    ExecuteBuffer {
                        bytes: vec![0; byte_length],
                        data: ExecuteData::default(),
                        plan: None,
                        locked: false,
                    },
                ))
            }
            Q::LockExecuteBuffer { buffer } => {
                let buffer = object_mut(&mut self.execute_buffers, buffer)?;
                if buffer.locked {
                    return Err(Direct3dError::EXECUTE_LOCKED);
                }
                buffer.locked = true;
                A::Bytes(buffer.bytes.clone())
            }
            Q::UnlockExecuteBuffer { buffer, bytes } => {
                let buffer = object_mut(&mut self.execute_buffers, buffer)?;
                if !buffer.locked {
                    return Err(Direct3dError::EXECUTE_NOT_LOCKED);
                }
                if bytes.len() != buffer.bytes.len() {
                    return Err(Direct3dError::INVALID_PARAMETERS);
                }
                buffer.bytes = bytes;
                buffer.plan = None;
                buffer.locked = false;
                A::None
            }
            Q::SetExecuteData { buffer, data } => {
                let buffer = object_mut(&mut self.execute_buffers, buffer)?;
                if buffer.locked {
                    return Err(Direct3dError::EXECUTE_LOCKED);
                }
                data.validate(buffer.bytes.len())
                    .map_err(|_| Direct3dError::INVALID_PARAMETERS)?;
                buffer.data = data;
                buffer.plan = None;
                A::None
            }
            Q::GetExecuteData { buffer } => {
                A::ExecuteData(object(&self.execute_buffers, buffer)?.data)
            }
            Q::ValidateExecuteBuffer { buffer } => {
                let buffer = object_mut(&mut self.execute_buffers, buffer)?;
                if buffer.locked {
                    return Err(Direct3dError::EXECUTE_LOCKED);
                }
                A::ExecuteValidation(buffer.plan().err())
            }
            Q::OptimizeExecuteBuffer { buffer } => {
                let buffer = object_mut(&mut self.execute_buffers, buffer)?;
                if buffer.locked {
                    return Err(Direct3dError::EXECUTE_LOCKED);
                }
                buffer.plan().map_err(|_| Direct3dError::EXECUTE_FAILED)?;
                A::None
            }
            Q::Execute {
                device,
                buffer,
                viewport,
            } => {
                self.execute(graphics, draw, device, buffer, viewport, None)?;
                A::None
            }
            Q::Pick {
                device,
                buffer,
                viewport,
                rectangle,
            } => {
                self.execute(graphics, draw, device, buffer, viewport, Some(rectangle))?;
                A::None
            }
            Q::GetPickRecords { device, max_count } => {
                let picks = &self.device(device)?.picks;
                if let Some(max_count) = max_count {
                    if max_count < picks.len() {
                        return Err(Direct3dError::INVALID_PARAMETERS);
                    }
                    A::PickRecords(picks.clone())
                } else {
                    A::Number(picks.len() as u32)
                }
            }
            Q::BeginStateBlock { device } => {
                let device = self.device_mut(device)?;
                if device.capture.is_some() {
                    return Err(Direct3dError::IN_STATE_BLOCK);
                }
                let keys = (0..STAGES).map(StateKey::Texture).collect::<BTreeSet<_>>();
                retain_state_textures(draw, &keys, &device.state)?;
                device.capture = Some(StateBlock {
                    state: device.state.clone(),
                    keys: BTreeSet::new(),
                });
                A::None
            }
            Q::EndStateBlock { device } => {
                let device = self.device_mut(device)?;
                if device.capture.is_none() {
                    return Err(Direct3dError::NOT_IN_STATE_BLOCK);
                }
                let handle = local_handle()?;
                let capture = device
                    .capture
                    .take()
                    .ok_or(Direct3dError::NOT_IN_STATE_BLOCK)?;
                for (stage, texture) in capture.state.textures.into_iter().enumerate() {
                    if let Some(texture) = texture
                        && !capture.keys.contains(&StateKey::Texture(stage))
                    {
                        draw.release(texture)?;
                    }
                }
                device.state_blocks.insert(handle, capture);
                A::Number(handle)
            }
            Q::CreateStateBlock { device, block_kind } => {
                let device = self.device_mut(device)?;
                if device.capture.is_some() {
                    return Err(Direct3dError::IN_STATE_BLOCK);
                }
                let keys = device.state.keys(block_kind);
                A::Number(insert_block(draw, device, keys)?)
            }
            Q::ApplyStateBlock { device, block } => {
                apply_block(draw, self.device_mut(device)?, block)?;
                A::None
            }
            Q::CaptureStateBlock { device, block } => {
                capture_block(draw, self.device_mut(device)?, block)?;
                A::None
            }
            Q::DeleteStateBlock { device, block } => {
                let block = self
                    .device_mut(device)?
                    .state_blocks
                    .remove(&block)
                    .ok_or(Direct3dError::INVALID_STATE_BLOCK)?;
                drop_block(draw, &block)?;
                A::None
            }
        };
        Ok(response)
    }
}

mod optional_bytes {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use serde_bytes::{ByteBuf, Bytes};

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Vec<u8>>, D::Error> {
        Ok(Option::<ByteBuf>::deserialize(deserializer)?.map(ByteBuf::into_vec))
    }

    pub fn serialize<S: Serializer>(
        bytes: &Option<Vec<u8>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        bytes.as_deref().map(Bytes::new).serialize(serializer)
    }
}
