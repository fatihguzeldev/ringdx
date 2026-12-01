use super::*;

/// Immutable bindings for repeat draws. Each call supplies its own range and live register banks.
pub struct PreparedDraw {
    colors: Vec<Option<Image>>,
    depth: Option<Image>,
    shader: Rc<PipelineShader>,
    fixed: Option<Rc<FixedBindings>>,
    streams: Vec<Stream>,
    indices: Option<Elements>,
    primitive: Assembly,
    base_vertex: i32,
    instances: u32,
    textures: Vec<Samples>,
    raster: Raster,
    viewport: Option<Viewport>,
    points: Option<PointSize>,
    scissor: Option<Rect>,
    stencil_reference: u32,
    blend_constant: Option<u32>,
}

impl PreparedDraw {
    pub(crate) fn capture(d: &Draw<'_>) -> Self {
        Self {
            colors: d.colors.to_vec(),
            depth: d.depth.cloned(),
            shader: d.shader.clone(),
            fixed: d.fixed.cloned(),
            streams: d.streams.to_vec(),
            indices: d.indices.cloned(),
            primitive: d.primitive,
            base_vertex: d.base_vertex,
            instances: d.instances,
            textures: d.textures.to_vec(),
            raster: d.raster.clone(),
            viewport: d.viewport,
            points: d.points,
            scissor: d.scissor,
            stencil_reference: d.stencil_reference,
            blend_constant: d.blend_constant,
        }
    }

    pub(crate) fn colors(&self) -> &[Option<Image>] {
        &self.colors
    }

    pub(crate) fn depth(&self) -> Option<&Image> {
        self.depth.as_ref()
    }

    pub fn packet<'a>(
        &'a self,
        range: Range<u32>,
        registers: [&'a Rc<ShaderUniforms>; 2],
    ) -> Draw<'a> {
        Draw {
            colors: self.colors(),
            depth: self.depth(),
            shader: &self.shader,
            fixed: self.fixed.as_ref(),
            registers,
            streams: &self.streams,
            indices: self.indices.as_ref(),
            primitive: self.primitive,
            range,
            base_vertex: self.base_vertex,
            instances: self.instances,
            textures: &self.textures,
            raster: self.raster.clone(),
            viewport: self.viewport,
            points: self.points,
            scissor: self.scissor,
            stencil_reference: self.stencil_reference,
            blend_constant: self.blend_constant,
        }
    }
}
