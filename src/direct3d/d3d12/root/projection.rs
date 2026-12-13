//! An open shader range with an open root range has no extent at PSO creation.
//! Link the layouts while the borrowed stages and stream declarations are live.
//! Each submission selects one using its own volatile heap contents.
use super::super::{ComputeTable, Element, GraphicsTable, OutputState, ShaderSet};
use super::*;

impl Pipeline {
    pub(super) fn variants(
        link: impl Fn(&mut dxbc::RegisterLink) -> Result<Self>,
    ) -> Result<Rc<Self>> {
        let mut layout = Some(dxbc::RegisterLink::default());
        let mut compile_next = || {
            while let Some(mut candidate) = layout.take() {
                match link(&mut candidate) {
                    Ok(pipeline) => {
                        // A finite layout has no live extent guard that
                        // could select another variant at submission.
                        layout = candidate.wider().filter(|_| {
                            pipeline.inputs.iter().any(|input| {
                                matches!(input.projection, Some(heap::Projection::Tail(_)))
                            })
                        });
                        return Ok(Some(pipeline));
                    }
                    // A compact selector switch can exceed the shader budget.
                    // Invalid input and allocation errors must still abort.
                    Err(Error::UNSUPPORTED) => layout = candidate.wider(),
                    Err(error) => return Err(error),
                }
            }
            Ok(None)
        };
        let mut pipeline = compile_next()?.ok_or(Error::UNSUPPORTED)?;
        let mut next = &mut pipeline.next_layout;
        while let Some(wide) = compile_next()? {
            next = &mut next.insert(Box::new(wide)).next_layout;
        }
        Ok(Rc::new(pipeline))
    }

    pub(crate) fn link_mesh(
        device: &Device,
        root: Rc<Signature>,
        amplification: &[u8],
        mesh: &[u8],
        pixel: &[u8],
        output: OutputState,
    ) -> Result<Rc<Self>> {
        device.check_live()?;
        if root.flags & 0x41 != 0 {
            return Err(Error::INVALID_ARGUMENT);
        }
        dxbc::MeshShader::validate_pixel(pixel)?;
        let output = Rc::new(output);
        Self::variants(|link| {
            let (ps, pixel_regs) = root.shader(link, Stage::Pixel, pixel)?;
            let mesh = dxbc::MeshShader::parse(mesh)?;
            let pso = device.mesh_pipeline(
                mesh,
                amplification,
                &ps,
                output.clone(),
                pixel_regs.binding_model(),
            )?;
            let mut registers = std::array::from_fn(|_| Registers::default());
            registers[1] = pixel_regs;
            Self::graphics(root.clone(), pso, registers)
        })
    }

    pub(crate) fn link_graphics(
        device: &Device,
        root: Rc<Signature>,
        shaders: ShaderSet<'_>,
        topology: InputTopology,
        elements: &[Element],
        output: OutputState,
    ) -> Result<Rc<Self>> {
        let output = Rc::new(output);
        Self::variants(|link| {
            let (vs, vertex) = root.shader(link, Stage::Vertex, shaders.vertex)?;
            let (ps, pixel) = root.shader(link, Stage::Pixel, shaders.pixel)?;
            let (gs, geometry) = root.shader(link, Stage::Geometry, shaders.geometry)?;
            let (hs, hull) = root.shader(link, Stage::Hull, shaders.hull)?;
            let (ds, domain) = root.shader(link, Stage::Domain, shaders.domain)?;
            let registers = [vertex, pixel, geometry, hull, domain];
            let pso = device.linked_graphics_pipeline(
                ShaderSet {
                    vertex: &vs,
                    pixel: &ps,
                    geometry: &gs,
                    hull: &hs,
                    domain: &ds,
                    ..shaders
                },
                topology,
                elements,
                output.clone(),
                registers.each_ref().map(|r| r.binding_model()),
            )?;
            Self::graphics(root.clone(), pso, registers)
        })
    }

    pub(super) fn compute_table(&self, args: &Arguments) -> Result<ComputeTable> {
        let Program::Compute(pso) = &self.program else {
            return Err(Error::INVALID_ARGUMENT);
        };
        let mut table = pso.create_table()?;
        for input in &self.inputs {
            args.apply(input, &self.root, &table)?;
        }
        if let Some(wide) = &self.next_layout {
            table.next_layout = Some(Rc::new(wide.compute_table(args)?));
        }
        Ok(table)
    }

    pub(super) fn graphics_table(&self, args: &Arguments) -> Result<GraphicsTable> {
        let Program::Graphics(pso) = &self.program else {
            return Err(Error::INVALID_ARGUMENT);
        };
        let mut table = pso.create_table()?;
        for input in &self.inputs {
            let stage = match input.stage {
                Destination::Amplification => table.amplification()?,
                Destination::Mesh => table.mesh()?,
                Destination::Shader(shader) => match shader {
                    Stage::Vertex => table.vertex(),
                    Stage::Pixel => table.pixel(),
                    Stage::Geometry => table.geometry()?,
                    Stage::Hull => table.hull()?,
                    Stage::Domain => table.domain()?,
                    Stage::Compute => return Err(Error::INVALID_ARGUMENT),
                },
            };
            if self.root.regions[input.region].file == File::Uav {
                args.apply(input, &self.root, &stage.uav(input.slot)?)?;
            } else {
                args.apply(input, &self.root, stage)?;
            }
        }
        if let Some(wide) = &self.next_layout {
            table.next_layout = Some(Rc::new(wide.graphics_table(args)?));
        }
        Ok(table)
    }
}
