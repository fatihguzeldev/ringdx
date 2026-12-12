use super::{
    Buffer, CommandList, Device, Error, HeapType, QueueType, ResourceState as S, Result,
    commands::Command, state::GroupStates,
};
use crate::{
    dxgi,
    graphics::{
        CountedIndirect, Renderer,
        modern::{BufferMemory, Dispatch, DispatchGroups, StorageView},
    },
    shaders::{
        ShaderError, ShaderFault,
        dxbc::{ComputeShader, StorageAccess, StorageKind},
    },
};
use std::{cell::RefCell, collections::VecDeque, ops::Range, rc::Rc};

impl From<ShaderError> for Error {
    fn from(error: ShaderError) -> Self {
        match error.fault {
            ShaderFault::Invalid => Self::INVALID_ARGUMENT,
            ShaderFault::Unsupported => Self::UNSUPPORTED,
        }
    }
}

#[derive(Clone)]
pub struct ComputePipeline {
    device: dxgi::Device,
    shader: Rc<ComputeShader>,
    counted: Rc<CountedDispatch>,
}

struct CountedDispatch {
    code: Box<[u8]>,
    variants: RefCell<VecDeque<(u32, Rc<ComputeShader>)>>,
}

impl CountedDispatch {
    fn shader(&self, stride: u32) -> Result<Rc<ComputeShader>> {
        // The stride is part of the generated shader. Keep alternating signatures
        // warm across both group passes without retaining unbounded guest variants.
        const VARIANTS: usize = 4;
        let mut variants = self.variants.borrow_mut();
        if let Some((_, shader)) = variants.iter().find(|(cached, _)| *cached == stride) {
            return Ok(shader.clone());
        }
        let shader = Rc::new(ComputeShader::dispatch_stream(&self.code, stride)?);
        if variants.len() == VARIANTS {
            variants.pop_front();
        }
        variants.push_back((stride, shader.clone()));
        Ok(shader)
    }
}

impl Device {
    pub fn create_compute_pipeline(&self, code: &[u8]) -> Result<ComputePipeline> {
        self.check_live()?;
        let shader = ComputeShader::parse(code)?;
        if !shader.storage_textures().is_empty()
            || !shader.textures().is_empty()
            || !shader.samplers().is_empty()
            || !shader.counters().is_empty()
            || shader
                .storage_buffers()
                .iter()
                .any(|view| matches!(view.kind, StorageKind::Typed { .. }))
        {
            return Err(Error::UNSUPPORTED);
        }
        Ok(ComputePipeline {
            device: self.dxgi_device().clone(),
            shader: Rc::new(shader),
            counted: Rc::new(CountedDispatch {
                code: code.into(),
                variants: RefCell::default(),
            }),
        })
    }
}

#[derive(Clone)]
pub(super) struct ComputeBindings {
    pipeline: ComputePipeline,
    reads: Vec<Option<StorageView>>,
    writes: Vec<Option<StorageView>>,
    constants: Vec<Option<BufferMemory>>,
    // Keep the D3D resource state for each reflected slot next to the backend views.
    resources: Vec<Option<Buffer>>,
}

/// Volatile buffer descriptors. Each accepted group pins the then-current version.
#[derive(Clone)]
pub struct ComputeTable(Rc<RefCell<Rc<ComputeBindings>>>);

impl ComputePipeline {
    pub fn create_table(&self) -> Result<ComputeTable> {
        self.device.check_live()?;
        let shader = &self.shader;
        let mut counts = [0; 2];
        for view in shader.storage_buffers() {
            let n = &mut counts[usize::from(view.access == StorageAccess::ReadWrite)];
            *n = (*n).max(view.slot as usize + 1);
        }
        let constants = shader
            .constant_buffers()
            .iter()
            .map(|c| c.slot as usize + 1)
            .max()
            .unwrap_or(0);
        let size = shader.storage_buffers().len() + shader.constant_buffers().len();
        Ok(ComputeTable(Rc::new(RefCell::new(Rc::new(
            ComputeBindings {
                pipeline: self.clone(),
                reads: vec![None; counts[0]],
                writes: vec![None; counts[1]],
                constants: vec![None; constants],
                resources: vec![None; size],
            },
        )))))
    }
}

