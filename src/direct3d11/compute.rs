use super::{
    AttachmentState, Buffer, BufferBind, BufferLayout, BufferUsage, ClassInstance, ClassLinkage,
    Device, Error, FeatureLevel, ImmediateContext, Result, SamplerState, ShaderResourceView,
    class_linkage::{BoundShader, ShaderProgram},
    resources::BufferStorage,
    shader::shader_error,
    texture::ViewState,
    uav_slots::UavSlots,
};
use crate::{
    graphics::{
        Renderer, TypedFormat,
        modern::{
            BufferMemory, Dispatch, DispatchGroups, SamplerBinding, StorageTexture, StorageView,
        },
    },
    shaders::dxbc,
};
use std::{ops::Range, rc::Rc};

mod typed;
pub use typed::TextureUnorderedAccessView;
pub(super) use typed::TypedView;

const RESOURCES: usize = 128;
const CONSTANTS: usize = 14;
const SAMPLERS: usize = 16;

pub(super) fn decode_typed_buffer_format(value: u32) -> Option<TypedFormat> {
    TypedFormat::buffer_format(value)
}

#[derive(Clone)]
pub struct ComputeShader(Device, Rc<ShaderProgram<dxbc::ComputeShader>>);

impl ComputeShader {
    pub(in crate::direct3d11) fn weak_native(&self) -> crate::direct3d11::WeakNative {
        crate::direct3d11::weak_native(&self.1)
    }

    pub fn device(&self) -> Device {
        self.0.clone()
    }

    pub fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.1, &other.1)
    }
}

#[derive(Clone, Copy)]
enum ViewLayout {
    Storage(BufferLayout),
    Typed(TypedFormat),
}

impl ViewLayout {
    fn stride(self) -> u32 {
        match self {
            Self::Storage(layout) => layout.stride(),
            Self::Typed(format) => format.bytes_per_pixel(),
        }
    }
}

pub(super) struct View {
    pub(super) storage: Rc<BufferStorage>,
    elements: Range<u32>,
    layout: ViewLayout,
    counter: Option<(dxbc::CounterMode, BufferMemory)>,
}

#[derive(Clone)]
pub struct BufferShaderResourceView(pub(super) Device, pub(super) Rc<View>);

#[derive(Clone)]
pub struct BufferUnorderedAccessView(Device, Rc<View>);

impl BufferShaderResourceView {
    pub(in crate::direct3d11) fn weak_native(&self) -> crate::direct3d11::WeakNative {
        crate::direct3d11::weak_native(&self.1)
    }

    pub fn device(&self) -> Device {
        self.0.clone()
    }

    pub fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.1, &other.1)
    }

    pub fn resource(&self) -> Buffer {
        Buffer(self.0.clone(), self.1.storage.clone())
    }

    pub fn elements(&self) -> Range<u32> {
        self.1.elements.clone()
    }

    pub fn typed_format(&self) -> Option<TypedFormat> {
        self.1.format()
    }
}

impl BufferUnorderedAccessView {
    pub(in crate::direct3d11) fn weak_native(&self) -> crate::direct3d11::WeakNative {
        crate::direct3d11::weak_native(&self.1)
    }

    pub fn device(&self) -> Device {
        self.0.clone()
    }

    pub fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.1, &other.1)
    }

    pub fn counter_mode(&self) -> Option<dxbc::CounterMode> {
        self.1.counter.as_ref().map(|(mode, _)| *mode)
    }

    pub fn resource(&self) -> Buffer {
        Buffer(self.0.clone(), self.1.storage.clone())
    }

    pub fn elements(&self) -> Range<u32> {
        self.1.elements.clone()
    }

    pub fn typed_format(&self) -> Option<TypedFormat> {
        self.1.format()
    }
}

#[derive(Clone)]
pub(super) enum UavBinding {
    Buffer(Rc<View>),
    Texture(Rc<typed::TypedView>),
}

impl UavBinding {
    pub(super) fn is_offered(&self) -> bool {
        match self {
            Self::Buffer(view) => view.storage.is_offered(),
            Self::Texture(view) => view.is_offered(),
        }
    }

    pub(super) fn from_view(view: super::OutputUav<'_>, device: &Device) -> Result<Self> {
        match view {
            super::OutputUav::Buffer(view) if device.same_object(&view.0) => {
                Ok(Self::Buffer(view.1.clone()))
            }
            super::OutputUav::Texture(view) if device.same_object(&view.0) => {
                Ok(Self::Texture(view.1.clone()))
            }
            _ => Err(Error::INVALID_ARGUMENT),
        }
    }

