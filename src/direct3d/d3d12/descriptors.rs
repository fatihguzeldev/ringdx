mod arrays;
mod textures;
use super::{
    Buffer, Error, GraphicsPipeline, HeapType, ResourceState as S, Result, Texture, device::Owner,
    feedback, state::GroupStates, texture::Color,
};
use crate::{
    graphics::{
        PixelFormat, TypedFormat,
        modern::{
            BufferData, BufferMemory, ComponentMapping, Pipeline, SamplerBinding, StorageTexture,
            StorageTextureView, StorageView, TextureAspect, TextureView,
        },
    },
    shaders::ShaderStage,
    shaders::dxbc::{
        ComponentType, ComputeConstantBuffer, ComputeShader, ResourceStage, SamplerUse,
        StorageAccess, StorageKind, StorageTextureUse, StorageUse, TextureUse,
    },
};
pub(super) use arrays::ArrayView;
use std::{cell::RefCell, collections::BTreeMap, ops::Range, rc::Rc};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Register {
    Constant,
    Resource,
    Unordered,
    Counter,
}

#[derive(Clone)]
enum Retained {
    Buffer(Buffer, Range<u32>),
    Gather(Rc<arrays::Gather>),
    Texture(Rc<[Rc<Color>]>, u64),
    Feedback(feedback::Map, Texture),
}

#[derive(Clone, Default)]
pub(super) struct Bindings {
    pub constants: Vec<Option<BufferMemory>>,
    pub graphics_constants: Vec<Option<BufferData>>,
    pub reads: Vec<Option<StorageView>>,
    pub writes: Vec<Option<StorageView>>,
    pub graphics_storage_textures: Vec<Option<StorageTextureView>>,
    pub textures: Vec<Option<TextureView>>,
    pub samplers: Vec<Option<SamplerBinding>>,
    // A draw or dispatch binds at most one resource and one sampler heap.
    heaps: [Option<Rc<crate::graphics::AllocationCharge>>; 2],
    resources: BTreeMap<(Register, u32), Retained>,
    arrays: Vec<Rc<arrays::Gather>>,
}

impl Buffer {
    pub(super) fn counter_address(&self, word: &Buffer, at: u32) -> Result<u32> {
        if !self.device().same_device(word.device())
            || !word.allows_uav()
            || !at.is_multiple_of(4096)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        word.offset(at, 4)
    }
}

impl Bindings {
    pub(super) fn validate<'a>(&'a self, states: &mut GroupStates<'a>, read: S) -> Result<()> {
        self.validate_with_uavs(states, read, self)
    }

    pub(super) fn validate_with_uavs<'a>(
        &'a self,
        states: &mut GroupStates<'a>,
        read: S,
        uavs: &Self,
    ) -> Result<()> {
        if self.heaps.iter().flatten().any(|heap| !heap.resident()) {
            return Err(Error::INVALID_CALL);
        }
        // Writable storage is exclusive across one dispatch, including disjoint
        // placed buffers backed by one WebGPU allocation.
        for (slot, write) in uavs.writes.iter().enumerate() {
            let Some(write) = write else { continue };
            if self
                .reads
                .iter()
                .chain(
                    self.writes
                        .iter()
                        .take(slot)
                        .filter(|_| !write.buffer.shares_indirect_uavs()),
                )
                .flatten()
                .any(|other| other.buffer.id() == write.buffer.id())
            {
                return Err(Error::UNSUPPORTED);
            }
        }
        for (&(register, slot), view) in &self.resources {
            let usage = match register {
                Register::Constant => S::VERTEX_AND_CONSTANT_BUFFER,
                Register::Resource => read,
                Register::Unordered | Register::Counter => S::UNORDERED_ACCESS,
            };
            match view {
                Retained::Buffer(buffer, range) => {
                    if register == Register::Counter {
                        // The counter is staged for the duration of one pass.
                        // Do not split overlapping live words across scratch slots.
                        for (&(kind, other_slot), other) in &self.resources {
                            if kind == Register::Counter && slot == other_slot {
                                continue;
                            }
                            if let Retained::Buffer(other, bytes) = other
                                && buffer.memory().id() == other.memory().id()
                                && range.start < bytes.end
                                && bytes.start < range.end
                            {
                                return Err(Error::UNSUPPORTED);
                            }
                        }
                    }
                    states.access_buffer_range(buffer, usage, range.clone())?
                }
                Retained::Gather(array) => array.validate(uavs, states, read)?,
                Retained::Feedback(map, _) => {
                    for state in map.states() {
                        states.access(state, usage)?;
                    }
                }
                Retained::Texture(planes, feedback) => {
                    // Validate after the complete volatile table is captured. Graphics
                    // stages share writes but carry independent SRV windows.
                    let mut mask = *feedback;
                    while mask != 0 {
                        let uav = mask.trailing_zeros();
                        mask &= mask - 1;
                        if let Some(Retained::Feedback(_, paired)) =
                            uavs.resources.get(&(Register::Unordered, uav))
                        {
                            let view = self.textures[slot as usize]
                                .as_ref()
                                .ok_or(Error::INVALID_ARGUMENT)?;
                            let index = view.first_mip + paired.layout().mips * view.first_layer;
                            if !Rc::ptr_eq(&paired.subresource(index)?.color, &planes[0]) {
                                return Err(Error::INVALID_ARGUMENT);
                            }
                        }
                    }
                    let aspect = if register == Register::Resource {
                        self.textures[slot as usize]
                            .as_ref()
                            .ok_or(Error::INVALID_ARGUMENT)?
                            .aspect
                    } else {
                        TextureAspect::Color
                    };
                    for plane in planes.iter() {
                        states.access(plane.tracking_for(aspect), usage)?
                    }
                }
            }
        }
        Ok(())
    }

    pub(super) fn storage_textures(
        &self,
        declarations: &[StorageTextureUse],
    ) -> Result<Vec<Option<StorageTexture<'_>>>> {
        let mut views = Vec::new();
        for declared in declarations {
            if let Some(Some(view)) = self.graphics_storage_textures.get(declared.slot as usize) {
                set(&mut views, declared.slot, Some(view.as_storage_texture()))?;
            }
        }
        Ok(views)
    }
}