impl ComputeTable {
    pub(super) fn snapshot(&self) -> Rc<ComputeBindings> {
        self.0.borrow().clone()
    }

    pub fn write_srv(&self, slot: u32, view: Option<(&Buffer, Range<u32>)>) -> Result<()> {
        self.write_storage(StorageAccess::ReadOnly, slot, view)
    }

    pub fn write_uav(&self, slot: u32, view: Option<(&Buffer, Range<u32>)>) -> Result<()> {
        self.write_storage(StorageAccess::ReadWrite, slot, view)
    }

    fn write_storage(
        &self,
        access: StorageAccess,
        slot: u32,
        view: Option<(&Buffer, Range<u32>)>,
    ) -> Result<()> {
        let mut bindings = self.0.borrow_mut();
        let pipeline = &bindings.pipeline;
        pipeline.device.check_live()?;
        let (index, reflected) = pipeline
            .shader
            .storage_buffers()
            .iter()
            .enumerate()
            .find(|(_, s)| s.slot == slot && s.access == access)
            .ok_or(Error::INVALID_ARGUMENT)?;
        let stride = match reflected.kind {
            StorageKind::Raw => 4,
            StorageKind::Structured { stride } => stride,
            StorageKind::Typed { .. } => return Err(Error::UNSUPPORTED),
        };
        let descriptor = if let Some((buffer, range)) = &view {
            if !pipeline.device.same_device(buffer.device())
                || range.is_empty()
                || stride == 0
                || !range.start.is_multiple_of(stride)
                || !range.end.is_multiple_of(stride)
                || buffer.heap_type() == HeapType::Readback
                || access == StorageAccess::ReadWrite && buffer.heap_type() != HeapType::Default
            {
                return Err(Error::INVALID_ARGUMENT);
            }
            let size = range.end - range.start;
            Some(StorageView {
                buffer: buffer.memory().clone(),
                offset: buffer.offset(range.start, size)?,
                size,
                counter: None,
                typed_format: None,
            })
        } else {
            None
        };
        let bindings = Rc::make_mut(&mut bindings);
        match access {
            StorageAccess::ReadOnly => bindings.reads[slot as usize] = descriptor,
            StorageAccess::ReadWrite => bindings.writes[slot as usize] = descriptor,
        }
        bindings.resources[index] = view.map(|(b, _)| b.clone());
        Ok(())
    }

    pub fn write_cbv(&self, slot: u32, view: Option<(&Buffer, Range<u32>)>) -> Result<()> {
        let mut bindings = self.0.borrow_mut();
        let pipeline = &bindings.pipeline;
        pipeline.device.check_live()?;
        let shader = &pipeline.shader;
        let index = shader.storage_buffers().len()
            + shader
                .constant_buffers()
                .iter()
                .position(|c| c.slot == slot)
                .ok_or(Error::INVALID_ARGUMENT)?;
        let descriptor = if let Some((buffer, range)) = &view {
            if !pipeline.device.same_device(buffer.device())
                || range.is_empty()
                || !range.start.is_multiple_of(256)
                || !range.end.is_multiple_of(256)
                || range.end - range.start > 65536
                || buffer.heap_type() == HeapType::Readback
            {
                return Err(Error::INVALID_ARGUMENT);
            }
            let size = range.end - range.start;
            Some(
                buffer
                    .memory()
                    .constant_view(buffer.offset(range.start, size)?, size),
            )
        } else {
            None
        };
        let bindings = Rc::make_mut(&mut bindings);
        bindings.constants[slot as usize] = descriptor;
        bindings.resources[index] = view.map(|(b, _)| b.clone());
        Ok(())
    }
}

impl CommandList {
    pub fn set_compute_table(&mut self, table: &ComputeTable) {
        self.record(
            if matches!(self.kind(), QueueType::Direct | QueueType::Compute)
                && self.device().same_device(&table.0.borrow().pipeline.device)
            {
                Ok(Command::Compute(table.clone()))
            } else {
                Err(Error::INVALID_ARGUMENT)
            },
        );
    }

