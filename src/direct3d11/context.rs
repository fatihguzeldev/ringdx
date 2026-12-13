use super::{
    AttachmentState, Buffer, BufferBind, ClassInstance, DepthStencilView, Device, Error,
    FeatureLevel, ImmediateContext, InputLayout, PixelShader, RenderTargetView, Result,
    VertexShader, resources::BufferStorage, shader::LayoutState,
};
use crate::{
    dxgi::KeyedState,
    graphics::{
        Cull, DeviceLimits, Image,
        modern::InputTopology,
        modern::{BufferData, BufferMemory, COLOR_TARGET_SLOTS, RASTER_REGION_SLOTS, Viewport},
        programmable::{Assembly, IndexWidth},
    },
    shaders::{
        ShaderStage,
        dxbc::{self, ResourceStage},
    },
};
use std::{
    cell::{Cell, OnceCell, RefCell},
    rc::{Rc, Weak},
};

mod draw;
pub(super) use draw::range as draw_range;
mod om_uav;
pub(super) use om_uav::{OutputTargets, OutputUavRange};
pub use om_uav::{OutputUav, OutputUavSlot};
mod output;
pub use output::{
    BlendDesc, BlendState, BlendTargetsDesc, ConservativeRasterizationMode, DepthStencilDesc,
    DepthStencilState, RasterizerDesc, RasterizerOptions, RasterizerState,
};
mod sampling;

pub(super) const VERTEX_SLOTS: usize = 32;
pub(super) const CONSTANT_SLOTS: usize = 14;

pub(super) struct ContextState {
    pub(super) queue: super::fence::ImmediateQueue,
    pub(super) bindings: RefCell<Bindings>,
    pub(super) active_context: RefCell<Option<Rc<super::revision1::SavedContext>>>,
    pub(super) replay_level: Cell<Option<Option<FeatureLevel>>>,
    pub(super) annotation_depth: Cell<usize>,
    keyed_resources: RefCell<Vec<Weak<KeyedState>>>,
    pub(super) samplers: super::sampler::SamplerCache,
    output_states: output::StateObjects,
    pub(super) limits: DeviceLimits,
    programs: RefCell<Vec<draw::ProgramVariant>>,
    null_vertex_data: OnceCell<Rc<[u8]>>,
    null_index_data: RefCell<Option<crate::graphics::modern::BufferMemory>>,
    pub(super) query_order: RefCell<super::queries::QueryOrder>,
    pub(super) occlusion: RefCell<Rc<Vec<crate::graphics::modern::BufferMemory>>>,
    pub(super) counted_occlusion: RefCell<Rc<Vec<crate::graphics::modern::BufferMemory>>>,
    pub(super) pipeline_statistics: RefCell<Option<Rc<Vec<crate::graphics::modern::BufferMemory>>>>,
    pub(super) stream_output_queries:
        RefCell<Rc<Vec<crate::graphics::modern::StreamOutputQueryScope>>>,
}

impl ContextState {
    pub(super) fn new(limits: DeviceLimits) -> Self {
        Self {
            queue: Default::default(),
            bindings: RefCell::default(),
            active_context: RefCell::default(),
            replay_level: Cell::default(),
            annotation_depth: Cell::default(),
            keyed_resources: RefCell::default(),
            samplers: Default::default(),
            output_states: Default::default(),
            limits,
            programs: RefCell::default(),
            null_vertex_data: OnceCell::default(),
            null_index_data: RefCell::default(),
            query_order: RefCell::default(),
            occlusion: RefCell::default(),
            counted_occlusion: RefCell::default(),
            pipeline_statistics: RefCell::default(),
            stream_output_queries: RefCell::default(),
        }
    }

    pub(super) fn update(&self, change: impl FnOnce(&mut Bindings) -> bool) {
        let mut bindings = self.bindings.borrow_mut();
        if change(&mut bindings) {
            bindings.prepared = None;
        }
    }