#[derive(Default)]
pub(super) struct Producer<'a> {
    pub constants: &'a [ComputeConstantBuffer],
    pub buffers: &'a [StorageUse],
    pub textures: &'a [TextureUse],
    pub samplers: &'a [SamplerUse],
}

impl GraphicsPipeline {
    pub(super) fn producer(&self, stage: ResourceStage) -> Option<Producer<'_>> {
        let (constants, buffers, sampled) = match stage {
            ResourceStage::Vertex if self.geometry.is_some() || self.tessellation.is_some() => {
                let shader = &self.vertex;
                (
                    shader.constant_buffers(),
                    shader.resident_buffer_srvs(),
                    shader.sampled_resources(),
                )
            }
            ResourceStage::Geometry => {
                let shader = self.geometry.as_ref()?.stage.shader()?;
                (
                    shader.constant_buffers(),
                    shader.storage_buffers(),
                    shader.sampled_resources(),
                )
            }
            ResourceStage::Hull => {
                let shader = &self.tessellation.as_ref()?.hull;
                (
                    shader.constant_buffers(),
                    shader.storage_buffers(),
                    shader.sampled_resources(),
                )
            }
            ResourceStage::Domain => {
                let shader = &self.tessellation.as_ref()?.domain;
                (
                    shader.constant_buffers(),
                    shader.storage_buffers(),
                    shader.sampled_resources(),
                )
            }
            _ => return None,
        };
        Some(Producer {
            constants,
            buffers,
            textures: sampled.textures,
            samplers: sampled.samplers,
        })
    }
}

#[derive(Clone)]
enum Layout {
    Producer(GraphicsPipeline, ResourceStage),
    Compute(Rc<ComputeShader>),
    Graphics(Rc<Pipeline>, ShaderStage),
}

impl Layout {
    fn uses_counter(&self, slot: u32) -> bool {
        match self {
            Self::Compute(shader) => shader
                .counters()
                .iter()
                .any(|c| c.slot == slot && c.increment.is_some()),
            Self::Graphics(p, ShaderStage::Pixel) => {
                p.pixel_uav_counter_mask() & (1u64 << slot) != 0
            }
            _ => false,
        }
    }

    fn buffers(&self, access: StorageAccess) -> &[StorageUse] {
        match self {
            Self::Compute(shader) => shader.storage_buffers(),
            Self::Producer(p, s) => p.producer(*s).unwrap_or_default().buffers,
            Self::Graphics(pipeline, ShaderStage::Pixel) if access == StorageAccess::ReadWrite => {
                &pipeline.pixel_uavs
            }
            Self::Graphics(pipeline, stage) => {
                &pipeline.buffer_srvs[usize::from(*stage == ShaderStage::Pixel)]
            }
        }
    }

