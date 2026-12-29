use super::{
    Buffer, CommandList, Device, Error, QueueType, ResourceState as S, Result,
    commands::Command,
    descriptors::{Bindings, ShaderTable},
    root::heap::SharedArrays,
    state::GroupStates,
};
use crate::{
    graphics::{
        CountedIndirect, Renderer,
        modern::{Dispatch, DispatchGroups, StorageTexture, StorageView},
    },
    shaders::{
        ShaderError, ShaderFault,
        dxbc::{BindingModel, ComputeShader, dispatch_roots::Layout as StreamLayout},
    },
};
use std::{cell::RefCell, collections::VecDeque, rc::Rc};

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
    device: super::device::Owner,
    pub(super) shader: Rc<ComputeShader>,
    counted: Rc<CountedDispatch>,
}

struct Variant {
    stride: u32,
    layout: Option<StreamLayout>,
    shader: Rc<ComputeShader>,
}
struct CountedDispatch {
    code: Box<[u8]>,
    model: BindingModel,
    variants: RefCell<VecDeque<Variant>>,
}

impl CountedDispatch {
    fn shader(&self, stride: u32, layout: Option<&StreamLayout>) -> Result<Rc<ComputeShader>> {
        // The stride is part of the generated shader. Keep alternating signatures
        // warm across both group passes without retaining unbounded guest variants.
        const VARIANTS: usize = 4;
        let mut variants = self.variants.borrow_mut();
        if let Some(v) = variants
            .iter()
            .find(|v| v.stride == stride && v.layout.as_ref() == layout)
        {
            return Ok(v.shader.clone());
        }
        let mut shader = ComputeShader::dispatch_stream(&self.code, stride, self.model)?;
        if let Some(layout) = layout {
            shader.set_dispatch_roots(layout);
        }
        let shader = Rc::new(shader);
        if variants.len() == VARIANTS {
            variants.pop_front();
        }
        variants.push_back(Variant {
            stride,
            layout: layout.cloned(),
            shader: shader.clone(),
        });
        Ok(shader)
    }
}

impl Device {
    pub fn create_compute_pipeline(&self, code: &[u8]) -> Result<ComputePipeline> {
        let (code, registers) = super::root::shader(code)?;
        self.compile_compute(&code, registers.binding_model())
    }

    pub(super) fn compile_compute(
        &self,
        code: &[u8],
        model: BindingModel,
    ) -> Result<ComputePipeline> {
        self.check_live()?;
        let shader = ComputeShader::parse_with_bindings(code, model)?;
        Ok(ComputePipeline {
            device: self.owner(),
            shader: Rc::new(shader),
            counted: Rc::new(CountedDispatch {
                code: code.into(),
                model,
                variants: RefCell::default(),
            }),
        })
    }
}

pub(super) struct ComputeBindings {
    pipeline: ComputePipeline,
    views: Rc<Bindings>,
}

#[derive(Clone)]
pub struct ComputeTable {
    pipeline: ComputePipeline,
    table: ShaderTable,
    pub(super) next_layout: Option<Rc<Self>>,
}

impl std::ops::Deref for ComputeTable {
    type Target = ShaderTable;

    fn deref(&self) -> &Self::Target {
        &self.table
    }
}

impl ComputePipeline {
    pub fn create_table(&self) -> Result<ComputeTable> {
        self.device.check_live()?;
        Ok(ComputeTable {
            next_layout: None,
            pipeline: self.clone(),
            table: ShaderTable::compute(self.device.clone(), self.shader.clone()),
        })
    }
}

impl ComputeTable {
    pub(super) fn capture(
        &self,
        device: &Device,
        shared: &mut SharedArrays,
    ) -> Result<ComputeBindings> {
        if !device.dxgi_device().same_device(&self.pipeline.device) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let mut table = self;
        while let Some(next) = table.next_layout.as_deref()
            && table.table.exceeds_projection()
        {
            table = next;
        }
        shared.begin_table();
        let views = table.table.snapshot_with_arrays(shared)?;
        Ok(ComputeBindings {
            pipeline: table.pipeline.clone(),
            views: views.isolate_reads(&views)?,
        })
    }
}