    pub(super) fn track_keyed(&self, backing: &Rc<KeyedState>) -> Result<()> {
        let mut resources = self.keyed_resources.borrow_mut();
        resources.retain(|resource| resource.strong_count() != 0);
        if resources
            .iter()
            .all(|resource| resource.as_ptr() != Rc::as_ptr(backing))
        {
            resources.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
            resources.push(Rc::downgrade(backing));
        }
        Ok(())
    }

    pub(super) fn unbind_shared_image(&self, image: &Image) {
        self.update(|bindings| {
            let mut changed = bindings.resources.unbind_if(|view| view.covers(image));
            bindings
                .compute
                .unbind_texture_if(|view| view.covers(image));
            bindings.compute.unbind_texture_output_image(image);
            changed |= bindings.om.unbind_texture_image(image);
            for target in bindings
                .targets
                .iter_mut()
                .chain(std::iter::once(&mut bindings.depth))
            {
                if target.as_ref().is_some_and(|target| {
                    target.images().iter().any(|bound| bound.id() == image.id())
                }) {
                    *target = None;
                    changed = true;
                }
            }
            changed
        });
    }

    pub(super) fn texture_mapped(&self, image: &Image) {
        self.update(|bindings| bindings.resources.uses_texture(image));
    }

    pub(super) fn unbind_offered_buffer(&self, resource: &Rc<BufferStorage>) {
        self.update(|state| {
            state.unbind_input_buffer(resource);
            state.unbind_buffer_attachments(resource);
            state.unbind_stream_output(resource);
            state.compute.unbind_buffer(resource);
            state.om.unbind_buffer(resource);
            for slot in state.constants.iter_mut().flatten() {
                if slot
                    .as_ref()
                    .is_some_and(|binding| binding.resource.same_backing(resource))
                {
                    *slot = None;
                }
            }
            true
        });
    }

    pub(super) fn buffer_updated(&self, resource: &Rc<BufferStorage>) {
        self.update(|bindings| {
            bindings.resources.uses_buffer(resource)
                || bindings
                    .vertex
                    .iter()
                    .flatten()
                    .any(|bound| bound.resource.same_backing(resource))
                || bindings
                    .index
                    .as_ref()
                    .is_some_and(|bound| bound.resource.same_backing(resource))
                || bindings
                    .constants
                    .iter()
                    .flatten()
                    .flatten()
                    .any(|bound| bound.resource.same_backing(resource))
        });
    }
}

impl Drop for ContextState {
    fn drop(&mut self) {
        for backing in self
            .keyed_resources
            .get_mut()
            .iter()
            .filter_map(Weak::upgrade)
        {
            backing.owner_retired();
        }
    }
}

#[derive(Clone, Default)]
pub(super) struct Bindings {
    // Only external child handles retain the device. The context keeps their storage alive.
    targets: [Option<Rc<AttachmentState>>; COLOR_TARGET_SLOTS],
    depth: Option<Rc<AttachmentState>>,
    pub(super) om: om_uav::OutputUavs,
    resources: sampling::ResourceBindings,
    pub(super) compute: super::compute::ComputeBindings,
    pub(super) geometry: super::geometry::GeometryBindings,
    pub(super) predication: super::queries::Predication,
    pub(super) tessellation: super::tessellation::TessellationBindings,
    pub(super) stream_outputs: [Option<Rc<BufferStorage>>; 4],
    output: output::OutputBindings,
    vertex: [Option<VertexBinding>; VERTEX_SLOTS],
    index: Option<IndexBinding>,
    pub(super) constants: [[Option<ConstantBinding>; CONSTANT_SLOTS]; 6],
    viewports: Rc<[Viewport]>,
    pub(super) topology: Option<InputTopology>,
    cull: Option<Cull>,
    vertex_shader: Option<super::class_linkage::BoundShader<dxbc::Shader>>,
    pixel_shader: Option<super::class_linkage::BoundShader<dxbc::Shader>>,
    layout: Option<Rc<LayoutState>>,
    prepared: Option<Rc<draw::PreparedDraw>>,
}