    pub(super) fn buffer(&self, device: &Device) -> Option<BufferUnorderedAccessView> {
        let Self::Buffer(view) = self else {
            return None;
        };
        Some(BufferUnorderedAccessView(device.clone(), view.clone()))
    }

    pub(super) fn texture(&self, device: &Device) -> Option<TextureUnorderedAccessView> {
        let Self::Texture(view) = self else {
            return None;
        };
        Some(TextureUnorderedAccessView(device.clone(), view.clone()))
    }

    pub(super) fn buffer_storage(&self) -> Option<&Rc<BufferStorage>> {
        let Self::Buffer(view) = self else {
            return None;
        };
        Some(&view.storage)
    }

    pub(super) fn counter(&self) -> Option<BufferMemory> {
        let Self::Buffer(view) = self else {
            return None;
        };
        view.counter.as_ref().map(|(_, memory)| memory.clone())
    }

    pub(super) fn same_view(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Buffer(a), Self::Buffer(b)) => Rc::ptr_eq(a, b),
            (Self::Texture(a), Self::Texture(b)) => Rc::ptr_eq(a, b),
            _ => false,
        }
    }

    pub(super) fn overlaps(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Buffer(a), Self::Buffer(b)) => a.storage.same_backing(&b.storage),
            (Self::Texture(a), Self::Texture(b)) => a.overlaps(b),
            _ => false,
        }
    }

    pub(super) fn covers_attachment(&self, attachment: &AttachmentState) -> bool {
        match self {
            Self::Buffer(view) => attachment
                .buffer()
                .is_some_and(|target| view.storage.same_backing(&target.owner)),
            Self::Texture(view) => view.overlaps_attachment(attachment),
        }
    }

    pub(super) fn covers_srv(&self, resource: &ViewState) -> bool {
        let Self::Texture(view) = self else {
            return false;
        };
        view.overlaps_resource(resource)
    }
}

impl View {
    fn format(&self) -> Option<TypedFormat> {
        match self.layout {
            ViewLayout::Typed(format) => Some(format),
            ViewLayout::Storage(_) => None,
        }
    }

    pub(super) fn packet(
        &self,
        kind: dxbc::StorageKind,
        counter: Option<dxbc::CounterUse>,
    ) -> Result<StorageView> {
        let matches = match (self.layout, kind) {
            (ViewLayout::Storage(BufferLayout::Raw), dxbc::StorageKind::Raw) => true,
            (
                ViewLayout::Storage(BufferLayout::Structured { stride: a }),
                dxbc::StorageKind::Structured { stride: b },
            ) => a == b,
            (ViewLayout::Typed(format), dxbc::StorageKind::Typed { component, atomic }) => {
                format
                    .buffer_view()
                    .is_some_and(|layout| layout.component == component)
                    && (!atomic
                        || matches!(
                            format,
                            TypedFormat::R32Float | TypedFormat::R32Uint | TypedFormat::R32Sint
                        ))
            }
            _ => false,
        };
        let mode = self.counter.as_ref().map(|(mode, _)| *mode);
        let compatible_counter = if let Some(counter) = counter {
            mode == Some(counter.mode)
        } else {
            mode != Some(dxbc::CounterMode::Append)
        };
        if !matches || !compatible_counter || self.storage.is_mapped() {
            return Err(Error::INVALID_CALL);
        }
        let stride = self.layout.stride();
        Ok(StorageView {
            buffer: self.storage.memory.clone(),
            counter: self.counter.as_ref().map(|(_, memory)| memory.clone()),
            components: Default::default(),
            typed_format: self.format(),
            offset: self.storage.base() + self.elements.start * stride,
            size: (self.elements.end - self.elements.start) * stride,
        })
    }
}

#[derive(Clone)]
pub(super) enum ShaderResource {
    Buffer(Rc<View>),
    Texture(Rc<ViewState>),
}

impl ShaderResource {
    pub(super) fn is_offered(&self) -> bool {
        match self {
            Self::Buffer(view) => view.storage.is_offered(),
            Self::Texture(view) => view.is_offered(),
        }
    }

    pub(super) fn same_view(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Buffer(a), Self::Buffer(b)) => Rc::ptr_eq(a, b),
            (Self::Texture(a), Self::Texture(b)) => Rc::ptr_eq(a, b),
            _ => false,
        }
    }
}

