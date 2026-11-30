use std::{ops::Range, sync::Arc};

use serde::{Deserialize, Serialize};

use crate::{
    graphics::{
        BlendState, Command, Graphics, IndexFormat, PixelFormat, ProgramDraw, ProgramIndices,
        ProgramStream, ProgramTexture, ProgramTopology, TextureDesc, Viewport,
    },
    shaders::{
        Api, ErrorKind, LinkedProgram, Semantic, SemanticUsage, Shader, Stage, TextureDimension,
        VertexDeclaration, VertexElement, VertexFormat,
    },
};

use super::d3d9::StreamFrequency;
use super::device::{ProgramKey, STREAMS, TARGETS};
use super::resources::{BufferType, InstanceLayout, MAX_BUFFER_BYTES, ResourceKind};
use super::{
    ConstantKind, DeviceStatus, DeviceViewport, Error, Handle, IndexType, Pool, Primitive, Result,
    Session, StreamSource, Usage, Version,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "bank", content = "values", rename_all = "snake_case")]
pub enum ConstantValues {
    Float(Vec<[f32; 4]>),
    Integer(Vec<[i32; 4]>),
    Boolean(Vec<bool>),
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct IndexedDraw {
    pub primitive: Primitive,
    #[serde(default)]
    pub base_vertex: i32,
    pub min_vertex: u32,
    pub vertex_count: u32,
    pub start_index: u32,
    pub primitive_count: u32,
}

pub(super) struct UpIndices {
    pub(super) bytes: Vec<u8>,
    pub(super) index_type: IndexType,
    pub(super) min_vertex: u32,
    pub(super) vertex_count: u32,
}

pub(super) struct UpDraw {
    pub(super) primitive: Primitive,
    pub(super) primitive_count: u32,
    pub(super) stride: u32,
    pub(super) vertices: Vec<u8>,
    pub(super) indices: Option<UpIndices>,
}

pub(super) fn shader_error(error: crate::shaders::ShaderError) -> Error {
    match error.kind() {
        ErrorKind::Unsupported(_) | ErrorKind::Opcode(_) => Error::NOT_AVAILABLE,
        _ => Error::INVALID_CALL,
    }
}

impl Session {
    pub(super) fn create_declaration(&mut self, owner: Handle, bytes: Vec<u8>) -> Result<Handle> {
        if self.device(owner)?.version == Version::D3d8 {
            return Err(Error::INVALID_CALL);
        }
        let declaration = Arc::new(VertexDeclaration::decode_d3d9(&bytes).map_err(shader_error)?);
        self.add_resource(
            owner,
            Pool::Managed,
            Usage::default(),
            ResourceKind::Declaration(declaration),
            false,
        )
    }

    pub(super) fn declaration(
        &self,
        owner: Handle,
        handle: Handle,
    ) -> Result<&Arc<VertexDeclaration>> {
        match &self.resource(handle, owner)?.kind {
            ResourceKind::Declaration(declaration) => Ok(declaration),
            _ => Err(Error::INVALID_CALL),
        }
    }

    pub(super) fn create_shader(&mut self, owner: Handle, bytes: Vec<u8>) -> Result<Handle> {
        if self.device(owner)?.version == Version::D3d8 {
            return Err(Error::INVALID_CALL);
        }
        let shader = Arc::new(Shader::decode(Api::D3d9, &bytes).map_err(shader_error)?);
        self.add_resource(
            owner,
            Pool::Managed,
            Usage::default(),
            ResourceKind::Shader(shader),
            false,
        )
    }

    pub(super) fn shader(&self, owner: Handle, handle: Handle) -> Result<&Arc<Shader>> {
        match &self.resource(handle, owner)?.kind {
            ResourceKind::Shader(shader) => Ok(shader),
            _ => Err(Error::INVALID_CALL),
        }
    }

    pub(super) fn set_shader(
        &mut self,
        owner: Handle,
        vertex: bool,
        shader: Option<Handle>,
    ) -> Result<()> {
        let expected = if vertex { Stage::Vertex } else { Stage::Pixel };
        if let Some(shader) = shader
            && self.shader(owner, shader)?.stage() != expected
        {
            return Err(Error::INVALID_CALL);
        }
        let bindings = &self.device(owner)?.bindings;
        let old = if vertex {
            bindings.vertex_shader
        } else {
            bindings.pixel_shader
        };
        self.replace_binding(old, shader)?;
        let bindings = &mut self.device_mut(owner)?.bindings;
        if vertex {
            bindings.vertex_shader = shader;
        } else {
            bindings.pixel_shader = shader;
        }
        Ok(())
    }

    pub(super) fn set_declaration(&mut self, owner: Handle, declaration: Handle) -> Result<()> {
        self.declaration(owner, declaration)?;
        let old = self.device(owner)?.bindings.declaration;
        self.replace_binding(old, Some(declaration))?;
        let bindings = &mut self.device_mut(owner)?.bindings;
        bindings.declaration = Some(declaration);
        bindings.fvf = None;
        Ok(())
    }

    pub(super) fn bound_declaration(&self, owner: Handle) -> Result<Arc<VertexDeclaration>> {
        let device = self.device(owner)?;
        if let Some(handle) = device.bindings.declaration {
            return self.declaration(owner, handle).map(Arc::clone);
        }
        let fvf = device.bindings.fvf.ok_or(Error::INVALID_CALL)?;
        if let Some(layout) = device.fvf_declarations.get(&fvf) {
            Ok(Arc::clone(layout))
        } else {
            // State blocks outlive the device's bounded FVF translation cache.
            fvf_declaration(fvf).map(Arc::new)
        }
    }