impl Bindings {
    pub(super) fn unbind_offered(&mut self) {
        self.resources.unbind_offered();
        self.compute.unbind_offered();
        self.om.unbind_offered();
        for target in self
            .targets
            .iter_mut()
            .chain(std::iter::once(&mut self.depth))
        {
            if target.as_ref().is_some_and(|target| target.is_offered()) {
                *target = None;
            }
        }
        for buffer in &mut self.stream_outputs {
            if buffer.as_ref().is_some_and(|buffer| buffer.is_offered()) {
                *buffer = None;
            }
        }
        for binding in &mut self.vertex {
            if binding
                .as_ref()
                .is_some_and(|binding| binding.resource.is_offered())
            {
                *binding = None;
            }
        }
        if self
            .index
            .as_ref()
            .is_some_and(|binding| binding.resource.is_offered())
        {
            self.index = None;
        }
        for binding in self.constants.iter_mut().flatten() {
            if binding
                .as_ref()
                .is_some_and(|binding| binding.resource.is_offered())
            {
                *binding = None;
            }
        }
        self.discard_prepared();
    }

    pub(super) fn texture_output_overlaps(&self, view: &super::texture::ViewState) -> bool {
        self.compute.writes_texture(view)
            || self.om.writes_texture(view)
            || self
                .targets
                .iter()
                .flatten()
                .chain(self.depth.iter())
                .any(|target| target.writes_view(view))
    }

    pub(super) fn unbind_for_compute_write(&mut self, view: &super::compute::TypedView) {
        let overlaps = |resource: &super::texture::ViewState| view.overlaps_resource(resource);
        let mut changed = self.resources.unbind_if(overlaps);
        for target in self
            .targets
            .iter_mut()
            .chain(std::iter::once(&mut self.depth))
        {
            if target
                .as_ref()
                .is_some_and(|target| view.overlaps_attachment(target))
            {
                *target = None;
                changed = true;
            }
        }
        if changed {
            self.prepared = None;
        }
        self.compute.unbind_texture_if(overlaps);
    }

    pub(super) fn streams_to(&self, resource: &Rc<BufferStorage>) -> bool {
        self.stream_outputs
            .iter()
            .flatten()
            .any(|target| target.same_backing(resource))
    }

    pub(super) fn writes_buffer(&self, resource: &Rc<BufferStorage>) -> bool {
        self.compute.writes_buffer(resource)
            || self.om.writes_buffer(resource)
            || self.streams_to(resource)
            || self.targets.iter().flatten().any(|target| {
                target
                    .buffer()
                    .is_some_and(|target| target.owner.same_backing(resource))
            })
    }

    pub(super) fn unbind_buffer_attachments(&mut self, resource: &Rc<BufferStorage>) {
        let mut changed = false;
        for target in &mut self.targets {
            if target
                .as_ref()
                .and_then(|target| target.buffer())
                .is_some_and(|target| target.owner.same_backing(resource))
            {
                *target = None;
                changed = true;
            }
        }
        if changed {
            self.discard_prepared();
        }
    }

    pub(super) fn unbind_stream_output(&mut self, resource: &Rc<BufferStorage>) {
        let mut changed = false;
        for stream in &mut self.stream_outputs {
            if stream
                .as_ref()
                .is_some_and(|buffer| buffer.same_backing(resource))
            {
                *stream = None;
                changed = true;
            }
        }
        if changed {
            self.discard_prepared();
        }
    }

    pub(super) fn unbind_input_buffer(&mut self, resource: &Rc<BufferStorage>) {
        let mut changed = self.resources.unbind_buffer(resource);
        for vertex in &mut self.vertex {
            if vertex
                .as_ref()
                .is_some_and(|binding| binding.resource.same_backing(resource))
            {
                *vertex = None;
                changed = true;
            }
        }
        if self
            .index
            .as_ref()
            .is_some_and(|binding| binding.resource.same_backing(resource))
        {
            self.index = None;
            changed = true;
        }
        if changed {
            self.discard_prepared();
        }
    }

    pub(super) fn discard_prepared(&mut self) {
        self.prepared = None;
    }
}

#[derive(Clone)]
struct VertexBinding {
    resource: Rc<BufferStorage>,
    stride: u32,
    offset: u32,
}