#[derive(Clone, Default)]
pub(super) struct ComputeBindings {
    pub(super) shader: Option<BoundShader<dxbc::ComputeShader>>,
    resources: Vec<Option<ShaderResource>>,
    samplers: [Option<Rc<SamplerBinding>>; SAMPLERS],
    outputs: UavSlots<Rc<View>>,
    texture_outputs: UavSlots<Rc<typed::TypedView>>,
}

impl ComputeBindings {
    pub(super) fn unbind_offered(&mut self) {
        for slot in &mut self.resources {
            if slot.as_ref().is_some_and(ShaderResource::is_offered) {
                *slot = None;
            }
        }
        for slot in self.outputs.iter_mut() {
            if slot.as_ref().is_some_and(|view| view.storage.is_offered()) {
                *slot = None;
            }
        }
        for slot in self.texture_outputs.iter_mut() {
            if slot.as_ref().is_some_and(|view| view.is_offered()) {
                *slot = None;
            }
        }
    }

    pub(super) fn unbind_buffer(&mut self, resource: &Rc<BufferStorage>) {
        for input in &mut self.resources {
            if matches!(input, Some(ShaderResource::Buffer(view)) if view.storage.same_backing(resource))
            {
                *input = None;
            }
        }
        for output in self.outputs.iter_mut() {
            if output
                .as_ref()
                .is_some_and(|view| view.storage.same_backing(resource))
            {
                *output = None;
            }
        }
    }

    pub(super) fn unbind_texture_if(&mut self, overlaps: impl Fn(&ViewState) -> bool) {
        for input in &mut self.resources {
            if matches!(input, Some(ShaderResource::Texture(view)) if overlaps(view)) {
                *input = None;
            }
        }
    }

    pub(super) fn unbind_texture_output_image(&mut self, image: &crate::graphics::Image) {
        for output in self.texture_outputs.iter_mut() {
            if output.as_ref().is_some_and(|view| view.covers(image)) {
                *output = None;
            }
        }
    }

    pub(super) fn unbind_attachment_output(&mut self, attachment: &AttachmentState) {
        for output in self.texture_outputs.iter_mut() {
            if output
                .as_ref()
                .is_some_and(|view| view.overlaps_attachment(attachment))
            {
                *output = None;
            }
        }
    }

    pub(super) fn unbind_conflicting_texture(&mut self, target: &typed::TypedView) {
        for output in self.texture_outputs.iter_mut() {
            if output.as_ref().is_some_and(|view| target.overlaps(view)) {
                *output = None;
            }
        }
    }

    pub(super) fn writes_texture(&self, resource: &ViewState) -> bool {
        self.texture_outputs
            .iter()
            .flatten()
            .any(|view| view.overlaps_resource(resource))
    }

    fn set_resource(&mut self, slot: usize, resource: Option<ShaderResource>) -> Result<()> {
        if slot >= self.resources.len() {
            if resource.is_none() {
                return Ok(());
            }
            self.resources
                .try_reserve(slot + 1 - self.resources.len())
                .map_err(|_| Error::OUT_OF_MEMORY)?;
            self.resources.resize(slot + 1, None);
        }
        self.resources[slot] = resource;
        Ok(())
    }

    pub(super) fn writes_buffer(&self, resource: &Rc<BufferStorage>) -> bool {
        self.outputs
            .iter()
            .flatten()
            .any(|out| out.storage.same_backing(resource))
    }
}

impl Device {
    pub fn create_compute_shader(&self, bytecode: &[u8]) -> Result<ComputeShader> {
        self.create_compute_shader_with_linkage(bytecode, None)
    }

    pub fn create_compute_shader_with_linkage(
        &self,
        bytecode: &[u8],
        linkage: Option<&ClassLinkage>,
    ) -> Result<ComputeShader> {
        self.check_compute()?;
        let shader = ShaderProgram::create(self, bytecode, linkage, |device, bytes| {
            let shader = dxbc::ComputeShader::parse(bytes).map_err(shader_error)?;
            device.check_tiled_feedback(shader.uses_tiled_feedback())?;
            if device
                .feature_level()
                .is_some_and(|level| level < FeatureLevel::Level11_1)
                && (shader.storage_buffers().iter().any(|view| {
                    view.access == dxbc::StorageAccess::ReadWrite
                        && view.slot >= dxbc::LEGACY_UAV_SLOTS as u32
                }) || shader
                    .storage_textures()
                    .iter()
                    .any(|view| view.slot >= dxbc::LEGACY_UAV_SLOTS as u32))
            {
                return Err(Error::UNSUPPORTED);
            }
            Ok(Rc::new(shader))
        })?;
        Ok(ComputeShader(self.clone(), shader))
    }