    pub(super) fn set_fvf(&mut self, owner: Handle, fvf: u32) -> Result<()> {
        if !self.device(owner)?.fvf_declarations.contains_key(&fvf) {
            let declaration = Arc::new(fvf_declaration(fvf)?);
            let declarations = &mut self.device_mut(owner)?.fvf_declarations;
            if declarations.len() >= 256 {
                declarations.clear();
            }
            declarations.insert(fvf, declaration);
        }
        let old = self.device(owner)?.bindings.declaration;
        self.replace_binding(old, None)?;
        if self.device(owner)?.version == Version::D3d8 {
            self.set_shader(owner, true, None)?;
        }
        let bindings = &mut self.device_mut(owner)?.bindings;
        bindings.declaration = None;
        bindings.d3d8_vertex_token = None;
        bindings.fvf = Some(fvf);
        Ok(())
    }

    pub(super) fn set_constants(
        &mut self,
        owner: Handle,
        vertex: bool,
        start: u32,
        values: ConstantValues,
    ) -> Result<()> {
        let state = self.device_mut(owner)?;
        let float_limit = float_limit(state.version, vertex);
        let is_d3d8 = state.version == Version::D3d8;
        let bank = if vertex {
            &mut state.bindings.vertex_constants
        } else {
            &mut state.bindings.pixel_constants
        };
        let start = start as usize;
        match values {
            ConstantValues::Float(values) => {
                let range = checked_range(start, values.len(), float_limit)?;
                if bank.floats[range.clone()]
                    .iter()
                    .flatten()
                    .zip(values.iter().flatten())
                    .any(|(old, new)| old.to_bits() != new.to_bits())
                {
                    Arc::make_mut(bank).floats[range].copy_from_slice(&values);
                }
            }
            ConstantValues::Integer(values) => {
                if is_d3d8 {
                    return Err(Error::INVALID_CALL);
                }
                let range = checked_range(start, values.len(), 16)?;
                if bank.integers[range.clone()] != values {
                    Arc::make_mut(bank).integers[range].copy_from_slice(&values);
                }
            }
            ConstantValues::Boolean(values) => {
                if is_d3d8 {
                    return Err(Error::INVALID_CALL);
                }
                let range = checked_range(start, values.len(), 16)?;
                if bank.booleans[range.clone()]
                    .iter()
                    .zip(&values)
                    .any(|(old, new)| (old[0] != 0) != *new)
                {
                    for (out, value) in Arc::make_mut(bank).booleans[range].iter_mut().zip(values) {
                        *out = [u32::from(value), 0, 0, 0];
                    }
                }
            }
        }
        Ok(())
    }

    pub(super) fn constants(
        &self,
        owner: Handle,
        vertex: bool,
        start: u32,
        count: u32,
        bank: ConstantKind,
    ) -> Result<ConstantValues> {
        let state = self.device(owner)?;
        let constants = if vertex {
            &state.bindings.vertex_constants
        } else {
            &state.bindings.pixel_constants
        };
        let start = start as usize;
        let count = count as usize;
        Ok(match bank {
            ConstantKind::Float => ConstantValues::Float(
                constants.floats[checked_range(start, count, float_limit(state.version, vertex))?]
                    .to_vec(),
            ),
            ConstantKind::Integer if state.version != Version::D3d8 => ConstantValues::Integer(
                constants.integers[checked_range(start, count, 16)?].to_vec(),
            ),
            ConstantKind::Boolean if state.version != Version::D3d8 => ConstantValues::Boolean(
                constants.booleans[checked_range(start, count, 16)?]
                    .iter()
                    .map(|value| value[0] != 0)
                    .collect(),
            ),
            _ => return Err(Error::INVALID_CALL),
        })
    }

    pub(super) fn set_stream(
        &mut self,
        owner: Handle,
        slot: u32,
        source: Option<StreamSource>,
    ) -> Result<()> {
        let device = self.device(owner)?;
        let old = *device
            .bindings
            .streams
            .get(slot as usize)
            .ok_or(Error::INVALID_CALL)?;
        if let Some(source) = source {
            let buffer = self.buffer(source.buffer, owner)?;
            if buffer.buffer_type != BufferType::Vertex
                || !(self.resource(source.buffer, owner)?.pool.gpu_visible()
                    || (device.version == Version::D3d8 || device.software_processing)
                        && self.resource(source.buffer, owner)?.pool == Pool::SystemMem)
                || source.stride == 0 && device.version == Version::D3d8
                || !source.stride.is_multiple_of(4)
                || source.stride > 2048
                || !source.offset.is_multiple_of(4)
                || source.offset >= buffer.size
                || device.version == Version::D3d8 && source.offset != 0
            {
                return Err(Error::INVALID_CALL);
            }
        }
        self.replace_binding(
            old.map(|stream| stream.buffer),
            source.map(|stream| stream.buffer),
        )?;
        self.device_mut(owner)?.bindings.streams[slot as usize] = source;
        Ok(())
    }

    pub(super) fn set_indices(
        &mut self,
        owner: Handle,
        buffer: Option<Handle>,
        base_vertex: i32,
    ) -> Result<()> {
        let device = self.device(owner)?;
        if device.version == Version::D3d8 && base_vertex < 0
            || device.version != Version::D3d8 && base_vertex != 0
        {
            return Err(Error::INVALID_CALL);
        }
        if let Some(handle) = buffer {
            let buffer = self.buffer(handle, owner)?;
            if buffer.buffer_type == BufferType::Vertex
                || !(self.resource(handle, owner)?.pool.gpu_visible()
                    || device.software_processing
                        && self.resource(handle, owner)?.pool == Pool::SystemMem)
            {
                return Err(Error::INVALID_CALL);
            }
        }
        let old = device.bindings.indices;
        self.replace_binding(old, buffer)?;
        let bindings = &mut self.device_mut(owner)?.bindings;
        bindings.indices = buffer;
        bindings.d3d8_base_vertex = base_vertex;
        Ok(())
    }

    pub(super) fn texture_slot(&self, owner: Handle, slot: u32) -> Result<usize> {
        let version = self.device(owner)?.version;
        match slot {
            0..=7 => Ok(slot as usize),
            8..=15 if version != Version::D3d8 => Ok(slot as usize),
            257..=260 if version != Version::D3d8 => Ok((slot - 257 + 16) as usize),
            _ => Err(Error::INVALID_CALL),
        }
    }

