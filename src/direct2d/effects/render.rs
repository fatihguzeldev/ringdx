use super::{
    super::{
        brush::Ink,
        target::{empty, intersection},
    },
    plan::{Area, expand},
    *,
};
use crate::graphics::{
    Image, PixelFormat, TypedFormat,
    overlay::{Filter, FilterPass, Span},
};

#[derive(Clone)]
struct Surface {
    extent: [u32; 2],
    image: Image,
    bounds: Rect,
    opaque: bool,
}

#[derive(PartialEq)]
struct Stamp {
    id: Id,
    generation: u64,
    request: Rect,
    bitmaps: Vec<(u64, u64)>,
}

pub(super) struct Cached {
    controls: RenderingControls,
    stamps: Vec<Stamp>,
    output: Surface,
    bytes: u64,
}

pub(in super::super) struct Publication {
    graph: Weak<Graph>,
    epoch: u64,
    id: Id,
    cache: Cached,
}

impl Publication {
    pub(in super::super) fn publish(self, budget: u64) {
        let Some(graph) = self.graph.upgrade() else {
            return;
        };
        if graph.generation.get() != self.epoch || !graph.nodes.borrow().contains_key(&self.id) {
            return;
        }
        let nodes = graph.nodes.borrow();
        for stamp in &self.cache.stamps {
            if let Some(node) = nodes.get(&stamp.id) {
                node.invalid.set(None);
            }
        }
        let mut saved = graph.saved.borrow_mut();
        if saved.values().map(|c| c.bytes).sum::<u64>() + self.cache.bytes > budget {
            saved.clear();
        }
        if self.cache.bytes <= budget {
            saved.insert(self.id, self.cache);
        }
    }
}

struct Recording<'a> {
    controls: RenderingControls,
    device: &'a Device,
    graph: &'a Graph,
    spans: Vec<Span>,
    bytes: u64,
}

impl Recording<'_> {
    fn pass(
        &mut self,
        src: Surface,
        second: Option<Surface>,
        bounds: Rect,
        precision: u32,
        stages: Vec<Filter>,
    ) -> Result<Surface> {
        let extent = [
            (bounds[2] - bounds[0]) as u32,
            (bounds[3] - bounds[1]) as u32,
        ];
        self.device.check_size(extent)?;
        // Allocate an integral power-of-two multiple of the requested tile
        // on each axis. The extra pixels never enter the sampling domain.
        let size: [u32; 2] = std::array::from_fn(|i| {
            let tile = self.controls.tile_size[i];
            if tile == 0 {
                return extent[i];
            }
            let n = extent[i].div_ceil(tile).next_power_of_two();
            n.saturating_mul(tile)
                .min(self.device.maximum_bitmap_size())
        });
        let float = match precision {
            1 => false,
            4 => true,
            _ => {
                src.image.format() == PixelFormat::Typed(TypedFormat::Rgba16Float)
                    || second.as_ref().is_some_and(|s| {
                        s.image.format() == PixelFormat::Typed(TypedFormat::Rgba16Float)
                    })
            }
        };
        self.bytes += size[0] as u64 * size[1] as u64 * if float { 8 } else { 4 };
        if self.bytes > self.device.maximum_texture_memory() {
            return Err(Error::OUT_OF_MEMORY);
        }
        let format = if float {
            PixelFormat::Typed(TypedFormat::Rgba16Float)
        } else {
            PixelFormat::Argb8888
        };
        let image = Image::gpu_surface(size[0], size[1], format)?;
        let filter = FilterPass {
            extent,
            input_pixels: [src.extent, second.as_ref().map_or([0; 2], |s| s.extent)],
            origin: [bounds[0], bounds[1]],
            inputs: [src.bounds, second.as_ref().map_or([0.; 4], |s| s.bounds)],
            opaque: [src.opaque, second.as_ref().is_some_and(|s| s.opaque)],
            second: second.map(|s| s.image),
            stages,
        };
        self.spans.push(Span {
            target: image.clone(),
            source: Some(src.image),
            mask: None,
            chroma: None,
            instances: 0..0,
            filter: Some(Box::new(filter)),
            composite: PrimitiveBlend::Copy,
            opaque: false,
        });
        Ok(Surface {
            extent,
            image,
            bounds,
            opaque: false,
        })
    }

    fn schedule(&mut self, order: &[Id], areas: &HashMap<Id, Area>) -> Result<Surface> {
        let nodes = self.graph.nodes.borrow();
        // Fuse only when no other node consumes the intermediate or requests a
        // precision/caching boundary. Each transfer still owns its clamp rule.
        let mut fused = HashSet::new();
        for &id in order {
            let node = &nodes[&id];
            if node.pointwise()
                && let Some(child) = node.links().next()
            {
                let prev = &nodes[&child];
                if prev.pointwise()
                    && !prev.cached
                    && prev.precision == 0
                    && self.controls.buffer_precision == 0
                    && areas[&child].users == 1
                    && areas[&id].request == areas[&child].request
                {
                    fused.insert(child);
                }
            }
        }
        let mut outputs = HashMap::new();
        for &id in order {
            let rect = areas[&id].request;
            if fused.contains(&id) {
                continue;
            }
            if empty(rect) {
                outputs.insert(
                    id,
                    Surface {
                        image: Image::new(1, 1, PixelFormat::Argb8888)?,
                        extent: [1; 2],
                        bounds: [0., 0., 1., 1.],
                        opaque: false,
                    },
                );
                continue;
            }
            let precision = match nodes[&id].precision {
                0 => self.controls.buffer_precision,
                value => value,
            };
            let mut node = &nodes[&id];
            let mut stages = vec![node.filter(&self.graph.colors, 0)?];
            while let Some(child) = node.links().find(|c| fused.contains(c)) {
                node = &nodes[&child];
                stages.push(node.filter(&self.graph.colors, 0)?);
            }
            stages.reverse();
            let mut inputs = node.inputs.iter().flatten().map(|link| match link {
                Link::Node(child) => outputs[child].clone(),
                Link::Bitmap(b) => Surface {
                    image: b.image().clone(),
                    extent: b.pixel_size(),
                    bounds: link.bounds(areas),
                    opaque: b.alpha_mode() == AlphaMode::Ignore,
                },
            });
            let src = inputs.next().unwrap();
            let result = match node.kind {
                Kind::GaussianBlur | Kind::Shadow => {
                    let mut halo = expand(rect, [0., node.radius()]);
                    halo[1] = halo[1].max(src.bounds[1].floor());
                    halo[3] = halo[3].min(src.bounds[3].ceil());
                    let horizontal = self.pass(src, None, halo, 4, stages)?;
                    self.pass(
                        horizontal,
                        None,
                        rect,
                        precision,
                        vec![node.filter(&self.graph.colors, 1)?],
                    )?
                }
                Kind::Composite => {
                    if node.inputs.len() == 1 {
                        self.pass(src, None, rect, precision, vec![Filter::Opacity(1.)])?
                    } else {
                        let mut out = src;
                        for next in inputs {
                            out = self.pass(out, Some(next), rect, precision, stages.clone())?;
                        }
                        out
                    }
                }
                _ => self.pass(src, inputs.next(), rect, precision, stages)?,
            };
            outputs.insert(id, result);
        }
        outputs
            .remove(order.last().unwrap())
            .ok_or(Error::INVALID_GRAPH)
    }
}