    pub(super) fn check_compute(&self) -> Result<()> {
        self.dxgi_device().check_live()?;
        if self
            .feature_level()
            .is_some_and(|level| level < FeatureLevel::Level11_0)
        {
            return Err(Error::UNSUPPORTED);
        }
        Ok(())
    }

    pub fn create_buffer_shader_resource_view(
        &self,
        buffer: &Buffer,
        elements: Range<u32>,
    ) -> Result<BufferShaderResourceView> {
        let layout = buffer.layout().ok_or(Error::INVALID_ARGUMENT)?;
        let view = self.create_buffer_view(
            buffer,
            elements,
            BufferBind::SHADER_RESOURCE,
            ViewLayout::Storage(layout),
            None,
        )?;
        Ok(BufferShaderResourceView(self.clone(), view))
    }

    pub fn create_buffer_unordered_access_view(
        &self,
        buffer: &Buffer,
        elements: Range<u32>,
    ) -> Result<BufferUnorderedAccessView> {
        self.check_compute()?;
        let layout = buffer.layout().ok_or(Error::INVALID_ARGUMENT)?;
        let view = self.create_buffer_view(
            buffer,
            elements,
            BufferBind::UNORDERED_ACCESS,
            ViewLayout::Storage(layout),
            None,
        )?;
        Ok(BufferUnorderedAccessView(self.clone(), view))
    }

    pub fn create_buffer_unordered_access_view_with_counter(
        &self,
        buffer: &Buffer,
        elements: Range<u32>,
        counter: dxbc::CounterMode,
    ) -> Result<BufferUnorderedAccessView> {
        self.check_compute()?;
        let layout = buffer.layout().ok_or(Error::INVALID_ARGUMENT)?;
        let view = self.create_buffer_view(
            buffer,
            elements,
            BufferBind::UNORDERED_ACCESS,
            ViewLayout::Storage(layout),
            Some(counter),
        )?;
        Ok(BufferUnorderedAccessView(self.clone(), view))
    }

    pub fn create_typed_buffer_shader_resource_view(
        &self,
        buffer: &Buffer,
        format: TypedFormat,
        elements: Range<u32>,
    ) -> Result<BufferShaderResourceView> {
        let view =
            self.create_typed_buffer_view(buffer, format, elements, BufferBind::SHADER_RESOURCE)?;
        Ok(BufferShaderResourceView(self.clone(), view))
    }

    pub fn create_typed_buffer_unordered_access_view(
        &self,
        buffer: &Buffer,
        format: TypedFormat,
        elements: Range<u32>,
    ) -> Result<BufferUnorderedAccessView> {
        self.check_compute()?;
        let view =
            self.create_typed_buffer_view(buffer, format, elements, BufferBind::UNORDERED_ACCESS)?;
        Ok(BufferUnorderedAccessView(self.clone(), view))
    }

    fn create_typed_buffer_view(
        &self,
        buffer: &Buffer,
        format: TypedFormat,
        elements: Range<u32>,
        bind: BufferBind,
    ) -> Result<Rc<View>> {
        if matches!(buffer.layout(), Some(BufferLayout::Structured { .. })) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let minimum = if bind == BufferBind::UNORDERED_ACCESS {
            FeatureLevel::Level11_0
        } else {
            FeatureLevel::Level10_0
        };
        let Some(layout) = format.buffer_view() else {
            return Err(Error::UNSUPPORTED);
        };
        if self.feature_level().is_some_and(|level| level < minimum)
            || bind == BufferBind::UNORDERED_ACCESS && !layout.writable()
        {
            return Err(Error::UNSUPPORTED);
        }
        self.create_buffer_view(buffer, elements, bind, ViewLayout::Typed(format), None)
    }

    fn create_buffer_view(
        &self,
        buffer: &Buffer,
        elements: Range<u32>,
        bind: BufferBind,
        layout: ViewLayout,
        counter: Option<dxbc::CounterMode>,
    ) -> Result<Rc<View>> {
        self.dxgi_device().check_live()?;
        let stride = layout.stride();
        if !self.same_object(&buffer.0)
            || !buffer.desc().bind.contains(bind)
            || counter.is_some()
                && !matches!(layout, ViewLayout::Storage(BufferLayout::Structured { .. }))
            || elements.start >= elements.end
            || elements.end > buffer.desc().byte_width / stride
            || matches!(layout, ViewLayout::Storage(BufferLayout::Raw))
                && !elements.start.is_multiple_of(4)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(Rc::new(View {
            storage: buffer.1.clone(),
            elements,
            layout,
            counter: counter.map(|mode| (mode, BufferMemory::new(Rc::from([0u8; 4])))),
        }))
    }
}