    pub(super) fn set_texture(
        &mut self,
        owner: Handle,
        slot: u32,
        texture: Option<Handle>,
    ) -> Result<()> {
        let slot = self.texture_slot(owner, slot)?;
        if let Some(texture) = texture {
            let resource = self.resource(texture, owner)?;
            let ResourceKind::Image(image) = &resource.kind else {
                return Err(Error::INVALID_CALL);
            };
            if image.surface
                || !resource.pool.gpu_visible()
                || slot >= 16 && image.levels[0].borrow().desc.format == PixelFormat::A1
                || image.levels[0].borrow().desc.format.is_depth()
            {
                return Err(Error::INVALID_CALL);
            }
        }
        let old = self.device(owner)?.bindings.textures[slot];
        self.replace_binding(old, texture)?;
        self.device_mut(owner)?.bindings.textures[slot] = texture;
        Ok(())
    }

    pub(super) fn set_target(
        &mut self,
        owner: Handle,
        slot: u32,
        target: Option<Handle>,
    ) -> Result<()> {
        let device = self.device(owner)?;
        if device.version == Version::D3d8 && slot != 0
            || slot as usize >= TARGETS
            || slot == 0 && target.is_none()
        {
            return Err(Error::INVALID_CALL);
        }
        let desc = if let Some(target) = target {
            let resource = self.resource(target, owner)?;
            let ResourceKind::Image(image) = &resource.kind else {
                return Err(Error::INVALID_CALL);
            };
            if !image.surface || !resource.usage.has(Usage::RENDER_TARGET) {
                return Err(Error::INVALID_CALL);
            }
            Some(image.levels[0].borrow().desc)
        } else {
            None
        };
        let old = device.bindings.targets[slot as usize];
        self.replace_binding(old, target)?;
        let bindings = &mut self.device_mut(owner)?.bindings;
        bindings.targets[slot as usize] = target;
        if slot == 0 {
            let desc = desc.expect("render target zero is required");
            bindings.viewport = DeviceViewport::full(desc.width, desc.height);
            bindings.scissor = None;
        }
        Ok(())
    }

    pub(super) fn set_depth(&mut self, owner: Handle, depth: Option<Handle>) -> Result<()> {
        if let Some(depth) = depth {
            let resource = self.resource(depth, owner)?;
            let ResourceKind::Image(image) = &resource.kind else {
                return Err(Error::INVALID_CALL);
            };
            if !image.surface || !resource.usage.has(Usage::DEPTH_STENCIL) {
                return Err(Error::INVALID_CALL);
            }
        }
        let old = self.device(owner)?.bindings.depth;
        self.replace_binding(old, depth)?;
        self.device_mut(owner)?.bindings.depth = depth;
        Ok(())
    }

    pub(super) fn target_extent(&self, owner: Handle) -> Result<TextureDesc> {
        let handle = self.device(owner)?.bindings.targets[0].ok_or(Error::INVALID_CALL)?;
        Ok(self.image(handle, owner)?.levels[0].borrow().desc)
    }

    pub(super) fn validate_device(&self, owner: Handle) -> Result<u32> {
        let device = self.device(owner)?;
        device.state.check()?;
        let bindings = &device.bindings;
        for (slot, handle) in bindings.textures.iter().enumerate() {
            if let Some(handle) = handle {
                let image = self.image(*handle, owner)?;
                let format = image.levels[0].borrow().desc.format;
                bindings.samplers[slot].validate_texture(format, slot >= 16)?;
            }
        }
        if let Some(depth) = bindings.depth.filter(|_| {
            bindings.raster.depth_test || bindings.raster.depth_write || bindings.stencil_enabled
        }) {
            let target = self.target_extent(owner)?;
            let depth = self.image(depth, owner)?.texture(0)?;
            let desc = depth.desc();
            let color = self
                .image(bindings.targets[0].ok_or(Error::INVALID_CALL)?, owner)?
                .texture(0)?;
            if desc.width != target.width
                || desc.height != target.height
                || depth.sample_count() != color.sample_count()
            {
                return Err(Error::CONFLICTING_RENDER_STATE);
            }
        }
        // Every admitted stage operation is lowered into one shader invocation.
        Ok(1)
    }

    fn program(&mut self, owner: Handle, points: bool) -> Result<Arc<LinkedProgram>> {
        let device = self.device(owner)?;
        let bindings = &device.bindings;
        let pixel = bindings
            .pixel_shader
            .map(|handle| self.shader(owner, handle))
            .transpose()?
            .map(Arc::as_ref);
        let mut legacy_samplers = [TextureDimension::D2; 8];
        if let Some(shader) = pixel.filter(|shader| shader.major() == 1) {
            for slot in shader.sampler_slots() {
                let index = slot as usize;
                if let Some(texture) = bindings.textures[index] {
                    *legacy_samplers.get_mut(index).ok_or(Error::INVALID_CALL)? =
                        self.image(texture, owner)?.dimension();
                }
            }
        }
        let mut stages = [crate::shaders::CombinerStage::default(); 8];
        if pixel.is_none() {
            for (slot, rule) in bindings.stages.rules.iter().enumerate() {
                let texture = bindings.textures[slot];
                if rule.color_op == 1
                    || texture.is_none() && rule.color_args[1] & 15 == 2 && rule.color_op != 3
                {
                    break;
                }
                stages[slot] = *rule;
                stages[slot].texture = texture
                    .map(|h| self.image(h, owner).map(|i| i.dimension()))
                    .transpose()?;
            }
        }
        if pixel.is_some() && bindings.vertex_shader.is_none() {
            for (slot, rule) in bindings.stages.rules.iter().enumerate() {
                stages[slot].coord = rule.coord;
                stages[slot].generation = rule.generation;
                stages[slot].transform = rule.transform;
            }
        }
        let key = ProgramKey {
            clip: bindings.clipping && bindings.clip_mask != 0,
            points: points.then_some(bindings.points.sprite),
            legacy_samplers,
            vertex: bindings.vertex_shader,
            pixel: bindings.pixel_shader,
            declaration: bindings.declaration,
            fvf: bindings.fvf,
            stages,
        };
        if let Some(program) = device.linked.get(&key) {
            return Ok(Arc::clone(program));
        }
        let declaration = self.bound_declaration(owner)?;
        let vertex = key
            .vertex
            .map(|handle| self.shader(owner, handle))
            .transpose()?
            .map(Arc::as_ref);
        let specialized = pixel
            .filter(|shader| shader.major() == 1)
            .map(|shader| shader.with_legacy_sampler_dimensions(&legacy_samplers))
            .transpose()
            .map_err(shader_error)?;
        let pixel = specialized.as_ref().or(pixel);
        let linked = Arc::new(
            LinkedProgram::link_with_stages(
                vertex,
                pixel,
                &declaration,
                &key.stages,
                key.points,
                key.clip,
            )
            .map_err(shader_error)?,
        );
        let cache = &mut self.device_mut(owner)?.linked;
        // Keep a full legacy shader corpus resident. Retire one variant on overflow
        // so creating one more program does not discard every other pipeline.
        if cache.len() >= 4096
            && let Some(old) = cache.keys().next().copied()
        {
            cache.remove(&old);
        }
        cache.insert(key, Arc::clone(&linked));
        Ok(linked)
    }