    pub fn dispatch(&mut self, groups: [u32; 3]) {
        self.record(
            if matches!(self.kind(), QueueType::Direct | QueueType::Compute)
                && groups.into_iter().all(|n| n <= 65535)
            {
                Ok(Command::Dispatch(groups))
            } else {
                Err(Error::INVALID_ARGUMENT)
            },
        );
    }

    pub fn uav_barrier(&mut self, buffer: Option<&Buffer>) {
        self.record(
            if matches!(self.kind(), QueueType::Direct | QueueType::Compute)
                && buffer.is_none_or(|b| {
                    self.device().same_device(b.device()) && b.heap_type() == HeapType::Default
                })
            {
                Ok(Command::UavBarrier(buffer.cloned()))
            } else {
                Err(Error::INVALID_ARGUMENT)
            },
        );
    }
}

impl ComputeBindings {
    pub(super) fn validate<'a>(&'a self, states: &mut GroupStates<'a>) -> Result<()> {
        // The renderer treats writable storage as exclusive across a dispatch,
        // including nonoverlapping placed buffers on the same allocation.
        for (slot, write) in self.writes.iter().enumerate() {
            let Some(write) = write else { continue };
            if self
                .reads
                .iter()
                .chain(&self.writes[..slot])
                .flatten()
                .any(|other| other.buffer.id() == write.buffer.id())
            {
                return Err(Error::UNSUPPORTED);
            }
        }
        let views = self.pipeline.shader.storage_buffers();
        for (index, buffer) in self.resources.iter().enumerate() {
            let Some(buffer) = buffer else { continue };
            let usage = match views.get(index).map(|s| s.access) {
                Some(StorageAccess::ReadWrite) => S::UNORDERED_ACCESS,
                Some(StorageAccess::ReadOnly) => S::NON_PIXEL_SHADER_RESOURCE,
                None => S::VERTEX_AND_CONSTANT_BUFFER,
            };
            states.access_buffer(buffer, usage)?;
        }
        Ok(())
    }

    pub(super) fn check_counted(&self, span: CountedIndirect<'_>) -> Result<()> {
        if self.writes.iter().flatten().any(|write| {
            let id = write.buffer.id();
            id == span.source.id() || id == span.count.id()
        }) {
            return Err(Error::UNSUPPORTED);
        }
        self.pipeline.counted.shader(span.stride)?;
        Ok(())
    }

    pub(super) fn dispatch_stream(
        &self,
        renderer: &mut impl Renderer,
        span: CountedIndirect<'_>,
    ) -> Result<()> {
        let shader = self.pipeline.counted.shader(span.stride)?;
        let [.., args, count] = shader.storage_buffers() else {
            unreachable!()
        };
        let mut reads = self.reads.clone();
        reads.resize_with(
            reads.len().max(args.slot.max(count.slot) as usize + 1),
            || None,
        );
        for (slot, memory, offset, size) in [
            (
                args.slot,
                span.source,
                span.offset,
                span.records * span.stride,
            ),
            (count.slot, span.count, span.count_offset, 4),
        ] {
            reads[slot as usize] = Some(StorageView {
                buffer: memory.clone(),
                counter: None,
                typed_format: None,
                offset,
                size,
            });
        }
        renderer.dispatch_modern(&Dispatch {
            shader: &shader,
            shader_resources: &reads,
            ..self.packet(DispatchGroups::Direct([1; 3]))
        })?;
        Ok(())
    }

    pub(super) fn dispatch(
        &self,
        renderer: &mut impl Renderer,
        groups: DispatchGroups<'_>,
    ) -> Result<()> {
        renderer.dispatch_modern(&self.packet(groups))?;
        Ok(())
    }

    fn packet<'a>(&'a self, groups: DispatchGroups<'a>) -> Dispatch<'a> {
        Dispatch {
            shader: &self.pipeline.shader,
            predicate: None,
            groups,
            pipeline_statistics: &[],
            constants: &self.constants,
            shader_resources: &self.reads,
            unordered_access: &self.writes,
            storage_textures: &[],
            textures: &[],
            samplers: &[],
        }
    }
}