impl Device {
    pub fn maximum_texture_memory(&self) -> u64 {
        self.effect_budget().get()
    }
    pub fn set_maximum_texture_memory(&self, bytes: u64) {
        self.effect_budget().set(bytes);
        let graph = self.effect_graph();
        graph.saved.borrow_mut().clear();
    }
    pub fn clear_effect_cache(&self) {
        self.effect_graph().saved.borrow_mut().clear();
    }
}

impl Effect {
    pub fn bounds(&self) -> Result<Rect> {
        let graph = &self.0.graph;
        let order = graph.order(self.0.id)?;
        Ok(graph.areas(&order)?[&self.0.id].bounds)
    }

    pub fn invalid_rectangle(&self) -> Option<Rect> {
        self.node().invalid.get()
    }

    pub fn required_inputs(
        &self,
        rect: Option<Rect>,
        inputs: &[(Effect, u32, Rect)],
    ) -> Result<Vec<Rect>> {
        let graph = &self.0.graph;
        let order = graph.order(self.0.id)?;
        let mut areas = graph.areas(&order)?;
        let requested = rect.unwrap_or(areas[&self.0.id].bounds);
        if !requested.iter().all(|x| x.is_finite()) {
            return Err(Error::INVALID_ARGUMENT);
        }
        graph.request(&order, &mut areas, requested);
        inputs
            .iter()
            .map(|(effect, index, bounds)| {
                self.device().validate(effect.device())?;
                if *index >= effect.input_count() || !bounds.iter().all(|x| x.is_finite()) {
                    return Err(Error::INVALID_ARGUMENT);
                }
                let request = areas
                    .get(&effect.0.id)
                    .ok_or(Error::INVALID_ARGUMENT)?
                    .request;
                let required = intersection(effect.node().required(request), *bounds);
                Ok(if empty(request) || empty(required) {
                    [0.; 4]
                } else {
                    required
                })
            })
            .collect()
    }

    pub fn invalidate_input(&self, index: u32, rect: Rect) -> Result<()> {
        if index >= self.input_count() || !rect.iter().all(|x| x.is_finite()) || empty(rect) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let graph = &self.0.graph;
        let node = self.node();
        let affected = node.bounds(std::iter::once(rect))?;
        node.invalid.set(Some(
            node.invalid
                .get()
                .map_or(affected, |old| plan::union(old, affected)),
        ));
        graph.saved.borrow_mut().retain(|_, entry| {
            !entry
                .stamps
                .iter()
                .any(|s| s.id == self.0.id && !empty(intersection(node.required(s.request), rect)))
        });
        graph.advance();
        Ok(())
    }