    pub(super) fn draw_context(
        &mut self,
        graphics: &mut Graphics,
        owner: Handle,
        primitive: Primitive,
    ) -> Result<Option<ProgramDraw>> {
        let device = self.device(owner)?;
        if !device.scene {
            return Err(Error::INVALID_CALL);
        }
        if !device.version.is_ex()
            && matches!(device.state, DeviceStatus::Lost | DeviceStatus::NotReset)
        {
            return Ok(None);
        }
        device.state.check()?;
        let points = primitive == Primitive::PointList;
        let program = self.program(owner, points)?;
        let device = self.device(owner)?;
        let bindings = &device.bindings;
        let primary = self.target_extent(owner)?;
        let viewport = bindings.viewport.validate(primary.width, primary.height)?;
        let scissor = if bindings.scissor_enabled {
            bindings.scissor.map(|rect| {
                rect.intersect(primary.rect())
                    .unwrap_or_else(|| crate::graphics::Rect::new(0, 0, 0, 0))
            })
        } else {
            None
        };
        let target_handles = bindings
            .targets
            .get(..program.color_targets().max(1) as usize)
            .ok_or(Error::NOT_AVAILABLE)?;
        let primary_handle = bindings.targets[0].ok_or(Error::INVALID_CALL)?;
        let samples = self
            .image(primary_handle, owner)?
            .texture(0)?
            .sample_count();
        let mut targets = Vec::with_capacity(target_handles.len());
        for (slot, handle) in target_handles.iter().enumerate() {
            let Some(handle) = handle else {
                // A D3D pixel shader may omit a higher color output; WebGPU can use a hole.
                if slot == 0 {
                    return Err(Error::INVALID_CALL);
                }
                targets.push(None);
                continue;
            };
            let texture = self.image(*handle, owner)?.texture(0)?;
            if texture.sample_count() != samples {
                return Err(Error::INVALID_CALL);
            }
            let desc = texture.desc();
            if desc.width != primary.width
                || desc.height != primary.height
                || !program_color(desc.format)
            {
                return Err(Error::NOT_AVAILABLE);
            }
            if targets.iter().flatten().any(|other| &texture == other) {
                return Err(Error::INVALID_CALL);
            }
            targets.push(Some(texture));
        }
        let mut raster = bindings.raster.clone();
        let depth = if let Some(handle) = bindings.depth {
            let texture = self.image(handle, owner)?.texture(0)?;
            let desc = texture.desc();
            if desc.width != primary.width
                || desc.height != primary.height
                || texture.sample_count() != samples
            {
                return Err(Error::INVALID_CALL);
            }
            Some(texture)
        } else {
            raster.depth_test = false;
            raster.depth_write = false;
            None
        };
        if bindings.stencil_enabled {
            if depth
                .as_ref()
                .is_none_or(|texture| texture.desc().format != PixelFormat::Depth24Stencil8)
            {
                return Err(Error::INVALID_CALL);
            }
            raster.stencil = Some(bindings.stencil);
        }
        if bindings.blend_enabled {
            let operation = bindings.blend_operation;
            let (source, destination) = match bindings.blend_source {
                12 => (5, 6), // BOTHSRCALPHA
                13 => (6, 5), // BOTHINVSRCALPHA
                source => (source, bindings.blend_destination),
            };
            raster.blend = Some(BlendState {
                source,
                destination,
                operation,
            });
        }
        raster.viewport = Some(Viewport {
            x: viewport.x as f32,
            y: viewport.y as f32,
            width: viewport.width as f32,
            height: viewport.height as f32,
            min_depth: viewport.min_depth,
            max_depth: viewport.max_depth,
        });

        let mut textures = Vec::with_capacity(program.samplers().len());
        for sampler in program.samplers() {
            let slot = sampler.slot as usize
                + if sampler.stage == Stage::Vertex {
                    16
                } else {
                    0
                };
            if slot >= bindings.textures.len() {
                return Err(Error::NOT_AVAILABLE);
            }
            let handle = bindings.textures[slot].ok_or(Error::INVALID_CALL)?;
            let image = self.image(handle, owner)?;
            if sampler.dimension != image.dimension() {
                return Err(Error::INVALID_CALL);
            }
            let state = bindings.samplers[slot].validate()?;
            let format = image.levels[0].borrow().desc.format;
            if state.srgb_texture && !program_color(format) {
                return Err(Error::INVALID_CALL);
            }
            let palette = (format == PixelFormat::Indexed8)
                .then(|| device.palettes.get(bindings.current_palette));
            let (base, mipmaps, layers) =
                image.sampled_planes(graphics, state.mip_filter != 0, palette)?;
            if !program_color(base.desc().format)
                && !matches!(base.desc().format, PixelFormat::Rgb565 | PixelFormat::A1)
            {
                return Err(Error::NOT_AVAILABLE);
            }
            state
                .validate_texture(base.desc().format, sampler.stage == Stage::Vertex)
                .map_err(|_| Error::INVALID_CALL)?;
            if std::iter::once(&base).chain(&mipmaps).any(|texture| {
                targets.iter().flatten().any(|target| target == texture)
                    || depth.as_ref() == Some(texture)
            }) {
                return Err(Error::INVALID_CALL);
            }
            textures.push(ProgramTexture {
                srgb: state.srgb_texture,
                stage: sampler.stage,
                slot: sampler.slot,
                mono_kernel: state.convolution().then_some(bindings.mono_kernel),
                texture: base,
                layers,
                mipmaps,
                address_u: state.address_u,
                address_v: state.address_v,
                address_w: state.address_w,
                mag_filter: state.mag_filter,
                min_filter: state.min_filter,
                mip_filter: state.mip_filter,
            });
        }

        let fixed_transform = program
            .uses_fixed_transform()
            .then(|| Arc::clone(&bindings.transforms.combined));
        let occlusion = self.active_occlusion(owner);
        if !occlusion.is_empty()
            && targets.iter().flatten().count() > self.occlusion_color_targets() as usize
        {
            return Err(Error::NOT_AVAILABLE);
        }
        let lighting = program
            .uses_lighting()
            .then(|| Arc::clone(&bindings.lighting.uniform));
        let mut clip_planes = [[0.; 4]; 6];
        if bindings.clipping && bindings.clip_mask != 0 {
            let world = bindings.transforms.get(256)?;
            for (index, dest) in clip_planes.iter_mut().enumerate() {
                if bindings.clip_mask & (1 << index) != 0 {
                    let plane = bindings.clip_planes[index];
                    // Fixed-function equations are in world space. Vertex shaders supply clip-space positions.
                    *dest = if fixed_transform.is_some() {
                        world.map(|row| row.iter().zip(plane).map(|(a, b)| a * b).sum())
                    } else {
                        plane
                    };
                }
            }
        }
        let texture_transforms = program.uses_texture_transforms();
        Ok(Some(ProgramDraw {
            extra_write_masks: bindings.extra_write_masks,
            alpha_blend: (bindings.blend_enabled && bindings.separate_alpha)
                .then_some(bindings.alpha_blend),
            blend_factor: bindings.blend_factor,
            srgb_write: bindings.srgb_write,
            clip_planes,
            points: points.then_some((bindings.points, bindings.transforms.world_view)),
            lighting,
            fog: raster.fog_enabled.then_some(crate::graphics::DrawFog {
                parameters: bindings.fog,
                world_view: bindings.transforms.world_view,
                w_based: bindings.transforms.w_fog,
            }),
            targets,
            depth,
            program,
            streams: Vec::new(),
            indices: None,
            range: 0..0,
            base_vertex: 0,
            instances: 1,
            topology: ProgramTopology::TriangleList,
            state: raster,
            scissor,
            textures,
            vertex_constants: Arc::clone(if texture_transforms {
                &bindings.stages.constants
            } else {
                &bindings.vertex_constants
            }),
            pixel_constants: Arc::clone(if bindings.pixel_shader.is_some() {
                &bindings.pixel_constants
            } else {
                &bindings.stages.constants
            }),
            fixed_transform,
            occlusion,
        }))
    }