#[derive(Clone)]
struct IndexBinding {
    resource: Rc<BufferStorage>,
    format: IndexWidth,
    offset: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConstantStage {
    Vertex,
    Pixel,
    Geometry,
    Hull,
    Domain,
    Compute,
}

impl From<ShaderStage> for ConstantStage {
    fn from(stage: ShaderStage) -> Self {
        match stage {
            ShaderStage::Vertex => Self::Vertex,
            ShaderStage::Pixel => Self::Pixel,
        }
    }
}

#[derive(Clone)]
pub(super) struct ConstantBinding {
    resource: Rc<BufferStorage>,
    range: Option<[u32; 2]>,
    view: Option<BufferMemory>,
}

impl ConstantBinding {
    pub(super) fn draw_data(&self) -> Result<BufferData> {
        match &self.view {
            Some(_) => self.memory().map(BufferData::Device),
            None => self.resource.draw_data(),
        }
    }

    pub(super) fn memory(&self) -> Result<BufferMemory> {
        if self.resource.is_mapped() {
            return Err(Error::INVALID_CALL);
        }
        Ok(self
            .view
            .as_ref()
            .unwrap_or_else(|| self.resource.binding())
            .clone())
    }
}

fn stage_index(stage: ShaderStage) -> usize {
    match stage {
        ShaderStage::Vertex => 0,
        ShaderStage::Pixel => 1,
    }
}

impl ImmediateContext {
    pub fn set_render_target(&self, target: Option<&RenderTargetView>) -> Result<()> {
        self.set_render_targets(target, None)
    }

    pub fn set_render_targets(
        &self,
        target: Option<&RenderTargetView>,
        depth: Option<&DepthStencilView>,
    ) -> Result<()> {
        match target {
            Some(target) => self.set_render_target_slots(&[Some(target)], depth),
            None => self.set_render_target_slots(&[], depth),
        }
    }

    pub fn set_render_target_slots(
        &self,
        targets: &[Option<&RenderTargetView>],
        depth: Option<&DepthStencilView>,
    ) -> Result<()> {
        self.set_output_merger(Some((targets, depth)), None)
    }

    fn validate_render_target_slots(
        &self,
        targets: &[Option<&RenderTargetView>],
        depth: Option<&DepthStencilView>,
    ) -> Result<()> {
        self.0.dxgi_device().check_live()?;
        let level = self.execution_feature_level();
        let backend_limit = self.context_state().limits.render_targets;
        let limit = level.map_or(backend_limit, |level| {
            backend_limit.min(level.minimum_limits().render_targets)
        });
        if targets.len() > COLOR_TARGET_SLOTS
            || targets.iter().skip(limit as usize).any(Option::is_some)
            || targets
                .iter()
                .flatten()
                .any(|view| !self.0.same_object(&view.0))
            || depth.is_some_and(|view| !self.0.same_object(&view.0))
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        if targets
            .iter()
            .flatten()
            .map(|target| &target.1)
            .chain(depth.map(|depth| &depth.1))
            .any(|view| view.is_offered())
        {
            return Err(Error::INVALID_CALL);
        }
        let first_target = targets.iter().flatten().next().copied();
        let common = first_target
            .map(|view| &view.1)
            .or(depth.map(|view| &view.1));
        if depth.is_some()
            && first_target
                .and_then(|target| target.1.texture())
                .is_some_and(|target| target.array_size() != 1)
            && level.is_some_and(|level| level <= FeatureLevel::Level9_3)
        {
            return Err(Error::UNSUPPORTED);
        }
        if depth.is_some() && first_target.is_some_and(|target| target.1.buffer().is_some()) {
            return Err(Error::INVALID_ARGUMENT);
        }
        for (index, view) in targets.iter().enumerate() {
            if let Some(view) = view
                && (targets[..index]
                    .iter()
                    .flatten()
                    .any(|earlier| earlier.1.overlaps(&view.1))
                    || first_target.is_some_and(|first| {
                        first.1.dimension != view.1.dimension
                            || first.1.buffer().is_some() != view.1.buffer().is_some()
                    }))
            {
                return Err(Error::INVALID_ARGUMENT);
            }
        }
        if let Some(common) = common
            && targets
                .iter()
                .flatten()
                .map(|view| &view.1)
                .chain(depth.map(|view| &view.1))
                .any(|view| {
                    let image = view.image();
                    image.bounds() != common.image().bounds()
                        || image.sample_count() != common.image().sample_count()
                        || view.images().len() != common.images().len()
                        || image.sample_count() > 1
                            && view.sample_pattern() != common.sample_pattern()
                })
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(())
    }

