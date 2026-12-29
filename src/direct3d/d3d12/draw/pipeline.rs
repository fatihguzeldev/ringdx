use super::*;
use dxbc::BindingModel::Linked;
use modern::{
    Adjacency, InputTopology,
    stages::{self, StreamOutputElement},
};

#[derive(Default)]
pub struct ShaderSet<'a> {
    pub vertex: &'a [u8],
    pub pixel: &'a [u8],
    pub geometry: &'a [u8],
    pub hull: &'a [u8],
    pub domain: &'a [u8],
    pub outputs: &'a [(u8, StreamOutputElement<'a>)],
    pub strides: &'a [u32],
    pub rasterized: Option<u8>,
}

pub(crate) struct Element {
    pub semantic: String,
    pub index: u32,
    pub format: VertexFormat,
    pub offset: u32,
    pub slot: u32,
    pub instance_step: Option<u32>,
}

#[derive(Default)]
struct Layout {
    inputs: Vec<VertexInput>,
    steps: [u32; 32],
}

impl Layout {
    fn push(
        &mut self,
        attribute: VertexAttribute,
        slot: u32,
        instance_step: Option<u32>,
    ) -> Result<()> {
        if slot >= 32
            || attribute.location >= 32
            || !attribute
                .offset
                .is_multiple_of(attribute.format.bytes().min(4))
            || attribute
                .offset
                .checked_add(attribute.format.bytes())
                .is_none_or(|end| end > 2048)
            || self
                .inputs
                .iter()
                .flat_map(|s| &s.attributes)
                .any(|a| a.location == attribute.location)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let index = slot as usize;
        let per_instance = instance_step.is_some();
        let step = instance_step.unwrap_or(1);
        let stream = match self.inputs.binary_search_by_key(&slot, |s| s.slot) {
            Ok(i) if self.inputs[i].per_instance == per_instance && self.steps[index] == step => {
                &mut self.inputs[i]
            }
            Ok(_) => return Err(Error::INVALID_ARGUMENT),
            Err(i) => {
                self.steps[index] = step;
                self.inputs.insert(
                    i,
                    VertexInput {
                        slot,
                        attributes: Vec::new(),
                        per_instance,
                    },
                );
                &mut self.inputs[i]
            }
        };
        stream.attributes.push(attribute);
        Ok(())
    }
}

fn strip(topology: InputTopology) -> Option<InputTopology> {
    use Assembly::*;
    use InputTopology::{Adjacency as Adj, Regular};
    Some(match topology {
        Regular(Lines) => Regular(LineStrip),
        Regular(Triangles) => Regular(TriangleStrip),
        Adj(Adjacency::LineList) => Adj(Adjacency::LineStrip),
        Adj(Adjacency::TriangleList) => Adj(Adjacency::TriangleStrip),
        _ => return None,
    })
}

impl GraphicsPipeline {
    pub(in crate::direct3d::d3d12) fn inputs(&self) -> &[VertexInput] {
        if let Some(stage) = &self.tessellation {
            &stage.inputs
        } else if let Some(stage) = &self.geometry {
            &stage.inputs
        } else {
            self.pipeline.inputs()
        }
    }

    pub(in crate::direct3d::d3d12) fn accepts_topology(
        &self,
        topology: Option<InputTopology>,
    ) -> bool {
        self.mesh.is_some()
            || topology == Some(self.topology)
            || self.strip.is_some() && topology == strip(self.topology)
    }
}

impl Device {
    /// A single interleaved stream in signature location order.
    pub fn create_graphics_pipeline(
        &self,
        vertex: &[u8],
        pixel: &[u8],
        topology: Assembly,
        attributes: &[VertexAttribute],
    ) -> Result<GraphicsPipeline> {
        self.create_graphics_pipeline_stages(
            ShaderSet {
                vertex,
                pixel,
                ..Default::default()
            },
            InputTopology::Regular(topology),
            attributes,
        )
    }