#[derive(Clone, Copy)]
pub(super) enum UavClear {
    Uint([u32; 4]),
    Float([f32; 4]),
}

impl UavClear {
    fn words(self) -> [u32; 4] {
        match self {
            Self::Uint(values) => values,
            Self::Float(values) => values.map(f32::to_bits),
        }
    }
}

impl ImmediateContext {
    pub(super) fn check_compute(&self) -> Result<()> {
        self.0.dxgi_device().check_live()?;
        if self
            .execution_feature_level()
            .is_some_and(|level| level < FeatureLevel::Level11_0)
        {
            return Err(Error::UNSUPPORTED);
        }
        Ok(())
    }

    pub fn set_compute_shader(&self, shader: Option<&ComputeShader>) -> Result<()> {
        self.set_compute_shader_classes(shader, &[])
    }

    pub fn set_compute_shader_classes(
        &self,
        shader: Option<&ComputeShader>,
        instances: &[ClassInstance],
    ) -> Result<()> {
        self.check_compute()?;
        let shader = ShaderProgram::bind(
            &self.0,
            shader.map(|shader| (&shader.0, &shader.1)),
            instances,
        )?;
        self.context_state().bindings.borrow_mut().compute.shader = shader;
        Ok(())
    }

    pub fn compute_shader(&self) -> Option<ComputeShader> {
        let bindings = self.context_state().bindings.borrow();
        Some(ComputeShader(
            self.0.clone(),
            bindings.compute.shader.as_ref()?.original.clone(),
        ))
    }

    pub fn set_compute_constant_buffer(&self, slot: u32, buffer: Option<&Buffer>) -> Result<()> {
        self.set_constant_buffer_range(super::ConstantStage::Compute, slot, buffer, None)
    }

    pub fn compute_constant_buffer(&self, slot: u32) -> Option<Buffer> {
        self.constant_buffer_range(super::ConstantStage::Compute, slot)
            .map(|(buffer, _)| buffer)
    }

    pub fn set_compute_shader_resource(
        &self,
        slot: u32,
        view: Option<&BufferShaderResourceView>,
    ) -> Result<()> {
        self.check_compute()?;
        let slot = slot as usize;
        if slot >= RESOURCES || view.is_some_and(|view| !self.0.same_object(&view.0)) {
            return Err(Error::INVALID_ARGUMENT);
        }
        if view.is_some_and(|view| view.1.storage.is_offered()) {
            return Err(Error::INVALID_CALL);
        }
        let mut state = self.context_state().bindings.borrow_mut();
        let view = view.filter(|view| !state.streams_to(&view.1.storage));
        let view = view.filter(|view| !state.writes_buffer(&view.1.storage));
        let compute = &mut state.compute;
        compute.set_resource(
            slot,
            view.map(|view| ShaderResource::Buffer(view.1.clone())),
        )
    }

    pub fn compute_shader_resource(&self, slot: u32) -> Option<BufferShaderResourceView> {
        let state = self.context_state().bindings.borrow();
        let ShaderResource::Buffer(view) = state.compute.resources.get(slot as usize)?.as_ref()?
        else {
            return None;
        };
        Some(BufferShaderResourceView(self.0.clone(), view.clone()))
    }

    pub fn set_compute_texture_resource(
        &self,
        slot: u32,
        view: Option<&ShaderResourceView>,
    ) -> Result<()> {
        self.check_compute()?;
        let slot = slot as usize;
        if slot >= RESOURCES || view.is_some_and(|view| !self.0.same_object(&view.0)) {
            return Err(Error::INVALID_ARGUMENT);
        }
        if view.is_some_and(|view| view.1.is_offered()) {
            return Err(Error::INVALID_CALL);
        }
        let mut state = self.context_state().bindings.borrow_mut();
        let view = view.filter(|view| !state.texture_output_overlaps(&view.1));
        state.compute.set_resource(
            slot,
            view.map(|view| ShaderResource::Texture(view.1.clone())),
        )
    }

    pub fn compute_texture_resource(&self, slot: u32) -> Option<ShaderResourceView> {
        let state = self.context_state().bindings.borrow();
        let ShaderResource::Texture(view) = state.compute.resources.get(slot as usize)?.as_ref()?
        else {
            return None;
        };
        Some(ShaderResourceView(self.0.clone(), view.clone()))
    }