    fn require_regular_declaration(&self, owner: Handle) -> Result<()> {
        if let Some(decl) = self.device(owner)?.bindings.declaration
            && self.declaration(owner, decl)?.needs_tessellation()
        {
            return Err(Error::INVALID_CALL);
        }
        Ok(())
    }

    pub(super) fn draw(
        &mut self,
        graphics: &mut Graphics,
        owner: Handle,
        primitive: Primitive,
        start: u32,
        primitive_count: u32,
        indexed: Option<IndexedDraw>,
    ) -> Result<()> {
        self.require_regular_declaration(owner)?;
        if primitive == Primitive::PointList && indexed.is_some() {
            return Err(Error::INVALID_CALL);
        }
        let Some(mut draw) = self.draw_context(graphics, owner, primitive)? else {
            return Ok(());
        };
        let count = primitive.element_count(primitive_count)?;
        if count == 0 {
            return Ok(());
        }
        let end = start.checked_add(count).ok_or(Error::INVALID_CALL)?;
        let mut uses = Vec::new();
        let mut index_handle = None;
        let mut expand = primitive == Primitive::TriangleFan;
        let vertex_range = if let Some(indexed) = indexed {
            let device = self.device(owner)?;
            let handle = device.bindings.indices.ok_or(Error::INVALID_CALL)?;
            let base = if device.version == Version::D3d8 {
                device.bindings.d3d8_base_vertex
            } else {
                indexed.base_vertex
            };
            if device.version == Version::D3d8 && indexed.base_vertex != 0 {
                return Err(Error::INVALID_CALL);
            }
            let dynamic = self.resource(handle, owner)?.usage.has(Usage::DYNAMIC);
            let buffer = self.buffer_mut(handle, owner)?;
            let format = buffer.buffer_type.index_type().ok_or(Error::INVALID_CALL)?;
            let gpu = buffer.resident(graphics)?;
            let (first, last) = buffer.index_range(start..end)?;
            let bound = indexed
                .min_vertex
                .checked_add(indexed.vertex_count)
                .ok_or(Error::INVALID_CALL)?;
            if first < indexed.min_vertex || last >= bound {
                return Err(Error::INVALID_CALL);
            }
            if is_strip(primitive) && last == index_restart(format) {
                expand = true;
            }
            draw.base_vertex = base;
            draw.indices = Some(ProgramIndices {
                buffer: gpu,
                offset: 0,
                format: index_format(format),
            });
            index_handle = Some(handle);
            if dynamic {
                uses.push((handle, start * format.size()..end * format.size()));
            }
            let first = start_vertex(first, base)?;
            let end = start_vertex(last, base)?
                .checked_add(1)
                .ok_or(Error::INVALID_CALL)?;
            first..end
        } else {
            start..end
        };
        let device = self.device(owner)?;
        let frequencies = device.bindings.stream_frequency;
        let streams = device.bindings.streams;
        let repeated = frequencies
            .iter()
            .any(|f| matches!(f, StreamFrequency::RepeatedVertices(_)));
        if repeated
            && (!device.software_processing
                || indexed.is_some()
                || device
                    .bindings
                    .vertex_shader
                    .map(|handle| self.shader(owner, handle))
                    .transpose()?
                    .is_none_or(|s| s.major() != 3))
        {
            return Err(Error::INVALID_CALL);
        }
        let instances = match frequencies[0] {
            StreamFrequency::IndexedInstances(n)
                if indexed.is_some()
                    && !repeated
                    && frequencies[1..]
                        .iter()
                        .any(|v| matches!(v, StreamFrequency::PerInstance(_))) =>
            {
                n
            }
            StreamFrequency::PerVertex
                if frequencies.iter().all(|f| {
                    matches!(
                        f,
                        StreamFrequency::PerVertex | StreamFrequency::RepeatedVertices(_)
                    )
                }) =>
            {
                1
            }
            _ => return Err(Error::INVALID_CALL),
        };
        draw.instances = instances;
        let requirements = required_streams(&draw)?;
        let mut selected = [None; STREAMS];
        for (slot, required) in requirements.into_iter().enumerate() {
            let Some(required) = required else {
                continue;
            };
            let source = streams[slot].ok_or(Error::INVALID_CALL)?;
            let buffer = self.buffer(source.buffer, owner)?;
            if buffer.locked() {
                return Err(Error::INVALID_CALL);
            }
            let frequency = frequencies[slot];
            let range = match frequency {
                StreamFrequency::PerInstance(n) => 0..instances.div_ceil(n),
                StreamFrequency::RepeatedVertices(n) => {
                    vertex_range.start / n..vertex_range.end.div_ceil(n)
                }
                _ => vertex_range.clone(),
            };
            let byte_range = checked_stream_range(source, buffer.size, required, range)?;
            if self
                .resource(source.buffer, owner)?
                .usage
                .has(Usage::DYNAMIC)
            {
                uses.push((source.buffer, byte_range));
            }
            selected[slot] = Some((slot, source, required, frequency));
        }
        for (slot, source, width, frequency) in selected.into_iter().flatten() {
            let buffer = self.buffer_mut(source.buffer, owner)?;
            let expansion = match frequency {
                StreamFrequency::RepeatedVertices(divisor) => Some((start, count, divisor)),
                StreamFrequency::PerInstance(divisor) if divisor > 1 => {
                    Some((0, instances, divisor))
                }
                _ => None,
            };
            let (buffer, offset, stride) = if let Some((first, instances, divisor)) = expansion {
                let (gpu, stride) = buffer.repeat_instances(
                    graphics,
                    InstanceLayout {
                        first,
                        offset: source.offset,
                        stride: source.stride,
                        width,
                        divisor,
                        instances,
                    },
                )?;
                (gpu, 0, stride)
            } else {
                // A software divider is expanded for this draw only. Rebase the ordinary
                // streams to the same draw origin after their byte footprints were checked.
                let offset = source.offset + if repeated { start * source.stride } else { 0 };
                (buffer.resident(graphics)?, offset, source.stride)
            };
            draw.streams.push(ProgramStream {
                slot: slot as u32,
                buffer,
                offset,
                stride,
                per_instance: matches!(frequency, StreamFrequency::PerInstance(_)),
            });
        }

        draw.topology = topology(primitive);
        draw.range = if repeated { 0..count } else { start..end };
        if expand {
            let expanded = if let Some(handle) = index_handle {
                expand_indices(
                    primitive,
                    self.buffer(handle, owner)?.indices(start..end)?,
                    count,
                )?
            } else {
                expand_indices(primitive, draw.range.clone(), count)?
            };
            let (indices, range, topology) = upload_expansion(graphics, expanded, primitive)?;
            draw.indices = Some(indices);
            draw.range = range;
            draw.topology = topology;
        }
        self.publish_draw(graphics, owner, draw, uses)
    }