    fn schedule(
        &self,
        target: &mut RenderTarget,
        offset: Point,
        source: Option<Rect>,
        interpolation: Interpolation,
        shape: Option<(Rect, f32)>,
    ) -> Result<Option<(Rect, Matrix, Ink)>> {
        target.device().validate(self.device())?;
        let graph = &self.0.graph;
        let order = graph.order(self.0.id)?;
        let mut areas = graph.areas(&order)?;
        let bounds = areas[&self.0.id].bounds;
        let original = source.unwrap_or(bounds);
        let local = intersection(bounds, shape.map_or(original, |s| s.0));
        let shift = if source.is_some() {
            [offset[0] - original[0], offset[1] - original[1]]
        } else {
            offset
        };
        let matrix = Matrix::translation(shift).then(target.transform());
        let Some(inverse) = matrix.inverse() else {
            return Ok(None);
        };
        let visible = intersection(local, inverse.bounds(target.clip));
        if empty(visible) || empty(intersection(matrix.bounds(visible), target.clip)) {
            return Ok(None);
        }
        graph.request(&order, &mut areas, visible);
        let mut stamps = Vec::with_capacity(order.len());
        let mut cacheable = true;
        {
            let nodes = graph.nodes.borrow();
            for &id in &order {
                let node = &nodes[&id];
                let mut bitmaps = Vec::new();
                for input in node.inputs.iter().flatten() {
                    if let Link::Bitmap(bitmap) = input {
                        target.validate_source(bitmap)?;
                        target.retain_bitmap(bitmap)?;
                        let image = bitmap.image();
                        cacheable &= !target
                            .frame
                            .spans
                            .iter()
                            .any(|s| s.target.id() == image.id());
                        bitmaps.push((image.id(), image.revision()));
                    }
                }
                stamps.push(Stamp {
                    id,
                    generation: node.generation,
                    request: areas[&id].request,
                    bitmaps,
                });
            }
        }
        let controls = target.rendering_controls();
        let saved = graph.saved.borrow();
        let output = if let Some(hit) = saved
            .get(&self.0.id)
            .filter(|c| cacheable && c.controls == controls && c.stamps == stamps)
        {
            hit.output.clone()
        } else {
            let mut recording = Recording {
                controls,
                device: self.device(),
                graph,
                spans: vec![],
                bytes: 0,
            };
            let output = recording.schedule(&order, &areas)?;
            target.frame.spans.extend(recording.spans);
            if cacheable {
                let bytes = output.image.width() as u64
                    * output.image.height() as u64
                    * u64::from(output.image.format().bytes_per_pixel());
                target.effects.push(Publication {
                    graph: Rc::downgrade(graph),
                    id: self.0.id,
                    epoch: graph.generation.get(),
                    cache: Cached {
                        controls,
                        stamps,
                        output: output.clone(),
                        bytes,
                    },
                });
            }
            output
        };
        let (rect, opacity) = shape.unwrap_or((visible, 1.));
        let coords = std::array::from_fn(|i| rect[i] - output.bounds[i % 2]);
        Ok(Some((
            rect,
            matrix,
            Ink {
                source: Some(output.image),
                mode: interpolation.paint(AlphaMode::Premultiplied),
                color: [opacity.clamp(0., 1.); 4],
                coords,
            },
        )))
    }
}

impl RenderTarget {
    pub(in super::super) fn image_ink(&mut self, rect: Rect, brush: &Brush) -> Result<Option<Ink>> {
        self.device().validate(brush.device())?;
        let Some(effect) = brush.image_graph(self.state().units)? else {
            return Ok(None);
        };
        Ok(effect
            .schedule(
                self,
                [0.; 2],
                None,
                Interpolation::Linear,
                Some((rect, brush.opacity())),
            )?
            .map(|(_, _, ink)| ink))
    }

    pub(in super::super) fn fill_image_brush(
        &mut self,
        rect: Rect,
        radii: Point,
        brush: &Brush,
    ) -> Result<()> {
        if let Some(ink) = self.image_ink(rect, brush)? {
            self.emit(rect, radii, self.transform(), ink, self.state.blend);
        }
        Ok(())
    }

    pub fn draw_effect(
        &mut self,
        effect: &Effect,
        offset: Point,
        source: Option<Rect>,
        interpolation: Interpolation,
    ) {
        if !self.capture(|| {
            crate::direct2d::Command::Effect(effect.clone(), offset, source, interpolation)
        }) && self.active()
        {
            match effect.schedule(self, offset, source, interpolation, None) {
                Ok(Some((rect, matrix, ink))) => {
                    self.emit(rect, [0.; 2], matrix, ink, self.state.blend)
                }
                Ok(None) => {}
                Err(e) => self.fail(e),
            }
        }
    }
}