    fn constant(&self, slot: u32) -> bool {
        match self {
            Self::Producer(p, s) => p
                .producer(*s)
                .unwrap_or_default()
                .constants
                .iter()
                .any(|c| c.slot == slot),
            Self::Compute(shader) => shader.constant_buffers().iter().any(|c| c.slot == slot),
            Self::Graphics(pipeline, stage) => pipeline
                .constants
                .iter()
                .any(|c| c.stage == *stage && c.slot == slot),
        }
    }

    fn sampled(&self) -> (ResourceStage, &[TextureUse], &[SamplerUse]) {
        match self {
            Self::Producer(p, s) => {
                let producer = p.producer(*s).unwrap_or_default();
                (*s, producer.textures, producer.samplers)
            }
            Self::Compute(shader) => (ResourceStage::Compute, shader.textures(), shader.samplers()),
            Self::Graphics(pipeline, stage) => {
                ((*stage).into(), pipeline.textures(), pipeline.samplers())
            }
        }
    }

    fn storage_textures(&self) -> &[StorageTextureUse] {
        match self {
            Self::Compute(shader) => shader.storage_textures(),
            Self::Graphics(pipeline, ShaderStage::Pixel) => &pipeline.pixel_storage_textures,
            Self::Graphics(..) | Self::Producer(..) => &[],
        }
    }
}

struct Slots {
    device: Owner,
    shader: Layout,
    views: RefCell<Rc<Bindings>>,
    links: RefCell<Vec<super::root::heap::Link>>,
}

/// Volatile descriptors for a single reflected shader stage. Buffer ranges are bytes.
#[derive(Clone)]
pub struct ShaderTable(Rc<Slots>, Option<GraphicsWrites>);

#[derive(Clone)]
struct GraphicsWrites {
    slots: Rc<Slots>,
    visible: u64,
}

fn set<T>(slots: &mut Vec<Option<T>>, index: u32, value: Option<T>) -> Result<()> {
    let index = index as usize;
    if index >= slots.len() {
        if value.is_none() {
            return Ok(());
        }
        slots
            .try_reserve(index + 1 - slots.len())
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        slots.resize_with(index + 1, || None);
    }
    slots[index] = value;
    Ok(())
}

impl ShaderTable {
    pub(super) fn producer(device: Owner, pso: &GraphicsPipeline, stage: ResourceStage) -> Self {
        Self(
            Rc::new(Slots {
                device,
                shader: Layout::Producer(pso.clone(), stage),
                views: RefCell::default(),
                links: RefCell::default(),
            }),
            None,
        )
    }

    pub(super) fn compute(device: Owner, shader: Rc<ComputeShader>) -> Self {
        Self(
            Rc::new(Slots {
                device,
                shader: Layout::Compute(shader),
                views: RefCell::default(),
                links: RefCell::default(),
            }),
            None,
        )
    }

    pub(super) fn graphics(device: Owner, pipeline: Rc<Pipeline>, stage: ShaderStage) -> Self {
        Self(
            Rc::new(Slots {
                device,
                shader: Layout::Graphics(pipeline, stage),
                views: RefCell::default(),
                links: RefCell::default(),
            }),
            None,
        )
    }

    // Resolve all graphics writes (including volatile descriptor links)
    // into one snapshot so alias and counter checks span every producer.
    pub(super) fn share_writes(&mut self, owner: &Self, visible: u64) {
        self.1 = Some(GraphicsWrites {
            slots: owner.0.clone(),
            visible,
        });
    }

    pub(super) fn uav(&self, slot: u32) -> Result<Self> {
        match &self.1 {
            Some(writes) if slot < 64 && writes.visible & (1u64 << slot) != 0 => {
                Ok(Self(writes.slots.clone(), None))
            }
            Some(_) => Err(Error::INVALID_ARGUMENT),
            None => Ok(self.clone()),
        }
    }

    pub(super) fn exceeds_projection(&self) -> bool {
        self.0
            .links
            .borrow()
            .iter()
            .any(|link| link.exceeds_projection())
    }

    #[cfg(test)]
    pub(super) fn snapshot(&self) -> Result<Rc<Bindings>> {
        self.snapshot_with_arrays(&mut Default::default())
    }