    pub(super) fn draw_up(
        &mut self,
        graphics: &mut Graphics,
        owner: Handle,
        request: UpDraw,
    ) -> Result<()> {
        self.require_regular_declaration(owner)?;
        let UpDraw {
            primitive,
            primitive_count,
            stride,
            vertices,
            indices,
        } = request;
        if primitive == Primitive::PointList && indices.is_some() {
            return Err(Error::INVALID_CALL);
        }
        let Some(mut draw) = self.draw_context(graphics, owner, primitive)? else {
            return Ok(());
        };
        let count = primitive.element_count(primitive_count)?;
        if count == 0 {
            return Ok(());
        }
        let required = required_streams(&draw)?;
        if required[1..].iter().any(Option::is_some)
            || self
                .device(owner)?
                .bindings
                .stream_frequency
                .iter()
                .any(|freq| *freq != StreamFrequency::PerVertex)
        {
            return Err(Error::INVALID_CALL);
        }
        let indexed = indices.is_some();
        let vertex_count = indices
            .as_ref()
            .map_or(count, |indices| indices.vertex_count);
        let vertex_length = usize::try_from(
            vertex_count
                .checked_mul(stride)
                .ok_or(Error::INVALID_CALL)?,
        )
        .map_err(|_| Error::INVALID_CALL)?;
        if vertices.len() < vertex_length
            || vertex_length > MAX_BUFFER_BYTES as usize
            || !stride.is_multiple_of(4)
            || stride < required[0].unwrap_or(1)
            || stride > 2048
        {
            return Err(Error::INVALID_CALL);
        }
        let mut index_bytes = None;
        let mut index_expansion = None;
        if let Some(indices) = indices {
            let size = indices.index_type.size();
            let bytes = indices
                .bytes
                .get(..count.checked_mul(size).ok_or(Error::INVALID_CALL)? as usize)
                .ok_or(Error::INVALID_CALL)?;
            let values = bytes
                .chunks_exact(size as usize)
                .map(|bytes| read_index(indices.index_type, bytes));
            let limit = indices
                .min_vertex
                .checked_add(indices.vertex_count)
                .ok_or(Error::INVALID_CALL)?;
            let mut restart = false;
            for value in values.clone() {
                if !(indices.min_vertex..limit).contains(&value) {
                    return Err(Error::INVALID_CALL);
                }
                restart |= value == index_restart(indices.index_type);
            }
            draw.base_vertex =
                -i32::try_from(indices.min_vertex).map_err(|_| Error::INVALID_CALL)?;
            if primitive == Primitive::TriangleFan || is_strip(primitive) && restart {
                index_expansion = Some(expand_indices(primitive, values, count)?);
            } else {
                index_bytes = Some((index_format(indices.index_type), bytes.to_vec()));
            }
        } else if primitive == Primitive::TriangleFan {
            index_expansion = Some(expand_indices(primitive, 0..count, count)?);
        }

        // Validate and reserve both transient allocations before publishing either upload.
        let vertex_buffer = graphics.create_buffer(vertex_length as u32)?;
        let index_desc = if let Some(values) = index_expansion {
            let bytes = index_bytes32(values);
            let size = bytes.len() as u32;
            Some((IndexFormat::Uint32, bytes, size / 4, strip_list(primitive)))
        } else {
            index_bytes.map(|(format, bytes)| (format, bytes, count, topology(primitive)))
        };
        let gpu_index = index_desc
            .as_ref()
            .map(|(_, bytes, _, _)| graphics.create_buffer(bytes.len() as u32))
            .transpose()?;
        let vertices = if vertex_length == vertices.len() {
            vertices
        } else {
            vertices[..vertex_length].to_vec()
        };
        graphics.upload_buffer(&vertex_buffer, 0, padded(vertices))?;
        draw.streams.push(ProgramStream {
            slot: 0,
            offset: 0,
            stride,
            buffer: vertex_buffer,
            per_instance: false,
        });
        if let Some(((format, bytes, count, topology), buffer)) = index_desc.zip(gpu_index) {
            graphics.upload_buffer(&buffer, 0, padded(bytes))?;
            draw.indices = Some(ProgramIndices {
                buffer,
                offset: 0,
                format,
            });
            draw.range = 0..count;
            draw.topology = topology;
        } else {
            draw.range = 0..count;
            draw.topology = topology(primitive);
        }
        self.publish_draw(graphics, owner, draw, Vec::new())?;
        self.set_stream(owner, 0, None)?;
        if indexed {
            self.set_indices(owner, None, 0)?;
        }
        Ok(())
    }

