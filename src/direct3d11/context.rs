use super::{
    Buffer, BufferBind, Error, ImmediateContext, RenderTargetView, Result, TextureStorage,
    resources::BufferStorage,
};
use crate::{
    graphics::{
        Cull, DeviceLimits,
        modern::Viewport,
        programmable::{Assembly, IndexWidth},
    },
    shaders::ShaderStage,
};
use std::{cell::RefCell, rc::Rc};

pub(super) const VERTEX_SLOTS: usize = 32;
const CONSTANT_SLOTS: usize = 14;

pub(super) struct ContextState {
    pub(super) bindings: RefCell<Bindings>,
    pub(super) limits: DeviceLimits,
}

#[derive(Default)]
pub(super) struct Bindings {
    // Only external child handles retain the device. The context keeps their storage alive.
    target: Option<Rc<TextureStorage>>,
    vertex: [Option<VertexBinding>; VERTEX_SLOTS],
    index: Option<IndexBinding>,
    constants: [[Option<Rc<BufferStorage>>; CONSTANT_SLOTS]; 2],
    viewport: Option<Viewport>,
    topology: Option<Assembly>,
    cull: Option<Cull>,
}

struct VertexBinding {
    resource: Rc<BufferStorage>,
    stride: u32,
    offset: u32,
}

struct IndexBinding {
    resource: Rc<BufferStorage>,
    format: IndexWidth,
    offset: u32,
}

fn stage_index(stage: ShaderStage) -> usize {
    match stage {
        ShaderStage::Vertex => 0,
        ShaderStage::Pixel => 1,
    }
}

impl ImmediateContext {
    pub fn set_render_target(&self, target: Option<&RenderTargetView>) -> Result<()> {
        self.0.dxgi_device().check_live()?;
        if target.is_some_and(|view| !self.0.same_object(&view.0)) {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.0.context_state().bindings.borrow_mut().target = target.map(|view| view.1.clone());
        Ok(())
    }

    pub fn render_target(&self) -> Option<RenderTargetView> {
        let bound = self.0.context_state().bindings.borrow();
        Some(RenderTargetView(self.0.clone(), bound.target.clone()?))
    }

    pub fn set_vertex_buffer(
        &self,
        slot: u32,
        buffer: Option<&Buffer>,
        stride: u32,
        offset: u32,
    ) -> Result<()> {
        let state = self.0.context_state();
        let resource = self.bind_buffer(buffer, BufferBind::VERTEX)?;
        if slot as usize >= VERTEX_SLOTS
            || resource.as_ref().is_some_and(|resource| {
                offset > resource.desc.byte_width || stride > state.limits.stride
            })
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        state.bindings.borrow_mut().vertex[slot as usize] =
            resource.map(|resource| VertexBinding {
                resource,
                stride,
                offset,
            });
        Ok(())
    }

    pub fn vertex_buffer(&self, slot: u32) -> Option<(Buffer, u32, u32)> {
        let bindings = self.0.context_state().bindings.borrow();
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
        let alignment = match format {
            IndexWidth::U16 => 2,
            IndexWidth::U32 => 4,
        };
        if resource.as_ref().is_some_and(|resource| {
            offset > resource.desc.byte_width || !offset.is_multiple_of(alignment)
        }) {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.0.context_state().bindings.borrow_mut().index =
            resource.map(|resource| IndexBinding {
                resource,
                format,
                offset,
            });
        Ok(())
    }

    pub fn index_buffer(&self) -> Option<(Buffer, IndexWidth, u32)> {
        let bindings = self.0.context_state().bindings.borrow();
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
        let resource = self.bind_buffer(buffer, BufferBind::CONSTANT)?;
        if slot as usize >= CONSTANT_SLOTS {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.0.context_state().bindings.borrow_mut().constants[stage_index(stage)][slot as usize] =
            resource;
        Ok(())
    }

    pub fn constant_buffer(&self, stage: ShaderStage, slot: u32) -> Option<Buffer> {
        let bindings = self.0.context_state().bindings.borrow();
        let resource = bindings.constants[stage_index(stage)]
            .get(slot as usize)?
            .clone()?;
        Some(Buffer(self.0.clone(), resource))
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
        Ok(buffer.map(|buffer| buffer.1.clone()))
    }

    pub fn set_viewport(&self, viewport: Option<Viewport>) -> Result<()> {
        self.0.dxgi_device().check_live()?;
        if viewport.is_some_and(|viewport| {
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
                || viewport.x < -32_768.0
                || viewport.y < -32_768.0
                || viewport.width < 0.0
                || viewport.height < 0.0
                || viewport.x + viewport.width > 32_767.0
                || viewport.y + viewport.height > 32_767.0
                || viewport.near < 0.0
                || viewport.far > 1.0
                || viewport.near > viewport.far
        }) {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.0.context_state().bindings.borrow_mut().viewport = viewport;
        Ok(())
    }

    pub fn viewport(&self) -> Option<Viewport> {
        self.0.context_state().bindings.borrow().viewport
    }

    pub fn set_topology(&self, topology: Option<Assembly>) -> Result<()> {
        self.0.dxgi_device().check_live()?;
        self.0.context_state().bindings.borrow_mut().topology = topology;
        Ok(())
    }

    pub fn topology(&self) -> Option<Assembly> {
        self.0.context_state().bindings.borrow().topology
    }

    pub fn set_cull_mode(&self, cull: Cull) -> Result<()> {
        self.0.dxgi_device().check_live()?;
        self.0.context_state().bindings.borrow_mut().cull = Some(cull);
        Ok(())
    }

    pub fn cull_mode(&self) -> Cull {
        self.0
            .context_state()
            .bindings
            .borrow()
            .cull
            .unwrap_or(Cull::CounterClockwise)
    }

    pub fn clear_state(&self) -> Result<()> {
        self.0.dxgi_device().check_live()?;
        *self.0.context_state().bindings.borrow_mut() = Bindings::default();
        Ok(())
    }
}