    pub fn set_compute_sampler(&self, slot: u32, sampler: Option<&SamplerState>) -> Result<()> {
        self.check_compute()?;
        if slot as usize >= SAMPLERS
            || sampler.is_some_and(|sampler| !self.0.same_object(&sampler.0))
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.context_state().bindings.borrow_mut().compute.samplers[slot as usize] =
            sampler.map(|state| state.1.clone());
        Ok(())
    }

    pub fn compute_sampler(&self, slot: u32) -> Option<SamplerState> {
        let bindings = self.context_state().bindings.borrow();
        Some(SamplerState(
            self.0.clone(),
            bindings
                .compute
                .samplers
                .get(slot as usize)?
                .as_ref()?
                .clone(),
        ))
    }

    pub fn compute_unordered_access_view(&self, slot: u32) -> Option<BufferUnorderedAccessView> {
        let state = self.context_state().bindings.borrow();
        let view = state.compute.outputs.get(slot as usize)?.as_ref()?.clone();
        Some(BufferUnorderedAccessView(self.0.clone(), view))
    }

    pub fn set_compute_unordered_access_view(
        &self,
        slot: u32,
        view: Option<&BufferUnorderedAccessView>,
    ) -> Result<()> {
        self.set_compute_unordered_access_view_with_initial_count(slot, view, u32::MAX)
    }

    pub fn set_compute_unordered_access_view_with_initial_count(
        &self,
        slot: u32,
        view: Option<&BufferUnorderedAccessView>,
        initial_count: u32,
    ) -> Result<()> {
        if let Some(counter) = self.bind_compute_unordered_access_view(slot, view, initial_count)? {
            counter.replace_cpu_contents(Rc::from(initial_count.to_le_bytes()));
        }
        Ok(())
    }

    pub(super) fn bind_compute_unordered_access_view(
        &self,
        slot: u32,
        view: Option<&BufferUnorderedAccessView>,
        initial_count: u32,
    ) -> Result<Option<BufferMemory>> {
        self.check_compute()?;
        let slot = slot as usize;
        if slot >= self.uav_slots() || view.is_some_and(|view| !self.0.same_object(&view.0)) {
            return Err(Error::INVALID_ARGUMENT);
        }
        if view.is_some_and(|view| view.1.storage.is_offered()) {
            return Err(Error::INVALID_CALL);
        }
        let mut state = self.context_state().bindings.borrow_mut();
        if let Some(view) = view {
            state.compute.outputs.reserve_slot(slot)?;
            state.unbind_input_buffer(&view.1.storage);
            state.unbind_stream_output(&view.1.storage);
            state.unbind_buffer_attachments(&view.1.storage);
            if state.om.unbind_buffer(&view.1.storage) {
                state.discard_prepared();
            }
        }
        let compute = &mut state.compute;
        if let Some(view) = view {
            let overlaps = |other: &Rc<View>| view.1.storage.same_backing(&other.storage);
            for input in &mut compute.resources {
                if matches!(input, Some(ShaderResource::Buffer(buffer)) if overlaps(buffer)) {
                    *input = None;
                }
            }
            for (other_slot, out) in compute.outputs.iter_mut().enumerate() {
                if other_slot != slot && out.as_ref().is_some_and(overlaps) {
                    *out = None;
                }
            }
        }
        compute.texture_outputs.set(slot, None);
        compute.outputs.set(slot, view.map(|view| view.1.clone()));
        Ok(view
            .and_then(|view| view.1.counter.as_ref())
            .filter(|_| initial_count != u32::MAX)
            .map(|(_, memory)| memory.clone()))
    }

    pub(super) fn check_clear_uav(
        &self,
        view: &BufferUnorderedAccessView,
        clear: UavClear,
    ) -> Result<()> {
        self.check_compute()?;
        if !self.0.same_object(&view.0) {
            return Err(Error::INVALID_ARGUMENT);
        }
        if matches!(clear, UavClear::Float(_))
            && view.typed_format().is_none_or(TypedFormat::is_integer)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        if view.1.storage.is_mapped() {
            return Err(Error::INVALID_CALL);
        }
        Ok(())
    }

    pub fn clear_unordered_access_view_uint(
        &self,
        renderer: &mut impl Renderer,
        view: &BufferUnorderedAccessView,
        values: [u32; 4],
    ) -> Result<()> {
        self.clear_buffer_uav(renderer, view, UavClear::Uint(values))
    }

    pub fn clear_unordered_access_view_float(
        &self,
        renderer: &mut impl Renderer,
        view: &BufferUnorderedAccessView,
        values: [f32; 4],
    ) -> Result<()> {
        self.clear_buffer_uav(renderer, view, UavClear::Float(values))
    }