    /// Link a complete set of stages with one interleaved vertex stream.
    /// UAVs at the same register and space are shared by all declaring stages.
    pub fn create_graphics_pipeline_stages(
        &self,
        shaders: ShaderSet<'_>,
        topology: InputTopology,
        attributes: &[VertexAttribute],
    ) -> Result<GraphicsPipeline> {
        self.check_live()?;
        let mut link = dxbc::RegisterLink::default();
        link.reserve_legacy([
            shaders.vertex,
            shaders.pixel,
            shaders.geometry,
            shaders.hull,
            shaders.domain,
        ])?;
        let range = |_, _, _| dxbc::BindingRange::Unlinked;
        let (vertex, _) = link.shader(shaders.vertex, &range)?;
        let (pixel, _) = link.shader(shaders.pixel, &range)?;
        let (geometry, _) = link.shader(shaders.geometry, &range)?;
        let (hull, _) = link.shader(shaders.hull, &range)?;
        let (domain, _) = link.shader(shaders.domain, &range)?;
        let vertex = dxbc::Shader::parse_with_bindings(&vertex, ShaderStage::Vertex, Linked)?;
        let mut layout = Layout::default();
        for attribute in attributes {
            layout.push(*attribute, 0, None)?;
        }
        self.compile_graphics(
            vertex,
            ShaderSet {
                vertex: &[],
                pixel: &pixel,
                geometry: &geometry,
                hull: &hull,
                domain: &domain,
                ..shaders
            },
            topology,
            layout,
            None,
            [Linked; 5],
        )
    }

    #[cfg(test)]
    pub(crate) fn named_graphics_pipeline(
        &self,
        shaders: ShaderSet<'_>,
        topology: InputTopology,
        elements: &[Element],
        output: OutputState,
    ) -> Result<GraphicsPipeline> {
        self.linked_graphics_pipeline(shaders, topology, elements, Rc::new(output), [Linked; 5])
    }

    pub(crate) fn linked_graphics_pipeline(
        &self,
        shaders: ShaderSet<'_>,
        topology: InputTopology,
        elements: &[Element],
        output: Rc<OutputState>,
        models: [dxbc::BindingModel; 5],
    ) -> Result<GraphicsPipeline> {
        self.check_live()?;
        let vertex =
            dxbc::Shader::parse_with_bindings(shaders.vertex, ShaderStage::Vertex, models[0])?;
        let mut layout = Layout::default();
        for element in elements {
            let Some(input) = vertex.inputs().iter().find(|i| {
                i.system_value == SystemValue::Arbitrary
                    && i.semantic.eq_ignore_ascii_case(&element.semantic)
                    && i.semantic_index == element.index
            }) else {
                continue;
            };
            layout.push(
                VertexAttribute {
                    location: input.location,
                    offset: element.offset,
                    format: element.format,
                },
                element.slot,
                element.instance_step,
            )?;
        }
        self.compile_graphics(vertex, shaders, topology, layout, Some(output), models)
    }
    pub(in crate::direct3d::d3d12) fn mesh_pipeline(
        &self,
        mesh: dxbc::MeshShader,
        parent: Option<dxbc::Amplification>,
        pixel: &[u8],
        output: Rc<OutputState>,
        model: dxbc::BindingModel,
    ) -> Result<GraphicsPipeline> {
        let mut inputs = Layout::default();
        for input in mesh.vertex.inputs() {
            inputs.push(
                VertexAttribute {
                    location: input.location,
                    offset: input.location * 16,
                    format: VertexFormat::Uint4,
                },
                0,
                None,
            )?;
        }
        let l = mesh.layout;
        let topology = if l.corners == 2 {
            Assembly::Lines
        } else {
            Assembly::Triangles
        };
        let mut models = [Linked; 5];
        models[1] = model;
        let mut pso = self.compile_graphics(
            mesh.vertex,
            ShaderSet {
                pixel,
                ..Default::default()
            },
            InputTopology::Regular(topology),
            inputs,
            Some(output),
            models,
        )?;
        pso.strip = None;
        pso.writes_uavs |= mesh.compute.writes_mesh_uavs(&mesh.resources)
            || parent
                .as_ref()
                .is_some_and(|p| p.compute.writes_mesh_uavs(&p.resources));
        let shader = mesh.compute;
        #[cfg(target_arch = "wasm32")]
        let resident = (|| {
            let pipeline = &pso.pipeline;
            if parent.is_none()
                || l.expand()
                || !mesh.resources.is_empty()
                || pipeline.inputs.len() != 1
                || pipeline.requires_serial_pixel_fences()
                || !pipeline.pixel_uavs.is_empty()
                || !pipeline.buffer_srvs[1].is_empty()
                || !pipeline.pixel_storage_textures.is_empty()
                || pipeline
                    .software
                    .as_ref()?
                    .pixel
                    .as_ref()
                    .is_some_and(|p| p.uses_pixel_waves())
            {
                return None;
            }
            let group = dxbc::ResidentMesh::new(
                &shader,
                l.vertex_rows() * l.stride,
                l.stride,
                l.index_words() * 4,
            )?;
            let mut raster = pipeline.as_ref().clone();
            raster.software.as_mut()?.mesh = Some(group);
            Some(Rc::new(raster))
        })();
        #[cfg(not(target_arch = "wasm32"))]
        let resident = None;
        pso.mesh = Some(Rc::new(mesh::Producer {
            parent,
            resident,
            shader,
            resources: mesh.resources,
            vertex_bytes: l.vertex_rows() * l.stride,
            index_bytes: l.index_words() * 4,
            expansion: l.expand().then_some(modern::MeshPrimitiveLayout {
                vertices: l.vertices,
                primitives: l.primitives,
                corners: l.corners,
                vertex_stride: l.vertex_stride,
                stride: l.stride,
                cull: l.cull,
            }),
            stride: l.stride,
        }));
        Ok(pso)
    }