    pub(super) fn snapshot_with_arrays(
        &self,
        shared: &mut super::root::heap::SharedArrays,
    ) -> Result<Rc<Bindings>> {
        let links = self.0.links.borrow();
        let views = self.0.views.borrow().clone();
        if links.is_empty() {
            return Ok(views);
        }
        // Resolve volatile heap entries at ExecuteCommandLists. A submission
        // retains a COW copy, never a mutable slot or a device scheduler.
        let target = Self(
            Rc::new(Slots {
                device: self.0.device.clone(),
                shader: self.0.shader.clone(),
                views: RefCell::new(views),
                links: RefCell::default(),
            }),
            None,
        );
        for link in links.iter() {
            link.bind(&target, shared)?;
        }
        Ok(target.0.views.borrow().clone())
    }

    pub(super) fn link(&self, link: super::root::heap::Link) {
        self.0.links.borrow_mut().push(link);
    }

    pub(super) fn retain_heap(
        &self,
        sampler: bool,
        charge: &Rc<crate::graphics::AllocationCharge>,
    ) -> Result<()> {
        let mut views = self.0.views.borrow_mut();
        let heap = &mut Rc::make_mut(&mut views).heaps[usize::from(sampler)];
        match heap {
            None => *heap = Some(charge.clone()),
            Some(current) if !Rc::ptr_eq(current, charge) => return Err(Error::INVALID_ARGUMENT),
            Some(_) => {}
        }
        Ok(())
    }

    pub(super) fn bind_synthetic_srv(
        &self,
        slot: u32,
        memory: BufferMemory,
        typed_format: Option<TypedFormat>,
        components: ComponentMapping,
    ) -> Result<()> {
        // The limit applies to a single physical buffer. A paged projection
        // retains source pages and charges its scratch pages with the pool.
        if memory.tiled_resource().is_none() {
            if u64::from(memory.size()) > self.0.device.buffer_limit() {
                return Err(Error::UNSUPPORTED);
            }
            let charge = self
                .0
                .device
                .adapter()
                .charge(self.0.device.process(), u64::from(memory.size()))?;
            memory.set_charge(Some(charge));
        }
        let view = StorageView {
            offset: 0,
            size: memory.size(),
            buffer: memory,
            counter: None,
            components,
            typed_format,
        };
        self.update(Register::Resource, slot, None, |views| {
            set(&mut views.reads, slot, Some(view))
        })
    }