    pub(super) fn clear_buffer_uav(
        &self,
        renderer: &mut impl Renderer,
        view: &BufferUnorderedAccessView,
        clear: UavClear,
    ) -> Result<()> {
        self.check_submission(renderer)?;
        self.check_clear_uav(view, clear)?;
        self.clear_buffer_uav_rects(renderer, view, clear, &[])
    }

    pub(super) fn clear_buffer_uav_rects(
        &self,
        renderer: &mut impl Renderer,
        view: &BufferUnorderedAccessView,
        clear: UavClear,
        rects: &[crate::graphics::Rect],
    ) -> Result<()> {
        self.check_submission(renderer)?;
        self.check_compute()?;
        if !self.0.same_object(&view.0) {
            return Err(Error::INVALID_ARGUMENT);
        }
        if view.1.storage.is_mapped() {
            return Err(Error::INVALID_CALL);
        }
        let stride = view.1.layout.stride();
        let base = view.1.storage.base();
        let range = base + view.1.elements.start * stride..base + view.1.elements.end * stride;
        let predicate = self.active_predication()?;
        let values = clear.words();
        let (words, pattern_words) = view
            .typed_format()
            .and_then(TypedFormat::buffer_view)
            .map_or_else(
                || {
                    let first = match clear {
                        UavClear::Uint(values) => values[0],
                        UavClear::Float(values) => values[0] as u32,
                    };
                    ([first, 0, 0, 0], 1)
                },
                |layout| layout.clear_pattern(values, matches!(clear, UavClear::Float(_))),
            );
        for range in crate::graphics::modern::buffer_clear_ranges(range, stride, rects) {
            renderer
                .clear_modern_buffer_pattern(
                    &view.1.storage.memory,
                    range,
                    &words[..pattern_words],
                    predicate.as_ref(),
                )
                .map_err(|error| self.0.render_error(error))?;
        }
        self.context_state().buffer_updated(&view.1.storage);
        Ok(())
    }