    pub(super) fn publish_draw(
        &mut self,
        graphics: &mut Graphics,
        owner: Handle,
        mut draw: ProgramDraw,
        uses: Vec<(Handle, Range<u32>)>,
    ) -> Result<()> {
        if draw.points.is_some() {
            for stream in &mut draw.streams {
                stream.offset = stream
                    .stride
                    .checked_mul(draw.range.start)
                    .and_then(|o| o.checked_add(stream.offset))
                    .ok_or(Error::INVALID_CALL)?;
                stream.per_instance = true;
            }
            draw.instances = draw.range.end - draw.range.start;
            draw.range = 0..6;
            draw.topology = ProgramTopology::TriangleList;
            draw.state.cull_mode = 1;
        }
        graphics.record(Command::ProgramDraw(Box::new(draw)));
        let sequence = graphics.sequence();
        let completed = graphics.completed_sequence();
        for (handle, bytes) in uses {
            if self.resource(handle, owner)?.usage.has(Usage::DYNAMIC) {
                self.buffer_mut(handle, owner)?
                    .mark_used(bytes, sequence, completed);
            }
        }
        self.device_mut(owner)?.last_submission = sequence;
        Ok(())
    }
}

fn float_limit(version: Version, vertex: bool) -> usize {
    match (version, vertex) {
        (Version::D3d8, true) => 96,
        (Version::D3d8, false) => 8,
        (_, true) => 256,
        (_, false) => 224,
    }
}

fn checked_range(start: usize, count: usize, limit: usize) -> Result<Range<usize>> {
    let end = start
        .checked_add(count)
        .filter(|end| *end <= limit)
        .ok_or(Error::INVALID_CALL)?;
    Ok(start..end)
}

fn start_vertex(index: u32, base: i32) -> Result<u32> {
    u32::try_from(i64::from(index) + i64::from(base)).map_err(|_| Error::INVALID_CALL)
}

pub(super) fn program_color(format: PixelFormat) -> bool {
    matches!(
        format,
        PixelFormat::Xrgb8888 | PixelFormat::Argb8888 | PixelFormat::Rgba8888
    )
}

fn required_streams(draw: &ProgramDraw) -> Result<[Option<u32>; STREAMS]> {
    let mut requirements = [None; STREAMS];
    for attribute in draw.program.attributes() {
        let requirement = requirements
            .get_mut(attribute.stream as usize)
            .ok_or(Error::NOT_AVAILABLE)?;
        let end = attribute
            .offset
            .checked_add(attribute.format.size())
            .ok_or(Error::INVALID_CALL)?;
        *requirement = Some(requirement.unwrap_or(0).max(end));
    }
    Ok(requirements)
}

fn checked_stream_range(
    source: StreamSource,
    size: u32,
    element_end: u32,
    vertex_range: Range<u32>,
) -> Result<Range<u32>> {
    if source.stride != 0 && source.stride < element_end || vertex_range.is_empty() {
        return Err(Error::INVALID_CALL);
    }
    let first = source
        .stride
        .checked_mul(vertex_range.start)
        .and_then(|offset| source.offset.checked_add(offset))
        .ok_or(Error::INVALID_CALL)?;
    let last = source
        .stride
        .checked_mul(vertex_range.end - 1)
        .and_then(|offset| source.offset.checked_add(offset))
        .and_then(|offset| offset.checked_add(element_end))
        .filter(|end| *end <= size)
        .ok_or(Error::INVALID_CALL)?;
    Ok(first..last)
}

fn topology(primitive: Primitive) -> ProgramTopology {
    match primitive {
        Primitive::PointList => ProgramTopology::PointList,
        Primitive::LineList => ProgramTopology::LineList,
        Primitive::LineStrip => ProgramTopology::LineStrip,
        Primitive::TriangleList | Primitive::TriangleFan => ProgramTopology::TriangleList,
        Primitive::TriangleStrip => ProgramTopology::TriangleStrip,
    }
}

fn strip_list(primitive: Primitive) -> ProgramTopology {
    if primitive == Primitive::LineStrip {
        ProgramTopology::LineList
    } else {
        ProgramTopology::TriangleList
    }
}

fn is_strip(primitive: Primitive) -> bool {
    matches!(primitive, Primitive::LineStrip | Primitive::TriangleStrip)
}

fn index_format(format: IndexType) -> IndexFormat {
    match format {
        IndexType::Uint16 => IndexFormat::Uint16,
        IndexType::Uint32 => IndexFormat::Uint32,
    }
}

fn read_index(format: IndexType, bytes: &[u8]) -> u32 {
    match format {
        IndexType::Uint16 => u32::from(u16::from_le_bytes([bytes[0], bytes[1]])),
        IndexType::Uint32 => u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
    }
}

fn index_restart(format: IndexType) -> u32 {
    match format {
        IndexType::Uint16 => u16::MAX.into(),
        IndexType::Uint32 => u32::MAX,
    }
}

fn expand_indices(
    primitive: Primitive,
    mut input: impl Iterator<Item = u32>,
    count: u32,
) -> Result<Vec<u32>> {
    let length = if primitive == Primitive::LineStrip {
        count.saturating_sub(1).checked_mul(2)
    } else {
        count.saturating_sub(2).checked_mul(3)
    }
    .ok_or(Error::INVALID_CALL)?;
    if length > MAX_BUFFER_BYTES / 4 {
        return Err(Error::OUT_OF_VIDEO_MEMORY);
    }
    let mut output = Vec::new();
    output
        .try_reserve_exact(length as usize)
        .map_err(|_| Error::OUT_OF_VIDEO_MEMORY)?;
    let first = input.next().ok_or(Error::INVALID_CALL)?;
    if primitive == Primitive::LineStrip {
        let mut left = first;
        for right in input {
            output.extend([left, right]);
            left = right;
        }
        return Ok(output);
    }
    let mut a = first;
    let mut b = input.next().ok_or(Error::INVALID_CALL)?;
    for (index, c) in input.enumerate() {
        if primitive == Primitive::TriangleStrip {
            if index & 1 == 0 {
                output.extend([a, b, c]);
            } else {
                output.extend([b, a, c]);
            }
            a = b;
        } else {
            output.extend([first, b, c]);
        }
        b = c;
    }
    Ok(output)
}

fn index_bytes32(indices: Vec<u32>) -> Vec<u8> {
    indices.into_iter().flat_map(u32::to_le_bytes).collect()
}

fn padded(mut bytes: Vec<u8>) -> Vec<u8> {
    bytes.resize(bytes.len().next_multiple_of(4), 0);
    bytes
}

fn upload_expansion(
    graphics: &mut Graphics,
    expanded: Vec<u32>,
    primitive: Primitive,
) -> Result<(ProgramIndices, Range<u32>, ProgramTopology)> {
    let count = expanded.len() as u32;
    let buffer = graphics.create_buffer(count * 4)?;
    graphics.upload_buffer(&buffer, 0, index_bytes32(expanded))?;
    Ok((
        ProgramIndices {
            buffer,
            offset: 0,
            format: IndexFormat::Uint32,
        },
        0..count,
        strip_list(primitive),
    ))
}

pub(super) fn fvf_declaration(fvf: u32) -> Result<VertexDeclaration> {
    use SemanticUsage::*;
    use VertexFormat::*;
    if fvf & 0xf001 != 0 {
        return Err(Error::INVALID_CALL);
    }
    let (position, format) = match fvf & 0x00e {
        0x002 => (Position, Float3),
        0x004 => (PositionT, Float4),
        _ => return Err(Error::NOT_AVAILABLE),
    };
    let mut offset = 0;
    let mut elements = Vec::new();
    let mut add = |usage, index, format: VertexFormat| {
        elements.push(VertexElement {
            stream: 0,
            offset,
            format,
            semantic: Semantic { usage, index },
            register: None,
        });
        offset += format.size();
    };
    add(position, 0, format);
    if fvf & 0x010 != 0 {
        if position == PositionT {
            return Err(Error::INVALID_CALL);
        }
        add(Normal, 0, Float3);
    }
    if fvf & 0x020 != 0 {
        add(PointSize, 0, Float1);
    }
    if fvf & 0x040 != 0 {
        add(SemanticUsage::Color, 0, VertexFormat::Color);
    }
    if fvf & 0x080 != 0 {
        add(SemanticUsage::Color, 1, VertexFormat::Color);
    }
    let count = (fvf >> 8) & 15;
    if count > 8 {
        return Err(Error::INVALID_CALL);
    }
    for index in 0..count {
        let format = [Float2, Float3, Float4, Float1][((fvf >> (16 + index * 2)) & 3) as usize];
        add(TexCoord, index as u8, format);
    }
    VertexDeclaration::from_elements(elements).map_err(shader_error)
}