    pub(super) fn bind_buffer_descriptor(
        &self,
        slot: u32,
        read_mapping: Option<ComponentMapping>,
        stride: u32,
        format: Option<TypedFormat>,
        view: Option<(&Buffer, Range<u32>)>,
        counter: Option<(&Buffer, u32)>,
    ) -> Result<()> {
        let reflected = self.buffer(
            slot,
            if read_mapping.is_none() {
                StorageAccess::ReadWrite
            } else {
                StorageAccess::ReadOnly
            },
        )?;
        let expected = match reflected.kind {
            StorageKind::Structured { stride } => stride,
            _ => 0,
        };
        if stride != expected {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.write_storage(
            reflected,
            format,
            read_mapping.unwrap_or_default(),
            view,
            counter,
        )
    }

    fn update(
        &self,
        register: Register,
        slot: u32,
        view: Option<Retained>,
        apply: impl FnOnce(&mut Bindings) -> Result<()>,
    ) -> Result<()> {
        let mut current = self.0.views.borrow_mut();
        let bindings = Rc::make_mut(&mut current);
        apply(bindings)?;
        if let Some(view) = view {
            bindings.resources.insert((register, slot), view);
        } else {
            bindings.resources.remove(&(register, slot));
        }
        Ok(())
    }

    fn buffer(&self, slot: u32, access: StorageAccess) -> Result<StorageUse> {
        self.0.device.check_live()?;
        self.declared_buffer(slot, access)
            .ok_or(Error::INVALID_ARGUMENT)
    }

    pub(super) fn declared_buffer(&self, slot: u32, access: StorageAccess) -> Option<StorageUse> {
        self.0
            .shader
            .buffers(access)
            .iter()
            .find(|s| s.slot == slot && s.access == access)
            .copied()
    }

    pub fn write_srv(&self, slot: u32, view: Option<(&Buffer, Range<u32>)>) -> Result<()> {
        self.write_storage(
            self.buffer(slot, StorageAccess::ReadOnly)?,
            None,
            ComponentMapping::default(),
            view,
            None,
        )
    }

    pub fn write_uav(&self, slot: u32, view: Option<(&Buffer, Range<u32>)>) -> Result<()> {
        let table = self.uav(slot)?;
        table.write_storage(
            table.buffer(slot, StorageAccess::ReadWrite)?,
            None,
            ComponentMapping::default(),
            view,
            None,
        )
    }

    pub fn write_typed_srv(
        &self,
        slot: u32,
        format: TypedFormat,
        view: Option<(&Buffer, Range<u32>)>,
    ) -> Result<()> {
        self.write_typed_srv_with_mapping(slot, format, view, ComponentMapping::default())
    }

    pub fn write_typed_srv_with_mapping(
        &self,
        slot: u32,
        format: TypedFormat,
        view: Option<(&Buffer, Range<u32>)>,
        components: ComponentMapping,
    ) -> Result<()> {
        self.write_storage(
            self.buffer(slot, StorageAccess::ReadOnly)?,
            Some(format),
            components,
            view,
            None,
        )
    }

    pub fn write_typed_uav(
        &self,
        slot: u32,
        format: TypedFormat,
        view: Option<(&Buffer, Range<u32>)>,
    ) -> Result<()> {
        let table = self.uav(slot)?;
        table.write_storage(
            table.buffer(slot, StorageAccess::ReadWrite)?,
            Some(format),
            ComponentMapping::default(),
            view,
            None,
        )
    }

    pub fn write_uav_with_counter(
        &self,
        slot: u32,
        view: (&Buffer, Range<u32>),
        counter: (&Buffer, u32),
    ) -> Result<()> {
        let table = self.uav(slot)?;
        table.write_storage(
            table.buffer(slot, StorageAccess::ReadWrite)?,
            None,
            ComponentMapping::default(),
            Some(view),
            Some(counter),
        )
    }

    pub(super) fn write_feedback(
        &self,
        slot: u32,
        map: feedback::Map,
        paired: Option<Texture>,
    ) -> Result<()> {
        let reflected = self.buffer(slot, StorageAccess::ReadWrite)?;
        let StorageKind::Feedback { min_mip, array } = reflected.kind else {
            return Err(Error::INVALID_ARGUMENT);
        };
        let desc = map.description();
        if !self.0.device.same_device(map.device())
            || min_mip != desc.min_mip()
            || !array && desc.shape.layers != 1
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        // A null pair suppresses only shader writes. The descriptor still
        // identifies its live map for explicit clears.
        let view = paired.as_ref().map(|_| StorageView {
            buffer: map.memory().clone(),
            size: map.memory().size(),
            offset: 0,
            counter: None,
            typed_format: None,
            components: Default::default(),
        });
        self.update(
            Register::Unordered,
            slot,
            paired.map(|t| Retained::Feedback(map, t)),
            |views| set(&mut views.writes, slot, view),
        )
    }

    fn write_storage(
        &self,
        reflected: StorageUse,
        format: Option<TypedFormat>,
        components: ComponentMapping,
        view: Option<(&Buffer, Range<u32>)>,
        counter: Option<(&Buffer, u32)>,
    ) -> Result<()> {
        let writable = reflected.access == StorageAccess::ReadWrite;
        let stride = match (reflected.kind, format) {
            (StorageKind::Raw, None) => 4,
            (StorageKind::Structured { stride }, None) => stride,
            (StorageKind::Typed { component, atomic }, Some(format)) => {
                let layout = format.buffer_view().ok_or(Error::UNSUPPORTED)?;
                if layout.component != component
                    || writable && !layout.writable()
                    || atomic
                        && !matches!(
                            format,
                            TypedFormat::R32Float | TypedFormat::R32Uint | TypedFormat::R32Sint
                        )
                {
                    return Err(Error::INVALID_ARGUMENT);
                }
                format.bytes_per_pixel()
            }
            _ => return Err(Error::INVALID_ARGUMENT),
        };
        let used = writable && self.0.shader.uses_counter(reflected.slot);
        let mut keep_counter = None;
        let (retained, descriptor) = if let Some((buffer, range)) = view {
            if !self.0.device.same_device(buffer.device())
                || range.is_empty()
                || stride == 0
                || !range.start.is_multiple_of(stride)
                || !range.end.is_multiple_of(stride)
                || buffer.heap_type() == HeapType::Readback
                || writable && !buffer.allows_uav()
            {
                return Err(Error::INVALID_ARGUMENT);
            }
            let size = range.end - range.start;
            let offset = buffer.offset(range.start, size)?;
            if !offset.is_multiple_of(if format.is_some() { stride } else { 4 }) {
                return Err(Error::UNSUPPORTED);
            }
            let counter = if let Some((word, at)) = counter {
                if !writable || !matches!(reflected.kind, StorageKind::Structured { .. }) {
                    return Err(Error::INVALID_ARGUMENT);
                }
                let at = buffer.counter_address(word, at)?;
                if used {
                    keep_counter = Some(Retained::Buffer(word.clone(), at..at + 4));
                    Some(word.memory().range_view(at, 4))
                } else {
                    None
                }
            } else if used {
                return Err(Error::INVALID_ARGUMENT);
            } else {
                None
            };
            (
                Some(Retained::Buffer(buffer.clone(), offset..offset + size)),
                Some(StorageView {
                    buffer: buffer.memory().clone(),
                    offset,
                    size,
                    counter,
                    typed_format: format,
                    components,
                }),
            )
        } else {
            (None, None)
        };
        let register = if writable {
            Register::Unordered
        } else {
            Register::Resource
        };
        self.update(register, reflected.slot, retained, |views| {
            let slots = if writable {
                &mut views.writes
            } else {
                &mut views.reads
            };
            set(slots, reflected.slot, descriptor)?;
            if used {
                let key = (Register::Counter, reflected.slot);
                if let Some(word) = keep_counter {
                    views.resources.insert(key, word);
                } else {
                    views.resources.remove(&key);
                }
            }
            Ok(())
        })
    }

    pub fn write_cbv(&self, slot: u32, view: Option<(&Buffer, Range<u32>)>) -> Result<()> {
        if view
            .as_ref()
            .is_some_and(|(_, range)| !range.end.is_multiple_of(256))
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.bind_constant_buffer(slot, view)
    }

    pub(super) fn bind_indirect(
        &self,
        slot: u32,
        kind: super::root::Kind,
        memory: &BufferMemory,
        stride: u32,
    ) -> Result<()> {
        use super::root::Kind;
        match kind {
            Kind::Constants(_) | Kind::Cbv => {
                self.update(Register::Constant, slot, None, |views| {
                    let data = memory.range_view(0, stride);
                    match self.0.shader {
                        Layout::Graphics(..) => set(
                            &mut views.graphics_constants,
                            slot,
                            Some(BufferData::Device(data)),
                        ),
                        _ => set(&mut views.constants, slot, Some(data)),
                    }
                })
            }
            Kind::Srv | Kind::Uav => {
                let descriptor = StorageView {
                    offset: 0,
                    size: if memory.shares_indirect_uavs() {
                        memory.size()
                    } else {
                        memory.size() - memory.size() % stride
                    },
                    buffer: memory.clone(),
                    counter: None,
                    components: Default::default(),
                    typed_format: None,
                };
                let write = kind == Kind::Uav;
                self.update(
                    if write {
                        Register::Unordered
                    } else {
                        Register::Resource
                    },
                    slot,
                    None,
                    |views| {
                        set(
                            if write {
                                &mut views.writes
                            } else {
                                &mut views.reads
                            },
                            slot,
                            Some(descriptor),
                        )
                    },
                )
            }
            Kind::Table(_) => Err(Error::INVALID_ARGUMENT),
        }
    }

    pub(super) fn write_constants(&self, slot: u32, bytes: &[u8]) -> Result<()> {
        self.update(Register::Constant, slot, None, |views| {
            match self.0.shader {
                Layout::Compute(_) | Layout::Producer(..) => set(
                    &mut views.constants,
                    slot,
                    Some(BufferMemory::new(bytes.into())),
                ),
                Layout::Graphics(..) => set(
                    &mut views.graphics_constants,
                    slot,
                    Some(BufferData::Host(bytes.into())),
                ),
            }
        })
    }

    pub(super) fn bind_constant_buffer(
        &self,
        slot: u32,
        view: Option<(&Buffer, Range<u32>)>,
    ) -> Result<()> {
        self.0.device.check_live()?;
        if !self.0.shader.constant(slot) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let (retained, descriptor) = if let Some((buffer, range)) = view {
            if !self.0.device.same_device(buffer.device())
                || range.is_empty()
                || !range.start.is_multiple_of(256)
                || !range.end.is_multiple_of(16)
                || range.end - range.start > 65536
                || buffer.heap_type() == HeapType::Readback
            {
                return Err(Error::INVALID_ARGUMENT);
            }
            let size = range.end - range.start;
            let offset = buffer.offset(range.start, size)?;
            (
                Some(Retained::Buffer(buffer.clone(), offset..offset + size)),
                Some(buffer.memory().range_view(offset, size)),
            )
        } else {
            (None, None)
        };
        self.update(Register::Constant, slot, retained, |views| {
            match self.0.shader {
                Layout::Compute(_) | Layout::Producer(..) => {
                    set(&mut views.constants, slot, descriptor)
                }
                Layout::Graphics(..) => set(
                    &mut views.graphics_constants,
                    slot,
                    descriptor.map(BufferData::Device),
                ),
            }
        })
    }

    pub fn write_texture_srv(&self, slot: u32, texture: Option<&Texture>) -> Result<()> {
        self.write_texture_srv_with_mapping(slot, texture, ComponentMapping::default())
    }

    pub fn write_texture_srv_with_mapping(
        &self,
        slot: u32,
        texture: Option<&Texture>,
        components: ComponentMapping,
    ) -> Result<()> {
        self.write_sampled_view(
            slot,
            texture.map(|t| {
                (
                    t,
                    super::texture::SampleRange {
                        components,
                        ..t.full_range()
                    },
                )
            }),
        )
    }

    pub(super) fn write_sampled_view(
        &self,
        slot: u32,
        texture: Option<(&Texture, super::texture::SampleRange)>,
    ) -> Result<()> {
        self.0.device.check_live()?;
        let (stage, textures, _) = self.0.shader.sampled();
        let declared = textures
            .iter()
            .find(|v| v.stage == stage && v.slot == slot)
            .ok_or(Error::INVALID_ARGUMENT)?;
        if let Some((t, range)) = texture {
            let range = self.validate_sampled(declared, t, range)?;
            let planes = t.sample_planes(range)?;
            let view = range.sampled_view(t, range.images(&planes)?);
            self.bind_sampled(declared, view, planes)
        } else {
            self.update(Register::Resource, slot, None, |views| {
                set(&mut views.textures, slot, None)
            })
        }
    }

    // Null descriptors still have a dimension and scalar type. Check these
    // before replacing a live binding with the renderer's shared null lane.
    pub(super) fn write_null_texture(
        &self,
        slot: u32,
        write: bool,
        dimension: crate::graphics::modern::TextureDimension,
        format: PixelFormat,
    ) -> Result<()> {
        let expected = component(format);
        if write {
            let declared = self
                .0
                .shader
                .storage_textures()
                .iter()
                .find(|u| u.slot == slot)
                .ok_or(Error::INVALID_ARGUMENT)?;
            check_storage_texture(declared, dimension, format)?;
            self.write_storage_view(slot, None)
        } else {
            let (stage, textures, _) = self.0.shader.sampled();
            if !textures.iter().any(|t| {
                t.stage == stage
                    && t.slot == slot
                    && t.dimension == dimension
                    && t.component == expected
            }) {
                return Err(Error::INVALID_ARGUMENT);
            }
            self.write_sampled_view(slot, None)
        }
    }

    pub fn write_texture_uav(&self, slot: u32, texture: Option<&Texture>) -> Result<()> {
        self.uav(slot)?.write_storage_view(
            slot,
            texture.map(|t| {
                (
                    t,
                    super::texture::SampleRange {
                        levels: 1,
                        ..t.full_range()
                    },
                )
            }),
        )
    }

    pub(super) fn write_storage_view(
        &self,
        slot: u32,
        texture: Option<(&Texture, super::texture::SampleRange)>,
    ) -> Result<()> {
        self.0.device.check_live()?;
        let declared = self
            .0
            .shader
            .storage_textures()
            .iter()
            .find(|v| v.slot == slot)
            .ok_or(Error::INVALID_ARGUMENT)?;
        let (retained, view) = if let Some((texture, range)) = texture {
            if !self.0.device.same_device(&texture.color.device)
                || texture.lease.is_some()
                || texture.flags() & 4 == 0
                || range.levels != 1
            {
                return Err(Error::INVALID_ARGUMENT);
            }
            let range = texture.sample_range(range)?;
            check_storage_texture(declared, range.dimension, range.format)?;
            let planes = texture.sample_planes(range)?;
            let view = StorageTextureView {
                images: range.images(&planes)?,
                dimension: range.dimension,
            };
            (Some(Retained::Texture(planes, 0)), Some(view))
        } else {
            (None, None)
        };
        self.update(Register::Unordered, slot, retained, |views| {
            set(&mut views.graphics_storage_textures, slot, view)
        })
    }

    fn sampler(&self, slot: u32) -> Result<&SamplerUse> {
        self.0.device.check_live()?;
        let (stage, _, samplers) = self.0.shader.sampled();
        samplers
            .iter()
            .find(|v| v.stage == stage && v.slot == slot)
            .ok_or(Error::INVALID_ARGUMENT)
    }

    pub(super) fn indexed_sampler_comparison(&self, slot: u32) -> Result<bool> {
        let sampler = self.sampler(slot)?;
        sampler
            .indexed
            .then_some(sampler.comparison)
            .ok_or(Error::INVALID_ARGUMENT)
    }

    pub(super) fn bind_sampler_array(
        &self,
        comparison: bool,
        srv: u32,
        states: impl ExactSizeIterator<Item = Option<SamplerBinding>>,
    ) -> Result<()> {
        if states.len() > SamplerUse::LINKED_SLOTS {
            return Err(Error::INVALID_ARGUMENT);
        }
        // One 36-byte structured record. Format-dependent border conversion
        // happens at the sampling site so several SRVs can share this table.
        let mut rows = Vec::new();
        let size = states.len().max(1) * 36;
        rows.try_reserve_exact(size)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        rows.resize(size, 0);
        for (row, state) in rows.chunks_exact_mut(36).zip(states) {
            let Some(state) = state.filter(|s| s.comparison().is_some() == comparison) else {
                continue;
            };
            check_sampler(comparison, state)?;
            let desc = state.desc();
            let [r, g, b, a] = state.border_color().map(f32::to_bits);
            let words = [
                state.comparison().map_or(0, |op| op as u32 + 1),
                state.addressed_modes(),
                desc.lod_min.to_bits(),
                desc.lod_max.to_bits(),
                r,
                g,
                b,
                a,
                state.lod_bias().to_bits(),
            ];
            row.copy_from_slice(words.map(u32::to_le_bytes).as_flattened());
        }
        self.bind_synthetic_srv(
            srv,
            BufferMemory::new(rows.into()),
            None,
            ComponentMapping::default(),
        )
    }

    // An indirect range may share its table with another shader that uses
    // the opposite sampler class. Treat those unreferenced slots as holes.
    pub(super) fn bind_projected_sampler(&self, slot: u32, state: SamplerBinding) -> Result<()> {
        let declared = self.sampler(slot)?;
        self.set_sampler(
            declared,
            (state.comparison().is_some() == declared.comparison).then_some(state),
        )
    }

    pub fn write_sampler(&self, slot: u32, sampler: Option<SamplerBinding>) -> Result<()> {
        self.set_sampler(self.sampler(slot)?, sampler)
    }

    fn set_sampler(&self, declared: &SamplerUse, sampler: Option<SamplerBinding>) -> Result<()> {
        if declared.indexed {
            return Err(Error::INVALID_ARGUMENT);
        }
        if let Some(sampler) = sampler {
            check_sampler(declared.comparison, sampler)?;
        }
        let mut views = self.0.views.borrow_mut();
        set(
            &mut Rc::make_mut(&mut views).samplers,
            declared.slot,
            sampler,
        )
    }
}

fn check_sampler(comparison: bool, state: SamplerBinding) -> Result<()> {
    let desc = state.desc();
    if state.comparison().is_some() != comparison
        || !desc.lod_min.is_finite()
        || !desc.lod_max.is_finite()
        || desc.lod_min > desc.lod_max
    {
        return Err(Error::INVALID_ARGUMENT);
    }
    Ok(())
}

fn component(format: PixelFormat) -> ComponentType {
    match format {
        PixelFormat::Typed(f) => f
            .buffer_view()
            .map_or(ComponentType::Float, |v| v.component),
        _ => ComponentType::Float,
    }
}

fn check_storage_texture(
    declared: &StorageTextureUse,
    dimension: crate::graphics::modern::TextureDimension,
    format: PixelFormat,
) -> Result<()> {
    if declared.dimension != dimension
        || declared.component != component(format)
        || declared.atomic()
            && !matches!(
                format,
                PixelFormat::Typed(TypedFormat::R32Uint | TypedFormat::R32Sint)
            )
    {
        return Err(Error::UNSUPPORTED);
    }
    Ok(())
}

impl super::texture::SampleRange {
    pub(super) fn component(self) -> ComponentType {
        match self.aspect {
            TextureAspect::Stencil => ComponentType::Uint,
            TextureAspect::Depth => ComponentType::Float,
            TextureAspect::Color => component(self.format),
        }
    }
}

fn check_texture(
    declared: &TextureUse,
    texture: &Texture,
    range: super::texture::SampleRange,
) -> Result<()> {
    if declared.dimension != range.dimension
        || declared.component != range.component()
        || declared.samples != 0 && declared.samples != texture.sample_count()
    {
        return Err(Error::UNSUPPORTED);
    }
    Ok(())
}