impl CommandList {
    pub fn set_compute_table(&mut self, table: &ComputeTable) {
        self.record(
            if matches!(self.kind(), QueueType::Direct | QueueType::Compute)
                && self.device().same_device(&table.pipeline.device)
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

    pub fn uav_texture_barrier(&mut self, texture: &super::Texture) {
        if !self.device().same_device(texture.dxgi_device()) || texture.flags() & 4 == 0 {
            self.defer_error(Error::INVALID_ARGUMENT);
            return;
        }
        // Separate WebGPU usage scopes order all prior UAV writes without
        // changing any mip's resource state.
        self.uav_barrier(None)
    }

    pub fn uav_barrier(&mut self, buffer: Option<&Buffer>) {
        self.record(
            if matches!(self.kind(), QueueType::Direct | QueueType::Compute)
                && buffer.is_none_or(|b| self.device().same_device(b.device()) && b.allows_uav())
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
        self.views.validate(states, S::NON_PIXEL_SHADER_RESOURCE)
    }

    pub(super) fn writes(&self, buffer: &Buffer) -> bool {
        self.views
            .writes
            .iter()
            .flatten()
            .any(|w| w.buffer.id() == buffer.memory().id())
    }
    pub(super) fn check_counted(
        &self,
        span: CountedIndirect<'_>,
        layout: Option<&StreamLayout>,
    ) -> Result<()> {
        if self.views.writes.iter().flatten().any(|write| {
            let id = write.buffer.id();
            id == span.source.id() || id == span.count.id()
        }) {
            return Err(Error::UNSUPPORTED);
        }
        self.pipeline.counted.shader(span.stride, layout)?;
        Ok(())
    }

    pub(super) fn dispatch_stream(
        &self,
        renderer: &mut impl Renderer,
        span: CountedIndirect<'_>,
        layout: Option<&StreamLayout>,
        queries: &super::queries::Active,
    ) -> Result<()> {
        let shader = self.pipeline.counted.shader(span.stride, layout)?;
        let [.., args, count] = shader.storage_buffers() else {
            unreachable!()
        };
        let mut reads = self.views.reads.clone();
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
            (
                count.slot,
                span.count,
                span.count_offset,
                if layout.is_some() {
                    span.count.size()
                } else {
                    4
                },
            ),
        ] {
            reads[slot as usize] = Some(StorageView {
                buffer: memory.clone(),
                counter: None,
                components: Default::default(),
                typed_format: None,
                offset,
                size,
            });
        }
        let storage = self.views.storage_textures(shader.storage_textures())?;
        self.views.gather_arrays(renderer)?;
        renderer.dispatch_modern(&Dispatch {
            shader: &shader,
            shader_resources: &reads,
            ..self.packet(DispatchGroups::Direct([1; 3]), queries, &storage)
        })?;
        Ok(())
    }

    pub(super) fn dispatch(
        &self,
        renderer: &mut impl Renderer,
        groups: DispatchGroups<'_>,
        queries: &super::queries::Active,
    ) -> Result<()> {
        let storage = self
            .views
            .storage_textures(self.pipeline.shader.storage_textures())?;
        self.views.gather_arrays(renderer)?;
        renderer.dispatch_modern(&self.packet(groups, queries, &storage))?;
        Ok(())
    }

    fn packet<'a>(
        &'a self,
        groups: DispatchGroups<'a>,
        queries: &'a super::queries::Active,
        storage: &'a [Option<StorageTexture<'a>>],
    ) -> Dispatch<'a> {
        Dispatch {
            shader: &self.pipeline.shader,
            predicate: queries.predicate.as_ref(),
            groups,
            pipeline_statistics: &queries.pipeline,
            constants: &self.views.constants,
            shader_resources: &self.views.reads,
            unordered_access: &self.views.writes,
            storage_textures: storage,
            textures: &self.views.textures,
            samplers: &self.views.samplers,
        }
    }
}