    pub fn render_target(&self) -> Option<RenderTargetView> {
        self.render_targets().0
    }

    pub fn render_targets(&self) -> (Option<RenderTargetView>, Option<DepthStencilView>) {
        let bound = self.context_state().bindings.borrow();
        (
            bound.targets[0]
                .as_ref()
                .map(|target| RenderTargetView(self.0.clone(), target.clone())),
            bound
                .depth
                .as_ref()
                .map(|depth| DepthStencilView(self.0.clone(), depth.clone())),
        )
    }

    pub fn render_target_slots(
        &self,
    ) -> (
        [Option<RenderTargetView>; COLOR_TARGET_SLOTS],
        Option<DepthStencilView>,
    ) {
        let bound = self.context_state().bindings.borrow();
        (
            std::array::from_fn(|slot| {
                bound.targets[slot]
                    .as_ref()
                    .map(|target| RenderTargetView(self.0.clone(), target.clone()))
            }),
            bound
                .depth
                .as_ref()
                .map(|depth| DepthStencilView(self.0.clone(), depth.clone())),
        )
    }

    pub fn set_vertex_buffer(
        &self,
        slot: u32,
        buffer: Option<&Buffer>,
        stride: u32,
        offset: u32,
    ) -> Result<()> {
        let state = self.context_state();
        let resource = self.bind_buffer(buffer, BufferBind::VERTEX)?;
        let slots = self
            .execution_feature_level()
            .map_or(VERTEX_SLOTS, |level| {
                level.minimum_limits().streams as usize
            });
        if slot as usize >= slots || resource.is_some() && stride > state.limits.stride {
            return Err(Error::INVALID_ARGUMENT);
        }
        let binding = resource.map(|resource| VertexBinding {
            resource,
            stride,
            offset,
        });
        state.update(|bindings| {
            let binding = binding.filter(|item| !bindings.writes_buffer(&item.resource));
            replace(&mut bindings.vertex[slot as usize], binding, |a, b| {
                a.stride == b.stride && a.offset == b.offset && Rc::ptr_eq(&a.resource, &b.resource)
            })
        });
        Ok(())
    }

    pub fn vertex_buffer(&self, slot: u32) -> Option<(Buffer, u32, u32)> {
        let bindings = self.context_state().bindings.borrow();
        let bound = bindings.vertex.get(slot as usize)?.as_ref()?;
        Some((
            Buffer(self.0.clone(), bound.resource.clone()),
            bound.stride,
            bound.offset,
        ))
    }

    pub fn set_index_buffer(
        &self,
        buffer: Option<&Buffer>,
        format: IndexWidth,
        offset: u32,
    ) -> Result<()> {
        let resource = self.bind_buffer(buffer, BufferBind::INDEX)?;
        if resource.is_some()
            && format == IndexWidth::U32
            && self.execution_feature_level() == Some(FeatureLevel::Level9_1)
        {
            return Err(Error::UNSUPPORTED);
        }
        let alignment = match format {
            IndexWidth::U16 => 2,
            IndexWidth::U32 => 4,
        };
        if resource.as_ref().is_some_and(|resource| {
            offset > resource.desc.byte_width || !offset.is_multiple_of(alignment)
        }) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let binding = resource.map(|resource| IndexBinding {
            resource,
            format,
            offset,
        });
        self.context_state().update(|bindings| {
            let binding = binding.filter(|item| !bindings.writes_buffer(&item.resource));
            replace(&mut bindings.index, binding, |a, b| {
                a.format == b.format && a.offset == b.offset && Rc::ptr_eq(&a.resource, &b.resource)
            })
        });
        Ok(())
    }