    fn compile_graphics(
        &self,
        vertex: dxbc::Shader,
        shaders: ShaderSet<'_>,
        mut topology: InputTopology,
        layout: Layout,
        output: Option<Rc<OutputState>>,
        models: [dxbc::BindingModel; 5],
    ) -> Result<GraphicsPipeline> {
        let inputs = vertex
            .inputs()
            .iter()
            .filter(|i| i.system_value == SystemValue::Arbitrary);
        let attributes = layout.inputs.iter().flat_map(|s| &s.attributes);
        if inputs.clone().count() != attributes.clone().count() {
            return Err(Error::INVALID_ARGUMENT);
        }
        if layout.inputs.len() > self.modern_vertex_streams() as usize {
            return Err(Error::UNSUPPORTED);
        }
        for input in inputs {
            let a = attributes
                .clone()
                .find(|a| a.location == input.location)
                .ok_or(Error::INVALID_ARGUMENT)?;
            if input.component_type != modern::vertex_component_type(a.format) {
                return Err(Error::UNSUPPORTED);
            }
        }
        let vertex = Rc::new(vertex);
        let pixel = (!shaders.pixel.is_empty())
            .then(|| {
                dxbc::Shader::parse_with_bindings(shaders.pixel, ShaderStage::Pixel, models[1])
            })
            .transpose()?
            .map(Rc::new);
        if let Some(p) = &pixel
            && p.uses_pixel_waves()
            && !self.supports_pixel_waves()
            && !(self.capabilities().software_pixel_waves && p.supports_software_pixel_waves())
        {
            return Err(Error::UNSUPPORTED);
        }
        let hull = (!shaders.hull.is_empty())
            .then(|| dxbc::HullShader::parse_with_bindings(shaders.hull, models[3]))
            .transpose()?
            .map(Rc::new);
        let domain = (!shaders.domain.is_empty())
            .then(|| dxbc::DomainShader::parse_with_bindings(shaders.domain, models[4]))
            .transpose()?
            .map(Rc::new);
        if !self.supports_pixel_waves()
            && (vertex.uses_waves()
                || hull.as_ref().is_some_and(|h| h.uses_waves())
                || domain.as_ref().is_some_and(|d| d.uses_waves()))
        {
            return Err(Error::UNSUPPORTED);
        }
        if let Some(hull) = &hull {
            if !matches!(topology, InputTopology::Patch(n) if n == 0 || n == hull.layout().input_control_points as u8)
            {
                return Err(Error::INVALID_ARGUMENT);
            }
            topology = InputTopology::Patch(hull.layout().input_control_points as u8);
        }
        let stage = if !shaders.geometry.is_empty() {
            let geometry = Rc::new(dxbc::GeometryShader::parse_with_bindings(
                shaders.geometry,
                models[2],
            )?);
            if geometry.uses_waves() && !self.supports_pixel_waves() {
                return Err(Error::UNSUPPORTED);
            }
            if hull.is_none() {
                match (topology, geometry.input_primitive()) {
                    (
                        InputTopology::Regular(Assembly::Lines),
                        dxbc::GeometryInput::LineAdjacency,
                    ) => topology = InputTopology::Adjacency(Adjacency::LineList),
                    (
                        InputTopology::Regular(Assembly::Triangles),
                        dxbc::GeometryInput::TriangleAdjacency,
                    ) => topology = InputTopology::Adjacency(Adjacency::TriangleList),
                    _ => {}
                }
            }
            Some(modern::GeometryStage::Shader(geometry))
        } else if !shaders.outputs.is_empty() {
            let outputs = domain
                .as_ref()
                .map_or_else(|| vertex.outputs(), |d| d.outputs());
            Some(modern::GeometryStage::Passthrough(Rc::from(outputs)))
        } else {
            None
        };
        let geometry = stage
            .map(|stage| -> Result<_> {
                let stream_output = (!shaders.outputs.is_empty())
                    .then(|| {
                        stages::layout(
                            &stage,
                            shaders.outputs.iter().copied(),
                            shaders.strides,
                            shaders.rasterized,
                        )
                    })
                    .transpose()
                    .map_err(stage_error)?
                    .map(Rc::new);
                Ok(Rc::new(stages::GeometryProgram {
                    stage,
                    stream_output,
                }))
            })
            .transpose()?;
        let caps = self.raster_capabilities();
        let gs = geometry
            .as_ref()
            .and_then(|g| g.stage.shader())
            .and_then(|s| s.uav_shader());
        let ds = domain.as_ref().and_then(|s| s.uav_shader());
        let hs = hull.as_ref().filter(|h| h.has_unordered_access());
        let writes_uavs = [Some(vertex.as_ref()), pixel.as_deref(), gs, ds]
            .into_iter()
            .flatten()
            .any(|s| s.uav_write_mask() != 0)
            || hs.is_some_and(|h| h.writes_uavs);
        let uav_stages =
            if vertex.has_unordered_access() || gs.is_some() || ds.is_some() || hs.is_some() {
                let mask = |s: &dxbc::Shader| {
                    s.buffer_uavs()
                        .map(|b| b.slot)
                        .chain(s.texture_uavs().iter().map(|t| t.slot))
                        .fold(0u64, |bits, slot| bits | 1u64 << slot)
                };
                Some(Rc::new([
                    mask(&vertex),
                    pixel.as_deref().map_or(0, mask),
                    gs.map_or(0, mask),
                    hs.map_or(0, |h| {
                        h.buffer_uavs()
                            .iter()
                            .map(|b| b.slot)
                            .chain(h.texture_uavs().iter().map(|t| t.slot))
                            .fold(0u64, |bits, slot| bits | 1u64 << slot)
                    }),
                    ds.map_or(0, mask),
                ]))
            } else {
                None
            };
        if pixel.as_ref().is_some_and(|p| {
            p.rasterizer_ordered_uavs() != 0 && !caps.rasterizer_ordered_views
                || p.writes_stencil_ref() && !caps.ps_specified_stencil_ref
                || p.reads_inner_coverage() && caps.conservative_rasterization_tier < 3
        }) {
            return Err(Error::UNSUPPORTED);
        }
        let link = |inputs, topology: InputTopology| {
            stages::Stages {
                vertex: &vertex,
                pixel: pixel.as_ref(),
                geometry: geometry.as_ref(),
                hull: hull.as_ref(),
                domain: domain.as_ref(),
            }
            .link(
                inputs,
                topology,
                layout.steps,
                topology.strip() && output.as_ref().is_some_and(|o| o.strip_cut.is_some()),
            )
            .map_err(stage_error)
        };
        let strip = output
            .as_ref()
            .and_then(|_| strip(topology))
            .map(|s| link(layout.inputs.clone(), s))
            .transpose()?
            .map(Rc::new);
        let stages::Program {
            raster: pipeline,
            geometry,
            tessellation,
        } = link(layout.inputs, topology)?;
        if let Some(output) = &output {
            output.validate(self, &pipeline, pixel.as_deref())?;
        } else if pixel
            .as_deref()
            .is_some_and(dxbc::Shader::reads_inner_coverage)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(GraphicsPipeline {
            mesh: None,
            device: self.owner(),
            uav_stages,
            writes_uavs,
            pipeline,
            vertex,
            geometry,
            tessellation,
            topology,
            strip,
            output,
        })
    }
}