    pub(super) fn check_structure_count<'a>(
        &self,
        destination: &Buffer,
        byte_offset: u32,
        view: &'a BufferUnorderedAccessView,
    ) -> Result<&'a BufferMemory> {
        self.check_compute()?;
        if !self.0.same_object(&view.0)
            || !self.0.same_object(&destination.0)
            || destination.desc().usage == BufferUsage::Immutable
            || !byte_offset.is_multiple_of(4)
            || byte_offset
                .checked_add(4)
                .is_none_or(|end| end > destination.desc().byte_width)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        if destination.1.is_mapped() {
            return Err(Error::INVALID_CALL);
        }
        view.1
            .counter
            .as_ref()
            .map(|(_, memory)| memory)
            .ok_or(Error::INVALID_ARGUMENT)
    }

    pub fn copy_structure_count(
        &self,
        renderer: &mut impl Renderer,
        destination: &Buffer,
        byte_offset: u32,
        view: &BufferUnorderedAccessView,
    ) -> Result<()> {
        self.check_submission(renderer)?;
        let source = self.check_structure_count(destination, byte_offset, view)?;
        let byte_offset = destination.1.base() + byte_offset;
        let result = if let Some(predicate) = self.active_predication()? {
            renderer.copy_modern_buffer_predicated(
                source,
                0,
                &destination.1.memory,
                byte_offset,
                4,
                &predicate,
            )
        } else {
            renderer.copy_modern_buffer(source, 0, &destination.1.memory, byte_offset, 4)
        };
        result.map_err(|error| self.0.render_error(error))?;
        self.context_state().buffer_updated(&destination.1);
        Ok(())
    }

    pub fn dispatch(&self, renderer: &mut impl Renderer, groups: [u32; 3]) -> Result<()> {
        self.check_compute()?;
        self.check_submission(renderer)?;
        if groups.into_iter().any(|count| count > 65_535) {
            return Err(Error::INVALID_ARGUMENT);
        }
        if groups.contains(&0) {
            return Ok(());
        }
        self.submit_dispatch(renderer, DispatchGroups::Direct(groups))
    }

    pub fn dispatch_indirect(
        &self,
        renderer: &mut impl Renderer,
        arguments: &Buffer,
        byte_offset: u32,
    ) -> Result<()> {
        self.check_compute()?;
        self.check_submission(renderer)?;
        arguments.check_indirect(&self.0, byte_offset, 12)?;
        self.submit_dispatch(
            renderer,
            DispatchGroups::Indirect {
                buffer: &arguments.1.memory,
                offset: arguments.1.base() + byte_offset,
            },
        )
    }

    fn submit_dispatch(
        &self,
        renderer: &mut impl Renderer,
        groups: DispatchGroups<'_>,
    ) -> Result<()> {
        let bindings = self.context_state().bindings.borrow();
        let compute = &bindings.compute;
        let shader = &compute.shader.as_ref().ok_or(Error::INVALID_CALL)?.program;
        let mut constants = std::array::from_fn::<_, CONSTANTS, _>(|_| None);
        for reflected in shader.constant_buffers() {
            let slot = reflected.slot as usize;
            if let Some(buffer) = &bindings.constants[super::ConstantStage::Compute as usize][slot]
            {
                constants[slot] = Some(buffer.memory()?);
            }
        }
        let mut shader_resources = std::array::from_fn::<_, RESOURCES, _>(|_| None);
        let mut unordered_access = UavSlots::default();
        for reflected in shader.storage_buffers() {
            let slot = reflected.slot as usize;
            match reflected.access {
                dxbc::StorageAccess::ReadOnly => {
                    let view = match compute.resources.get(slot).and_then(Option::as_ref) {
                        Some(ShaderResource::Buffer(view)) => Some(view),
                        Some(ShaderResource::Texture(_)) => return Err(Error::INVALID_CALL),
                        None => None,
                    };
                    shader_resources[slot] = view
                        .map(|view| view.packet(reflected.kind, None))
                        .transpose()?;
                }
                dxbc::StorageAccess::ReadWrite => {
                    if compute
                        .texture_outputs
                        .get(slot)
                        .is_some_and(Option::is_some)
                    {
                        return Err(Error::INVALID_CALL);
                    }
                    if let Some(view) = compute.outputs.get(slot).and_then(Option::as_ref) {
                        let counter = shader
                            .counters()
                            .iter()
                            .find(|counter| counter.slot == reflected.slot)
                            .copied();
                        unordered_access.reserve_slot(slot)?;
                        unordered_access.set(slot, Some(view.packet(reflected.kind, counter)?));
                    }
                }
            }
        }
        let mut storage_textures = UavSlots::default();
        for binding in shader.storage_textures() {
            let slot = binding.slot as usize;
            if compute.outputs.get(slot).is_some_and(Option::is_some) {
                return Err(Error::INVALID_CALL);
            }
            if let Some(view) = compute.texture_outputs.get(slot).and_then(Option::as_ref) {
                if view.is_offered()
                    || view
                        .keyed_state()
                        .is_some_and(|keyed| !keyed.allows(self.0.context_state()))
                {
                    return Err(Error::INVALID_CALL);
                }
                storage_textures.reserve_slot(slot)?;
                storage_textures.set(
                    slot,
                    Some(StorageTexture {
                        images: &view.images,
                        dimension: view.dimension,
                    }),
                );
            }
        }
        let mut textures = Vec::new();
        if let Some(last) = shader.textures().last() {
            textures.resize(last.slot as usize + 1, None);
            for texture in shader.textures() {
                let slot = texture.slot as usize;
                if let Some(resource) = compute.resources.get(slot).and_then(Option::as_ref) {
                    let ShaderResource::Texture(view) = resource else {
                        return Err(Error::INVALID_CALL);
                    };
                    if let Some(allocation) = view.allocation() {
                        allocation.check_keyed_access(self.0.context_state(), false)?;
                    }
                    textures[slot] = Some(view.texture_view());
                }
            }
        }
        let mut samplers = [None; SAMPLERS];
        for sampler in shader.samplers() {
            let slot = sampler.slot as usize;
            samplers[slot] = compute.samplers[slot].as_deref().copied();
        }
        let predicate = self.active_predication()?;
        let pipeline_statistics = self.context_state().pipeline_statistics.borrow();
        renderer
            .dispatch_modern(&Dispatch {
                predicate: predicate.as_ref(),
                shader,
                groups,
                pipeline_statistics: pipeline_statistics.as_deref().map_or(&[], Vec::as_slice),
                constants: &constants,
                shader_resources: &shader_resources,
                unordered_access: &unordered_access,
                storage_textures: &storage_textures,
                textures: &textures,
                samplers: &samplers,
            })
            .map_err(|error| self.0.render_error(error))?;
        let written = compute.outputs.clone();
        drop(bindings);
        for out in written.iter().flatten() {
            self.context_state().buffer_updated(&out.storage);
        }
        Ok(())
    }
}