    pub fn index_buffer(&self) -> Option<(Buffer, IndexWidth, u32)> {
        let bindings = self.context_state().bindings.borrow();
        let bound = bindings.index.as_ref()?;
        Some((
            Buffer(self.0.clone(), bound.resource.clone()),
            bound.format,
            bound.offset,
        ))
    }

    pub fn set_constant_buffer(
        &self,
        stage: ShaderStage,
        slot: u32,
        buffer: Option<&Buffer>,
    ) -> Result<()> {
        self.set_constant_buffer_range(stage.into(), slot, buffer, None)
    }

    pub fn constant_buffer(&self, stage: ShaderStage, slot: u32) -> Option<Buffer> {
        self.constant_buffer_range(stage.into(), slot)
            .map(|(buffer, _)| buffer)
    }

    pub fn set_constant_buffer_range(
        &self,
        stage: ConstantStage,
        slot: u32,
        buffer: Option<&Buffer>,
        range: Option<[u32; 2]>,
    ) -> Result<()> {
        self.check_constant_buffer_range(stage, slot, buffer, range)?;
        let range = buffer.and(range);
        self.context_state().update(|bindings| {
            let destination = &mut bindings.constants[stage as usize][slot as usize];
            if match (destination.as_ref(), buffer) {
                (None, None) => true,
                (Some(old), Some(new)) => Rc::ptr_eq(&old.resource, &new.1) && old.range == range,
                _ => false,
            } {
                return false;
            }
            *destination = buffer.map(|buffer| ConstantBinding {
                resource: buffer.1.clone(),
                range,
                view: range.map(|[first, count]| {
                    buffer
                        .1
                        .binding()
                        .range_view(first.saturating_mul(16), count * 16)
                }),
            });
            stage != ConstantStage::Compute
        });
        Ok(())
    }

    pub(in crate::direct3d11) fn check_constant_buffer_range(
        &self,
        stage: ConstantStage,
        slot: u32,
        buffer: Option<&Buffer>,
        range: Option<[u32; 2]>,
    ) -> Result<()> {
        self.0.dxgi_device().check_live()?;
        if stage == ConstantStage::Compute {
            self.check_compute()?;
        }
        if slot >= CONSTANT_SLOTS as u32
            || buffer.is_some_and(|buffer| {
                !self.0.same_object(&buffer.0) || buffer.desc().bind != BufferBind::CONSTANT
            })
            || range.is_some_and(|[first, count]| {
                !first.is_multiple_of(16) || !count.is_multiple_of(16) || count > 4096
            })
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        if buffer.is_some_and(|buffer| buffer.1.is_offered()) {
            return Err(Error::INVALID_CALL);
        }
        Ok(())
    }

    pub fn constant_buffer_range(
        &self,
        stage: ConstantStage,
        slot: u32,
    ) -> Option<(Buffer, [u32; 2])> {
        let bindings = self.context_state().bindings.borrow();
        let binding = bindings.constants[stage as usize]
            .get(slot as usize)?
            .as_ref()?;
        Some((
            Buffer(self.0.clone(), binding.resource.clone()),
            binding.range.unwrap_or([0, 4096]),
        ))
    }

    fn bind_buffer(
        &self,
        buffer: Option<&Buffer>,
        flags: BufferBind,
    ) -> Result<Option<Rc<BufferStorage>>> {
        self.0.dxgi_device().check_live()?;
        if buffer.is_some_and(|buffer| {
            !self.0.same_object(&buffer.0) || !buffer.desc().bind.contains(flags)
        }) {
            return Err(Error::INVALID_ARGUMENT);
        }
        if buffer.is_some_and(|buffer| buffer.1.is_offered()) {
            return Err(Error::INVALID_CALL);
        }
        Ok(buffer.map(|buffer| buffer.1.clone()))
    }

    pub fn set_viewport(&self, viewport: Option<Viewport>) -> Result<()> {
        self.set_viewports(viewport.as_slice())
    }

