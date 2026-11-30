use std::{
    collections::{HashMap, VecDeque},
    sync::Arc,
};

use serde::{Deserialize, Serialize};

use crate::direct3d::{
    Matrix,
    vertices::{IDENTITY, multiply},
};
use crate::graphics::{
    Clear, Command, ConstantBank, Graphics, PixelFormat, Present, RasterState, Rect, StencilState,
    TextureDesc,
};
use crate::shaders::{LinkedProgram, VertexDeclaration};

use super::d3d8::ShaderToken;
use super::d3d9::StreamFrequency;
use super::resources::{ImageResource, ResourceKind, exact_copy, image_resource};
use super::{
    DeviceStatus, DeviceViewport, Error, Handle, ImageSpec, Pool, Presentation, Result, Session,
    SwapEffect, Usage, Version,
};

pub(super) const STREAMS: usize = 8;
pub(super) const TARGETS: usize = 4;
pub(super) const SAMPLERS: usize = 20;
const DEFAULT_FRAME_LATENCY: usize = 3;

#[derive(Clone)]
pub(super) struct FixedTransforms {
    native: [Matrix; 3],
    pub(super) world_view: Matrix,
    pub(super) w_fog: bool,
    pub(super) combined: Arc<Matrix>,
}

impl Default for FixedTransforms {
    fn default() -> Self {
        Self {
            native: [IDENTITY; 3],
            world_view: IDENTITY,
            w_fog: false,
            combined: Arc::new(IDENTITY),
        }
    }
}

impl FixedTransforms {
    fn slot(state: u32) -> Result<usize> {
        match state {
            256 => Ok(0), // World matrix 0
            2 => Ok(1),   // View matrix
            3 => Ok(2),   // Projection matrix
            16..=23 | 257..=511 => Err(Error::NOT_AVAILABLE),
            _ => Err(Error::INVALID_CALL),
        }
    }

    pub(super) fn get(&self, state: u32) -> Result<Matrix> {
        Ok(self.native[Self::slot(state)?])
    }

    pub(super) fn set(&mut self, state: u32, matrix: Matrix, multiply_current: bool) -> Result<()> {
        let slot = Self::slot(state)?;
        let matrix = if multiply_current {
            multiply(matrix, self.native[slot])
        } else {
            matrix
        };
        let mut native = self.native;
        native[slot] = matrix;
        let [world, view, projection] = native;
        let world_view = multiply(world, view);
        let combined = multiply(world_view, projection);
        if !matrix
            .iter()
            .flatten()
            .chain(combined.iter().flatten())
            .all(|value| value.is_finite())
        {
            return Err(Error::INVALID_CALL);
        }
        self.native = native;
        self.world_view = world_view;
        self.w_fog = projection.map(|row| row[3]) != [0.0, 0.0, 0.0, 1.0];
        if self
            .combined
            .iter()
            .flatten()
            .zip(combined.iter().flatten())
            .any(|(old, new)| old.to_bits() != new.to_bits())
        {
            self.combined = Arc::new(combined);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct StreamSource {
    pub buffer: Handle,
    pub offset: u32,
    pub stride: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SamplerState {
    #[serde(default)]
    pub srgb_texture: bool,
    pub address_u: u32,
    pub address_v: u32,
    #[serde(default = "wrap_address")]
    pub address_w: u32,
    pub mag_filter: u32,
    pub min_filter: u32,
    pub mip_filter: u32,
}

const fn wrap_address() -> u32 {
    1
}

impl Default for SamplerState {
    fn default() -> Self {
        Self {
            srgb_texture: false,
            address_u: 1,
            address_v: 1,
            address_w: 1,
            mag_filter: 1,
            min_filter: 1,
            mip_filter: 0,
        }
    }
}

impl SamplerState {
    pub(super) fn convolution(self) -> bool {
        self.min_filter == 8 || self.mag_filter == 8
    }

    pub(super) fn validate_texture(self, format: PixelFormat, vertex: bool) -> Result<()> {
        if self.srgb_texture && !super::draw::program_color(format)
            || format == PixelFormat::A1 && vertex
        {
            return Err(Error::WRONG_TEXTURE_FORMAT);
        }
        if self.convolution() && format != PixelFormat::A1
            || format == PixelFormat::A1
                && !self.convolution()
                && (self.min_filter != 1 || self.mag_filter != 1 || self.mip_filter != 0)
        {
            return Err(Error::UNSUPPORTED_TEXTURE_FILTER);
        }
        Ok(())
    }

    pub(super) fn validate(self) -> Result<Self> {
        let max_address = if self.convolution() { 4 } else { 3 };
        if !(1..=max_address).contains(&self.address_u)
            || !(1..=max_address).contains(&self.address_v)
            || !matches!(self.address_w, 1..=3)
            || !matches!(self.mag_filter, 1 | 2 | 8)
            || !matches!(self.min_filter, 1 | 2 | 8)
            || self.mip_filter > 2
        {
            return Err(Error::NOT_AVAILABLE);
        }
        Ok(self)
    }
}

#[derive(Clone)]
pub(super) struct Bindings {
    pub(super) fvf: Option<u32>,
    pub(super) declaration: Option<Handle>,
    pub(super) vertex_shader: Option<Handle>,
    pub(super) pixel_shader: Option<Handle>,
    pub(super) d3d8_vertex_token: Option<u32>,
    pub(super) d3d8_pixel_token: Option<u32>,
    pub(super) streams: [Option<StreamSource>; STREAMS],
    pub(super) stream_frequency: [StreamFrequency; STREAMS],
    pub(super) indices: Option<Handle>,
    pub(super) d3d8_base_vertex: i32,
    pub(super) textures: [Option<Handle>; SAMPLERS],
    pub(super) current_palette: u16,
    pub(super) mono_kernel: [u8; 2],
    pub(super) samplers: [SamplerState; SAMPLERS],
    pub(super) targets: [Option<Handle>; TARGETS],
    pub(super) depth: Option<Handle>,
    pub(super) viewport: DeviceViewport,
    pub(super) scissor: Option<Rect>,
    pub(super) raster: RasterState,
    pub(super) vertex_constants: Arc<ConstantBank>,
    pub(super) pixel_constants: Arc<ConstantBank>,
    pub(super) transforms: FixedTransforms,
    pub(super) stages: super::stages::Stages,
    pub(super) clip_planes: [[f32; 4]; 6],
    pub(super) srgb_write: bool,
    pub(super) clip_mask: u32,
    pub(super) clipping: bool,
    pub(super) fog: crate::graphics::FogParameters,
    pub(super) patch_continuous: bool,
    pub(super) patch_segments: f32,
    pub(super) points: crate::graphics::PointParameters,
    pub(super) lighting: super::lighting::Lighting,
    pub(super) alpha_test: crate::graphics::AlphaTest,
    pub(super) stencil: StencilState,
    pub(super) stencil_enabled: bool,
    pub(super) blend_source: u32,
    pub(super) blend_destination: u32,
    pub(super) blend_operation: u32,
    pub(super) extra_write_masks: [u32; 3],
    pub(super) separate_alpha: bool,
    pub(super) alpha_blend: crate::graphics::BlendState,
    pub(super) blend_factor: u32,
    pub(super) blend_enabled: bool,
    pub(super) scissor_enabled: bool,
}

impl Bindings {
    fn new(target: Handle, depth: Option<Handle>, width: u32, height: u32) -> Self {
        let mut targets = [None; TARGETS];
        targets[0] = Some(target);
        Self {
            fvf: None,
            declaration: None,
            vertex_shader: None,
            pixel_shader: None,
            d3d8_vertex_token: None,
            d3d8_pixel_token: None,
            streams: [None; STREAMS],
            stream_frequency: [StreamFrequency::default(); STREAMS],
            indices: None,
            d3d8_base_vertex: 0,
            textures: [None; SAMPLERS],
            current_palette: 0,
            mono_kernel: [1; 2],
            samplers: [SamplerState::default(); SAMPLERS],
            targets,
            depth,
            viewport: DeviceViewport::full(width, height),
            scissor: None,
            raster: RasterState {
                depth_test: depth.is_some(),
                depth_write: true,
                cull_mode: 3,
                ..RasterState::default()
            },
            vertex_constants: Arc::new(ConstantBank::default()),
            pixel_constants: Arc::new(ConstantBank::default()),
            transforms: FixedTransforms::default(),
            stages: Default::default(),
            clip_planes: [[0.; 4]; 6],
            srgb_write: false,
            clip_mask: 0,
            clipping: true,
            fog: Default::default(),
            patch_continuous: false,
            patch_segments: 1.0,
            points: Default::default(),
            lighting: Default::default(),
            alpha_test: crate::graphics::AlphaTest {
                function: 8,
                reference: 0,
            },
            stencil: StencilState {
                fail: 1,
                depth_fail: 1,
                pass: 1,
                function: 8,
                reference: 0,
                read_mask: u32::MAX,
                write_mask: u32::MAX,
            },
            stencil_enabled: false,
            blend_source: 2,
            blend_destination: 1,
            blend_operation: 1,
            extra_write_masks: [15; 3],
            separate_alpha: false,
            alpha_blend: crate::graphics::BlendState {
                source: 2,
                destination: 1,
                operation: 1,
            },
            blend_factor: u32::MAX,
            blend_enabled: false,
            scissor_enabled: false,
        }
    }

    pub(super) fn snapshot(&self) -> Self {
        let mut snapshot = self.clone();
        snapshot.targets.fill(None);
        snapshot.depth = None;
        snapshot
    }

    pub(super) fn references(&self) -> impl Iterator<Item = Handle> + '_ {
        self.streams
            .iter()
            .flatten()
            .map(|stream| stream.buffer)
            .chain(self.textures.iter().flatten().copied())
            .chain(self.targets.iter().flatten().copied())
            .chain(self.indices)
            .chain(self.depth)
            .chain(self.declaration)
            .chain(self.vertex_shader)
            .chain(self.pixel_shader)
    }
}

pub(super) struct SwapChain {
    pub(super) gamma: super::color::Gamma,
    pub(super) presentation: Presentation,
    pub(super) back_buffers: Vec<Handle>,
    pub(super) front: Handle,
    pub(super) present_count: u64,
}

pub(super) struct PresentOptions {
    pub(super) source: Option<Rect>,
    pub(super) destination: Option<Rect>,
    pub(super) nonblocking: bool,
    pub(super) rotate: bool,
    pub(super) immediate: bool,
    pub(super) linear_content: bool,
}

impl SwapChain {
    fn handles(&self) -> impl Iterator<Item = Handle> + '_ {
        self.back_buffers.iter().copied().chain([self.front])
    }
}

pub(super) struct Device {
    pub(super) legacy_pixel_minor: u8,
    pub(super) creation_thread: u32,
    pub(super) creation: super::CreationParameters,
    pub(super) software_processing: bool,
    pub(super) version: Version,
    pub(super) generation: u64,
    pub(super) state: DeviceStatus,
    pub(super) presentation: Presentation,
    pub(super) present_count: u64,
    pub(super) last_submission: u64,
    pub(super) scene: bool,
    pub(super) implicit_target: Handle,
    pub(super) implicit_depth: Option<Handle>,
    pub(super) chain: SwapChain,
    pub(super) palettes: super::color::Palettes,
    last_immediate: Option<u64>,
    pub(super) present_serials: VecDeque<u64>,
    pub(super) maximum_frame_latency: usize,
    pub(super) bindings: Bindings,
    pub(super) references: u32,
    pub(super) patches: HashMap<u32, super::patch::Patch>,
    pub(super) linked: HashMap<ProgramKey, Arc<LinkedProgram>>,
    pub(super) fvf_declarations: HashMap<u32, Arc<VertexDeclaration>>,
    pub(super) shader_tokens: HashMap<u32, ShaderToken>,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) struct ProgramKey {
    pub(super) clip: bool,
    pub(super) points: Option<bool>,
    pub(super) vertex: Option<Handle>,
    pub(super) pixel: Option<Handle>,
    pub(super) declaration: Option<Handle>,
    pub(super) fvf: Option<u32>,
    pub(super) stages: [crate::shaders::CombinerStage; 8],
    pub(super) legacy_samplers: [crate::shaders::TextureDimension; 8],
}

pub(super) struct Factory {
    pub(super) legacy_pixel_minor: u8,
    pub(super) version: Version,
    pub(super) references: u32,
}

impl Session {
    pub(super) fn create_factory(&mut self, version: Version, legacy_pixel_minor: u8) -> Handle {
        Handle(self.factories.insert(Factory {
            legacy_pixel_minor,
            version,
            references: 1,
        }))
    }

    pub(super) fn factory_version(&self, factory: Handle) -> Result<Version> {
        self.factories
            .get(factory.0)
            .map(|factory| factory.version)
            .ok_or(Error::INVALID_CALL)
    }

    pub(super) fn device(&self, device: Handle) -> Result<&Device> {
        self.devices.get(device.0).ok_or(Error::INVALID_CALL)
    }

    pub(super) fn device_mut(&mut self, device: Handle) -> Result<&mut Device> {
        self.devices.get_mut(device.0).ok_or(Error::INVALID_CALL)
    }

    pub(super) fn create_device(
        &mut self,
        graphics: &mut Graphics,
        factory: Handle,
        presentation: Presentation,
        creation: super::CreationParameters,
        creation_thread: u32,
    ) -> Result<Handle> {
        let version = self.factory_version(factory)?;
        let legacy_pixel_minor = self
            .factories
            .get(factory.0)
            .ok_or(Error::INVALID_CALL)?
            .legacy_pixel_minor;
        creation.validate(version)?;
        let presentation = presentation.validate(version, graphics.max_extent())?;
        let prepared = prepare_chain(graphics, presentation)?;
        let depth = prepare_depth(graphics, presentation)?;
        // Backings are prepared above. Publishing handles below does not submit graphics work.
        let placeholder = Handle(0);
        let owner = Handle(self.devices.insert(Device {
            legacy_pixel_minor,
            creation_thread,
            creation,
            software_processing: creation.software(),
            version,
            generation: 1,
            state: DeviceStatus::Operational,
            presentation,
            present_count: 0,
            last_submission: 0,
            scene: false,
            implicit_target: placeholder,
            implicit_depth: None,
            palettes: Default::default(),
            chain: SwapChain {
                gamma: Default::default(),
                presentation,
                back_buffers: Vec::new(),
                front: placeholder,
                present_count: 0,
            },
            last_immediate: None,
            present_serials: VecDeque::new(),
            maximum_frame_latency: DEFAULT_FRAME_LATENCY,
            bindings: Bindings::new(placeholder, None, presentation.width, presentation.height),
            references: 1,
            patches: HashMap::new(),
            linked: HashMap::new(),
            fvf_declarations: HashMap::new(),
            shader_tokens: HashMap::new(),
        }));
        let chain = self.publish_chain(owner, presentation, prepared)?;
        let depth = self.publish_depth(owner, depth)?;
        let device = self.device_mut(owner)?;
        device.implicit_target = chain.back_buffers[0];
        device.implicit_depth = depth;
        device.bindings = Bindings::new(
            device.implicit_target,
            depth,
            presentation.width,
            presentation.height,
        );
        device.chain = chain;
        self.retain_bindings(owner)?;
        self.update_display_owner(owner, presentation.windowed);
        Ok(owner)
    }

    pub(super) fn add_ref(&mut self, handle: Handle) -> Result<u32> {
        let reference = if let Some(resource) = self.resources.get_mut(handle.0) {
            &mut resource.external
        } else if let Some(factory) = self.factories.get_mut(handle.0) {
            &mut factory.references
        } else if let Some(device) = self.devices.get_mut(handle.0) {
            &mut device.references
        } else {
            return self.queries.retain(handle).ok_or(Error::INVALID_CALL);
        };
        *reference = reference.checked_add(1).ok_or(Error::OUT_OF_VIDEO_MEMORY)?;
        Ok(*reference)
    }

    pub(super) fn release(&mut self, handle: Handle) -> Result<u32> {
        if let Some(resource) = self.resources.get_mut(handle.0) {
            resource.external = resource
                .external
                .checked_sub(1)
                .ok_or(Error::INVALID_CALL)?;
            let owner = resource.owner;
            let count = resource.external;
            if count == 0
                && let ResourceKind::Image(image) = &resource.kind
            {
                image.cancel_lease(handle);
            }
            if count == 0
                && let ResourceKind::SharedBuffer(token) = resource.kind
                && let Some(entry) = self.ex.buffers.get_mut(token.0)
            {
                entry.data.cancel_lease(handle);
            }
            self.collect_resource(handle);
            self.collect_device(owner);
            return Ok(count);
        }
        if let Some(factory) = self.factories.get_mut(handle.0) {
            factory.references = factory
                .references
                .checked_sub(1)
                .ok_or(Error::INVALID_CALL)?;
            let count = factory.references;
            if count == 0 {
                self.factories.remove(handle.0);
            }
            return Ok(count);
        }
        if let Some(device) = self.devices.get_mut(handle.0) {
            device.references = device
                .references
                .checked_sub(1)
                .ok_or(Error::INVALID_CALL)?;
            let count = device.references;
            self.collect_device(handle);
            return Ok(count);
        }
        let owner = self.queries.query(handle)?.owner;
        let count = self.queries.release(handle).ok_or(Error::INVALID_CALL)?;
        self.collect_device(owner);
        Ok(count)
    }

    pub(super) fn retain_internal(&mut self, handle: Handle) -> Result<()> {
        let resource = self
            .resources
            .get_mut(handle.0)
            .ok_or(Error::INVALID_CALL)?;
        resource.internal = resource
            .internal
            .checked_add(1)
            .ok_or(Error::OUT_OF_VIDEO_MEMORY)?;
        Ok(())
    }

    pub(super) fn release_internal(&mut self, handle: Handle) {
        if let Some(resource) = self.resources.get_mut(handle.0) {
            debug_assert!(resource.internal != 0);
            resource.internal = resource.internal.saturating_sub(1);
        }
        self.collect_resource(handle);
    }

    fn collect_resource(&mut self, handle: Handle) {
        let Some(resource) = self.resources.get(handle.0) else {
            return;
        };
        if resource.external != 0 {
            return;
        }
        if resource.internal != 0 {
            // Additional chains own one empty reference to every back buffer. A
            // released chain survives until the last caller or binding lets go.
            if resource.internal == 1
                && let Some(parent) = resource.container
                && self
                    .resources
                    .get(parent.0)
                    .is_some_and(|r| matches!(&r.kind, ResourceKind::SwapChain(_)))
            {
                self.collect_resource(parent);
            }
            return;
        }
        if let ResourceKind::SwapChain(chain) = &resource.kind
            && chain.back_buffers.iter().any(|h| {
                self.resources
                    .get(h.0)
                    .is_some_and(|r| r.external != 0 || r.internal > 1)
            })
        {
            return;
        }
        if let Some(resource) = self.resources.remove(handle.0) {
            if let Some(parent) = resource.container {
                self.release_internal(parent);
            }
            match resource.kind {
                ResourceKind::SharedBuffer(token) => self.ex.release_buffer_view(token),
                ResourceKind::StateBlock(bindings) => {
                    for child in bindings.values.references() {
                        self.release_internal(child);
                    }
                }
                ResourceKind::SwapChain(chain) => {
                    for child in chain.handles() {
                        self.release_internal(child);
                    }
                }
                _ => {}
            }
        }
    }

    pub(super) fn collect_device(&mut self, owner: Handle) {
        if self
            .devices
            .get(owner.0)
            .is_none_or(|device| device.references != 0)
            || self
                .resources
                .iter()
                .any(|(_, resource)| resource.owner == owner && resource.external != 0)
            || self.queries.has_device(owner)
        {
            return;
        }
        self.recordings.remove(&owner);
        self.devices.remove(owner.0);
        let handles: Vec<u64> = self
            .resources
            .iter()
            .filter_map(|(id, resource)| (resource.owner == owner).then_some(id))
            .collect();
        for handle in handles {
            if let Some(resource) = self.resources.remove(handle)
                && let ResourceKind::SharedBuffer(token) = resource.kind
            {
                self.ex.release_buffer_view(token);
            }
        }
        self.queries.remove_device(owner);
        self.ex.remove_device(owner);
        self.update_display_owner(owner, true);
    }

    fn retain_bindings(&mut self, owner: Handle) -> Result<()> {
        let references = self
            .device(owner)?
            .bindings
            .references()
            .collect::<Vec<_>>();
        for handle in references {
            self.retain_internal(handle)?;
        }
        Ok(())
    }

    pub(super) fn replace_binding(
        &mut self,
        old: Option<Handle>,
        new: Option<Handle>,
    ) -> Result<()> {
        if old == new {
            return Ok(());
        }
        if let Some(new) = new {
            self.retain_internal(new)?;
        }
        if let Some(old) = old {
            self.release_internal(old);
        }
        Ok(())
    }

    pub(super) fn clear_device(
        &self,
        graphics: &mut Graphics,
        owner: Handle,
        rects: Vec<Rect>,
        color: Option<u32>,
        depth: Option<f32>,
        stencil: Option<u32>,
    ) -> Result<()> {
        let device = self.device(owner)?;
        if device.state == DeviceStatus::Lost && !device.version.is_ex() {
            return Ok(());
        }
        device.state.check()?;
        if color.is_none() && depth.is_none() && stencil.is_none()
            || depth.is_some_and(|depth| !(0.0..=1.0).contains(&depth))
            || stencil.is_some_and(|value| value > 255)
        {
            return Err(Error::INVALID_CALL);
        }
        let ds = if depth.is_some() || stencil.is_some() {
            let handle = device.bindings.depth.ok_or(Error::INVALID_CALL)?;
            let texture = self.image(handle, owner)?.texture(0)?;
            if stencil.is_some() && texture.desc().format != PixelFormat::Depth24Stencil8 {
                return Err(Error::INVALID_CALL);
            }
            Some(texture)
        } else {
            None
        };
        let targets = if color.is_some() {
            let handles = device.bindings.targets.iter().flatten();
            handles
                .map(|handle| self.image(*handle, owner)?.texture(0))
                .collect::<Result<Vec<_>>>()?
        } else {
            Vec::new()
        };
        let primary = device.bindings.targets[0].ok_or(Error::INVALID_CALL)?;
        let samples = self.image(primary, owner)?.texture(0)?.sample_count();
        if targets
            .iter()
            .chain(ds.iter())
            .any(|t| t.sample_count() != samples)
        {
            return Err(Error::INVALID_CALL);
        }
        let size = self.target_extent(owner)?;
        if ds.as_ref().is_some_and(|texture| {
            let desc = texture.desc();
            desc.width < size.width || desc.height < size.height
        }) {
            return Err(Error::INVALID_CALL);
        }
        let viewport = device.bindings.viewport.validate(size.width, size.height)?;
        let mut visible = Rect::new(
            viewport.x as i32,
            viewport.y as i32,
            (viewport.x + viewport.width) as i32,
            (viewport.y + viewport.height) as i32,
        );
        if device.bindings.scissor_enabled
            && let Some(scissor) = device.bindings.scissor
        {
            let Some(clipped) = visible.intersect(scissor) else {
                return Ok(());
            };
            visible = clipped;
        }
        let clips = if rects.is_empty() {
            if visible == size.rect()
                && ds
                    .as_ref()
                    .is_none_or(|texture| texture.desc().rect() == visible)
                && targets
                    .iter()
                    .all(|texture| texture.desc().rect() == visible)
            {
                Vec::new()
            } else {
                vec![visible]
            }
        } else {
            let clips = rects
                .into_iter()
                .filter_map(|rect| rect.intersect(visible))
                .collect::<Vec<_>>();
            if clips.is_empty() {
                return Ok(());
            }
            clips
        };
        let mut remaining_depth = ds;
        for target in targets {
            let ds = if remaining_depth
                .as_ref()
                .is_some_and(|depth| depth.desc().rect() == target.desc().rect())
            {
                remaining_depth.take()
            } else {
                None
            };
            graphics.record(Command::Clear(Clear {
                target: Some(target),
                depth_value: ds.as_ref().and(depth),
                stencil_value: ds.as_ref().and(stencil),
                depth: ds,
                rects: clips.clone(),
                color,
            }));
        }
        if remaining_depth.is_some() {
            graphics.record(Command::Clear(Clear {
                target: None,
                depth: remaining_depth,
                rects: clips,
                color: None,
                depth_value: depth,
                stencil_value: stencil,
            }));
        }
        Ok(())
    }

    pub(super) fn implicit_chain_handle(&mut self, owner: Handle) -> Result<Handle> {
        let existing = self.resources.iter().find_map(|(id, resource)| {
            (resource.owner == owner && matches!(resource.kind, ResourceKind::ImplicitSwapChain))
                .then_some(Handle(id))
        });
        let handle = match existing {
            Some(handle) => handle,
            None => self.add_resource(
                owner,
                Pool::Default,
                Usage::default(),
                ResourceKind::ImplicitSwapChain,
                true,
            )?,
        };
        // An implicit chain follows its device through a successful reset.
        let generation = self.device(owner)?.generation;
        self.resources
            .get_mut(handle.0)
            .ok_or(Error::INVALID_CALL)?
            .generation = generation;
        self.add_ref(handle)?;
        Ok(handle)
    }

    pub(super) fn swap_chain(&self, owner: Handle, handle: Option<Handle>) -> Result<&SwapChain> {
        if let Some(handle) = handle {
            return match &self.resource(handle, owner)?.kind {
                ResourceKind::SwapChain(chain) => Ok(chain),
                ResourceKind::ImplicitSwapChain => Ok(&self.device(owner)?.chain),
                _ => Err(Error::INVALID_CALL),
            };
        }
        Ok(&self.device(owner)?.chain)
    }

    pub(super) fn back_buffer(
        &mut self,
        owner: Handle,
        chain: Option<Handle>,
        index: u32,
    ) -> Result<Handle> {
        let chain = self.swap_chain(owner, chain)?;
        let handle = *chain
            .back_buffers
            .get(index as usize)
            .ok_or(Error::INVALID_CALL)?;
        self.add_ref(handle)?;
        Ok(handle)
    }

    pub(super) fn front_buffer(&self, owner: Handle) -> Result<Handle> {
        Ok(self.device(owner)?.chain.front)
    }

    pub(super) fn create_swap_chain(
        &mut self,
        graphics: &mut Graphics,
        owner: Handle,
        presentation: Presentation,
    ) -> Result<Handle> {
        let device = self.device(owner)?;
        device.state.check()?;
        let presentation = presentation.validate(device.version, graphics.max_extent())?;
        if !presentation.windowed || presentation.swap_effect == SwapEffect::FlipEx {
            return Err(Error::INVALID_CALL);
        }
        let prepared = prepare_chain(graphics, presentation)?;
        let chain = self.publish_chain(owner, presentation, prepared)?;
        let buffers = chain.back_buffers.clone();
        let handle = self.add_resource(
            owner,
            Pool::Default,
            Usage::default(),
            ResourceKind::SwapChain(chain),
            false,
        )?;
        for buffer in buffers {
            self.resources.get_mut(buffer.0).unwrap().container = Some(handle);
        }
        Ok(handle)
    }

    pub(super) fn present_chain(
        &mut self,
        graphics: &mut Graphics,
        owner: Handle,
        extra: Option<Handle>,
        options: PresentOptions,
    ) -> Result<u64> {
        let PresentOptions {
            source,
            destination,
            nonblocking,
            immediate,
            rotate,
            linear_content,
        } = options;
        let device = self.device(owner)?;
        device.state.check()?;
        if device.scene {
            return Err(Error::INVALID_CALL);
        }
        let chain = self.swap_chain(owner, extra)?;
        let gamma = chain.gamma.for_present(linear_content);
        let extra = extra.filter(|_| !std::ptr::eq(chain, &device.chain));
        if (source.is_some() || destination.is_some()) && !chain.presentation.swap_effect.copies() {
            return Err(Error::INVALID_CALL);
        }
        let front = self.image(chain.front, owner)?.texture(0)?;
        let back = self.image(chain.back_buffers[0], owner)?.texture(0)?;
        let source = source.unwrap_or(back.desc().rect());
        let destination = destination.unwrap_or(front.desc().rect());
        if !back.desc().rect().contains(source) || !front.desc().rect().contains(destination) {
            return Err(Error::INVALID_CALL);
        }
        let ring = if rotate && !chain.presentation.swap_effect.copies() {
            let handles = chain.handles().collect::<Vec<_>>();
            let views = handles
                .iter()
                .map(|id| self.image(*id, owner)?.level(0).cloned())
                .collect::<Result<Vec<_>>>()?;
            for view in &views {
                if view.borrow().locked() {
                    return Err(Error::INVALID_CALL);
                }
            }
            Some(views)
        } else {
            None
        };
        let superseded = device
            .last_immediate
            .filter(|_| immediate && rotate && extra.is_none())
            .and_then(|serial| {
                graphics
                    .queued_present_index(serial)
                    .map(|index| (serial, index))
            });
        let reuse = if rotate && chain.presentation.swap_effect == SwapEffect::FlipEx {
            let candidate = chain.back_buffers.get(1).copied().unwrap_or(chain.front);
            let texture = self.image(candidate, owner)?.texture(0)?;
            graphics
                .pending_display_read(&texture)
                .filter(|serial| !superseded.is_some_and(|(old, _)| old == *serial))
        } else {
            None
        };
        if let Some(through) = device
            .present_serials
            .iter()
            .copied()
            .filter(|sequence| {
                *sequence > graphics.completed_sequence()
                    && !superseded.is_some_and(|(serial, _)| serial == *sequence)
            })
            .rev()
            .nth(device.maximum_frame_latency - 1)
            .max(reuse)
        {
            return Err(if nonblocking {
                Error::WAS_STILL_DRAWING
            } else {
                Error::WaitForGpu { through }
            });
        }

        let output = if let Some(ring) = ring {
            let mut held = front;
            let (front, backs) = ring.split_last().expect("nonempty chain");
            for view in backs.iter().rev() {
                let mut view = view.borrow_mut();
                std::mem::swap(view.gpu.as_mut().expect("validated gpu surface"), &mut held);
            }
            front.borrow_mut().gpu = Some(held);
            back
        } else if rotate {
            graphics.record(Command::Blit(exact_copy(
                back,
                front.clone(),
                source,
                destination,
            )));
            front
        } else {
            front
        };

        if let Some((_, index)) = superseded {
            graphics.supersede_present(index);
        }
        if rotate {
            graphics.record(Command::Present(Present {
                texture: output,
                palette: None,
                overlays: Vec::new(),
                gamma,
                color_transform: None,
            }));
        } else {
            graphics.record(Command::Fence);
            graphics.request_flush();
        }
        let serial = graphics.sequence();
        let device = self.device_mut(owner)?;
        device.present_serials.retain(|sequence| {
            *sequence > graphics.completed_sequence()
                && !superseded.is_some_and(|(serial, _)| serial == *sequence)
        });
        device.present_serials.push_back(serial);
        device.last_submission = serial;
        device.present_count = device.present_count.saturating_add(1);
        if let Some(extra) = extra {
            let resource = self.resources.get_mut(extra.0).ok_or(Error::INVALID_CALL)?;
            let ResourceKind::SwapChain(chain) = &mut resource.kind else {
                return Err(Error::INVALID_CALL);
            };
            chain.present_count = chain.present_count.saturating_add(1);
            Ok(chain.present_count)
        } else {
            device.last_immediate = (immediate && rotate).then_some(serial);
            device.chain.present_count = device.chain.present_count.saturating_add(1);
            Ok(device.chain.present_count)
        }
    }

    pub(super) fn reset(
        &mut self,
        graphics: &mut Graphics,
        owner: Handle,
        presentation: Presentation,
        preserve_state: bool,
    ) -> Result<()> {
        let current = self.device(owner)?;
        if current.scene
            || matches!(current.state, DeviceStatus::Lost | DeviceStatus::Removed)
            || current.state == DeviceStatus::Hung && !current.version.is_ex()
        {
            return if current.scene {
                Err(Error::INVALID_CALL)
            } else {
                current.state.check()
            };
        }
        if preserve_state && !current.version.is_ex() {
            return Err(Error::INVALID_CALL);
        }
        let presentation = presentation.validate(current.version, graphics.max_extent())?;
        if self.resources.iter().any(|(_, resource)| {
            resource.owner == owner
                && ((!preserve_state && resource.pool == Pool::Default && resource.external != 0)
                    || match &resource.kind {
                        ResourceKind::Buffer(buffer) => buffer.locked(),
                        ResourceKind::SharedBuffer(token) => self
                            .ex
                            .buffers
                            .get(token.0)
                            .is_some_and(|entry| entry.data.locked()),
                        ResourceKind::Image(image) => image.locked(),
                        _ => false,
                    })
        }) {
            return Err(Error::INVALID_CALL);
        }
        let prepared = prepare_chain(graphics, presentation)?;
        let depth = prepare_depth(graphics, presentation)?;
        let generation = current
            .generation
            .checked_add(1)
            .ok_or(Error::OUT_OF_VIDEO_MEMORY)?;
        let hung = current.state == DeviceStatus::Hung;
        let preserve_queries =
            preserve_state && !hung && current.state == DeviceStatus::Operational;
        let old_handles = current
            .chain
            .handles()
            .chain(current.implicit_depth)
            .collect::<Vec<_>>();
        let old_target = current.implicit_target;
        let old_depth = current.implicit_depth;
        let old_bindings = current.bindings.clone();
        let shader_tokens = current.shader_tokens.values().copied().collect::<Vec<_>>();
        if !preserve_state {
            for reference in old_bindings.references() {
                self.release_internal(reference);
            }
        }
        self.device_mut(owner)?.generation = generation;
        let chain = self.publish_chain(owner, presentation, prepared)?;
        let depth = self.publish_depth(owner, depth)?;
        if preserve_state {
            let handles = self
                .resources
                .iter()
                .filter_map(|(id, resource)| {
                    (resource.owner == owner && resource.pool == Pool::Default).then_some(id)
                })
                .collect::<Vec<_>>();
            for handle in handles {
                self.resources
                    .get_mut(handle)
                    .ok_or(Error::INVALID_CALL)?
                    .generation = generation;
            }
        }
        let target = chain.back_buffers[0];
        let bindings = if preserve_state {
            let mut bindings = old_bindings;
            if bindings.targets[0] == Some(old_target) {
                self.replace_binding(bindings.targets[0], Some(target))?;
                bindings.targets[0] = Some(target);
                bindings.viewport = DeviceViewport::full(presentation.width, presentation.height);
                bindings.scissor = None;
            }
            if bindings.depth == old_depth {
                self.replace_binding(bindings.depth, depth)?;
                bindings.depth = depth;
            }
            bindings
        } else {
            Bindings::new(target, depth, presentation.width, presentation.height)
        };
        for handle in old_handles {
            self.release_internal(handle);
        }
        let device = self.device_mut(owner)?;
        device.presentation = presentation;
        let mut chain = chain;
        if preserve_state {
            chain.gamma = std::mem::take(&mut device.chain.gamma);
        }
        device.chain = chain;
        device.implicit_target = target;
        device.implicit_depth = depth;
        device.bindings = bindings;
        device.state = DeviceStatus::Operational;
        device.present_serials.clear();
        device.last_immediate = None;
        device.linked.clear();
        device.patches.clear();
        if !preserve_state {
            if device.version == Version::D3d8 {
                device.shader_tokens.clear();
                for token in shader_tokens {
                    for reference in token.references() {
                        self.release_internal(reference);
                    }
                }
            }
            self.retain_bindings(owner)?;
        }
        self.queries
            .reset_device(owner, generation, preserve_queries);
        if hung {
            self.discard_hung_device_storage(graphics, owner);
        }
        self.update_display_owner(owner, presentation.windowed);
        Ok(())
    }

    fn publish_chain(
        &mut self,
        owner: Handle,
        presentation: Presentation,
        prepared: Vec<ImageResource>,
    ) -> Result<SwapChain> {
        let mut handles = prepared
            .into_iter()
            .map(|image| {
                self.add_resource(
                    owner,
                    Pool::Default,
                    Usage(Usage::RENDER_TARGET),
                    ResourceKind::Image(image),
                    true,
                )
            })
            .collect::<Result<Vec<_>>>()?;
        let front = handles.pop().expect("prepared front buffer");
        Ok(SwapChain {
            gamma: Default::default(),
            presentation,
            front,
            back_buffers: handles,
            present_count: 0,
        })
    }

    fn publish_depth(
        &mut self,
        owner: Handle,
        depth: Option<ImageResource>,
    ) -> Result<Option<Handle>> {
        depth
            .map(|image| {
                self.add_resource(
                    owner,
                    Pool::Default,
                    Usage(Usage::DEPTH_STENCIL),
                    ResourceKind::Image(image),
                    true,
                )
            })
            .transpose()
    }
}

fn prepare_chain(
    graphics: &mut Graphics,
    presentation: Presentation,
) -> Result<Vec<ImageResource>> {
    let spec = ImageSpec {
        sample_count: presentation.sample_count,
        sample_quality: presentation.sample_quality,
        desc: TextureDesc {
            width: presentation.width,
            height: presentation.height,
            format: presentation.format,
        },
        levels: 1,
        pool: Pool::Default,
        usage: Usage(Usage::RENDER_TARGET),
        lockable: presentation.flags & Presentation::LOCKABLE_BACKBUFFER != 0,
        surface: true,
    };
    (0..=presentation.back_buffer_count)
        .map(|_| image_resource(graphics, spec))
        .collect()
}

fn prepare_depth(
    graphics: &mut Graphics,
    presentation: Presentation,
) -> Result<Option<ImageResource>> {
    presentation
        .depth
        .map(|format| {
            image_resource(
                graphics,
                ImageSpec {
                    sample_count: presentation.sample_count,
                    sample_quality: presentation.sample_quality,
                    desc: TextureDesc {
                        width: presentation.width,
                        height: presentation.height,
                        format,
                    },
                    levels: 1,
                    pool: Pool::Default,
                    usage: Usage(Usage::DEPTH_STENCIL),
                    lockable: false,
                    surface: true,
                },
            )
        })
        .transpose()
}