    pub fn set_viewports(&self, viewports: &[Viewport]) -> Result<()> {
        self.0.dxgi_device().check_live()?;
        let level = self.execution_feature_level();
        let (min, max) = match level {
            Some(level) if level <= FeatureLevel::Level9_3 => (0.0, 16_383.0),
            Some(level) if level <= FeatureLevel::Level10_1 => (-16_384.0, 16_383.0),
            _ => (-32_768.0, 32_767.0),
        };
        if viewports.len() > self.raster_region_slots()
            || viewports.iter().any(|viewport| {
                ![
                    viewport.x,
                    viewport.y,
                    viewport.width,
                    viewport.height,
                    viewport.near,
                    viewport.far,
                ]
                .into_iter()
                .all(f32::is_finite)
                    || viewport.x < min
                    || viewport.y < min
                    || viewport.width < 0.0
                    || viewport.height < 0.0
                    || viewport.x + viewport.width > max
                    || viewport.y + viewport.height > max
                    || viewport.near < 0.0
                    || viewport.far > 1.0
                    || viewport.near > viewport.far
            })
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.context_state().update(|bindings| {
            let bound = &mut bindings.viewports;
            if bound.len() == viewports.len()
                && bound
                    .iter()
                    .zip(viewports)
                    .all(|(old, new)| old.bits() == new.bits())
            {
                return false;
            }
            *bound = Rc::from(viewports);
            true
        });
        Ok(())
    }

    pub fn viewport(&self) -> Option<Viewport> {
        self.context_state()
            .bindings
            .borrow()
            .viewports
            .first()
            .copied()
    }

    pub fn viewports(&self) -> Rc<[Viewport]> {
        self.context_state().bindings.borrow().viewports.clone()
    }

    fn raster_region_slots(&self) -> usize {
        if self
            .execution_feature_level()
            .is_some_and(|level| level <= FeatureLevel::Level9_3)
        {
            1
        } else {
            RASTER_REGION_SLOTS
        }
    }

    pub fn set_topology(&self, topology: Option<Assembly>) -> Result<()> {
        self.0.dxgi_device().check_live()?;
        self.context_state().update(|bindings| {
            replace(
                &mut bindings.topology,
                topology.map(InputTopology::Regular),
                PartialEq::eq,
            )
        });
        Ok(())
    }

    pub(super) fn input_topology(&self) -> Option<InputTopology> {
        self.context_state().bindings.borrow().topology
    }

    pub fn topology(&self) -> Option<Assembly> {
        match self.input_topology() {
            Some(InputTopology::Regular(topology)) => Some(topology),
            _ => None,
        }
    }

    pub fn set_adjacency_topology(&self, topology: Option<super::Adjacency>) -> Result<()> {
        self.0.dxgi_device().check_live()?;
        if topology.is_some()
            && self
                .execution_feature_level()
                .is_some_and(|level| level < super::FeatureLevel::Level10_0)
        {
            return Err(Error::UNSUPPORTED);
        }
        self.context_state().update(|bindings| {
            replace(
                &mut bindings.topology,
                topology.map(InputTopology::Adjacency),
                PartialEq::eq,
            )
        });
        Ok(())
    }

    pub fn adjacency_topology(&self) -> Option<super::Adjacency> {
        match self.input_topology() {
            Some(InputTopology::Adjacency(topology)) => Some(topology),
            _ => None,
        }
    }

    pub fn set_cull_mode(&self, cull: Cull) -> Result<()> {
        self.0.dxgi_device().check_live()?;
        self.context_state()
            .update(|bindings| replace(&mut bindings.cull, Some(cull), PartialEq::eq));
        Ok(())
    }

    pub fn cull_mode(&self) -> Cull {
        let bindings = self.context_state().bindings.borrow();
        bindings.cull.unwrap_or_else(|| {
            bindings
                .output
                .rasterizer
                .as_ref()
                .map_or(Cull::CounterClockwise, |state| state.desc.cull)
        })
    }

    pub fn set_vertex_shader(&self, shader: Option<&VertexShader>) -> Result<()> {
        self.set_vertex_shader_classes(shader, &[])
    }

    pub fn set_vertex_shader_classes(
        &self,
        shader: Option<&VertexShader>,
        instances: &[super::ClassInstance],
    ) -> Result<()> {
        self.set_shader(
            shader.map(|shader| (&shader.0, &shader.1)),
            instances,
            |bindings| &mut bindings.vertex_shader,
        )
    }

    pub fn vertex_shader(&self) -> Option<VertexShader> {
        Some(VertexShader(
            self.0.clone(),
            self.context_state()
                .bindings
                .borrow()
                .vertex_shader
                .as_ref()?
                .original
                .clone(),
        ))
    }

    pub fn set_pixel_shader(&self, shader: Option<&PixelShader>) -> Result<()> {
        self.set_pixel_shader_classes(shader, &[])
    }

    pub fn set_pixel_shader_classes(
        &self,
        shader: Option<&PixelShader>,
        instances: &[super::ClassInstance],
    ) -> Result<()> {
        self.set_shader(
            shader.map(|shader| (&shader.0, &shader.1)),
            instances,
            |bindings| &mut bindings.pixel_shader,
        )
    }

    pub fn pixel_shader(&self) -> Option<PixelShader> {
        Some(PixelShader(
            self.0.clone(),
            self.context_state()
                .bindings
                .borrow()
                .pixel_shader
                .as_ref()?
                .original
                .clone(),
        ))
    }

    pub(super) fn set_shader<T>(
        &self,
        shader: Option<(&Device, &Rc<super::class_linkage::ShaderProgram<T>>)>,
        instances: &[super::ClassInstance],
        slot: impl FnOnce(&mut Bindings) -> &mut Option<super::class_linkage::BoundShader<T>>,
    ) -> Result<()> {
        use super::class_linkage::{BoundShader, ShaderProgram};

        let shader = ShaderProgram::bind(&self.0, shader, instances)?;
        self.context_state()
            .update(|bindings| replace(slot(bindings), shader, BoundShader::same));
        Ok(())
    }

    pub fn shader_classes(&self, stage: ResourceStage) -> Vec<ClassInstance> {
        use ResourceStage::*;
        let bindings = self.context_state().bindings.borrow();
        let instance_list = |binding: Option<Vec<ClassInstance>>| binding.unwrap_or_default();
        instance_list(match stage {
            Vertex => bindings
                .vertex_shader
                .as_ref()
                .map(|shader| shader.instances(&self.0)),
            Pixel => bindings
                .pixel_shader
                .as_ref()
                .map(|shader| shader.instances(&self.0)),
            Geometry => bindings
                .geometry
                .shader
                .as_ref()
                .map(|shader| shader.instances(&self.0)),
            Hull => bindings
                .tessellation
                .hull
                .as_ref()
                .map(|shader| shader.instances(&self.0)),
            Domain => bindings
                .tessellation
                .domain
                .as_ref()
                .map(|shader| shader.instances(&self.0)),
            Compute => bindings
                .compute
                .shader
                .as_ref()
                .map(|shader| shader.instances(&self.0)),
        })
    }

    pub fn set_input_layout(&self, layout: Option<&InputLayout>) -> Result<()> {
        self.0.dxgi_device().check_live()?;
        if layout.is_some_and(|layout| !self.0.same_object(&layout.0)) {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.context_state().update(|bindings| {
            replace(
                &mut bindings.layout,
                layout.map(|layout| layout.1.clone()),
                Rc::ptr_eq,
            )
        });
        Ok(())
    }

    pub fn input_layout(&self) -> Option<InputLayout> {
        Some(InputLayout(
            self.0.clone(),
            self.context_state().bindings.borrow().layout.clone()?,
        ))
    }

    pub fn clear_state(&self) -> Result<()> {
        self.0.dxgi_device().check_live()?;
        *self.context_state().bindings.borrow_mut() = Bindings::default();
        Ok(())
    }
}

pub(super) fn replace<T>(
    current: &mut Option<T>,
    replacement: Option<T>,
    same: impl FnOnce(&T, &T) -> bool,
) -> bool {
    match (current.as_ref(), replacement.as_ref()) {
        (None, None) => return false,
        (Some(a), Some(b)) if same(a, b) => return false,
        _ => {}
    }
    *current = replacement;
    true
}
