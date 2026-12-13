use super::*;

// The logical layer tracks its high-water size and exclusion. Storage is
// transient, sized to the active clip and retained by the ordered spans.
#[derive(Clone)]
pub struct Layer(Rc<Resource>);
struct Resource {
    device: Device,
    size: Cell<Point>,
    busy: Cell<bool>,
}

impl Device {
    pub fn create_layer(&self, size: Option<Point>) -> Result<Layer> {
        let size = size.unwrap_or_default();
        if !size.into_iter().all(|v| v.is_finite() && v >= 0.) {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(Layer(Rc::new(Resource {
            device: self.clone(),
            size: Cell::new(size),
            busy: Cell::new(false),
        })))
    }
}
impl Layer {
    pub fn size(&self) -> Point {
        self.0.size.get()
    }
}
pub(super) struct Lease(Rc<Resource>);
impl Drop for Lease {
    fn drop(&mut self) {
        self.0.busy.set(false);
    }
}

#[derive(Clone)]
pub struct LayerParameters {
    pub bounds: Rect,
    pub opacity: f32,
    pub geometry: Option<geometry::Geometry>,
    pub mask_transform: Matrix,
    pub mask_antialias: Antialias,
    pub opacity_brush: Option<Brush>,
}
impl LayerParameters {
    pub(super) fn acquire(&self, device: &Device, layer: Option<&Layer>) -> Result<Option<Lease>> {
        if !self.opacity.is_finite() || self.bounds.iter().any(|v| v.is_nan()) {
            return Err(Error::INVALID_ARGUMENT);
        }
        if let Some(g) = &self.geometry
            && !g.factory().same_object(device.factory())
        {
            return Err(Error::WRONG_FACTORY);
        }
        if let Some(brush) = &self.opacity_brush {
            device.validate(brush.device())?;
        }
        let Some(layer) = layer else {
            return Ok(None);
        };
        device.validate(&layer.0.device)?;
        if layer.0.busy.replace(true) {
            return Err(Error::LAYER_ALREADY_IN_USE);
        }
        Ok(Some(Lease(layer.0.clone())))
    }
}

pub(super) struct Active {
    pub image: Image,
    pub origin: Point,
    clip: Rect,
    pub depth: usize,
    opacity: f32,
    opacity_paint: Option<(Rect, Matrix, Ink)>,
    mask: Option<Image>,
    _lease: Option<Lease>,
}

impl RenderTarget {
    pub fn push_layer(&mut self, bounds: Rect, opacity: f32) {
        if !self.capture(|| Command::PushLayer(bounds, opacity)) {
            self.push_layer_with(
                &LayerParameters {
                    bounds,
                    opacity,
                    geometry: None,
                    mask_transform: Matrix::IDENTITY,
                    mask_antialias: Antialias::PerPrimitive,
                    opacity_brush: None,
                },
                None,
            );
        }
    }

    pub fn push_layer_with(&mut self, params: &LayerParameters, layer: Option<&Layer>) {
        if !self.capture(|| Command::PushLayerWith(params.clone(), layer.cloned()))
            && self.active()
            && let Err(e) = self.begin_layer(params, layer)
        {
            self.fail(e);
        }
    }
    fn begin_layer(&mut self, params: &LayerParameters, layer: Option<&Layer>) -> Result<()> {
        let lease = params.acquire(self.device(), layer)?;
        let mut opacity = params.opacity.clamp(0., 1.);
        let world = self.transform();
        let mut clip = intersection(self.clip, world.bounds(params.bounds));
        let mut mask = None;
        if !empty(clip)
            && let Some(g) = &params.geometry
        {
            let [l, t, r, b] = clip;
            let pixels = [l.floor(), t.floor(), r.ceil(), b.ceil()].map(|v| v as i32);
            let coverage = g.mask(
                params.mask_transform.then(world),
                pixels,
                None,
                params.mask_antialias == Antialias::Aliased,
            )?;
            if coverage.coverage.is_empty() {
                clip = [0.; 4];
            } else {
                clip = intersection(clip, coverage.bounds.map(|v| v as f32));
                mask = Some(self.masks.upload(&coverage)?);
            }
        }
        let [l, t, r, b] = if empty(clip) { [0.; 4] } else { clip };
        let origin = [l.floor(), t.floor()];
        let w = (r.ceil() - origin[0]).max(1.) as u32;
        let h = (b.ceil() - origin[1]).max(1.) as u32;
        let bounds = [
            origin[0],
            origin[1],
            origin[0] + w as f32,
            origin[1] + h as f32,
        ];
        let mut opacity_paint = None;
        if !empty(clip)
            && let Some(brush) = &params.opacity_brush
        {
            if brush.image_properties().is_some() {
                // Resolve against the push-time graph and transform before
                // any content drawn inside the layer can change either.
                if let Some(inv) = world.inverse()
                    && let rect = inv.bounds(bounds)
                    && let Some(paint) = self.image_ink(rect, brush)?
                {
                    opacity_paint = Some((rect, world, paint));
                } else {
                    opacity = 0.;
                }
            } else {
                let paint = brush.ink_in(self.device(), world)?;
                if paint.source.is_some() {
                    opacity_paint = Some((bounds, Matrix::IDENTITY, paint));
                } else {
                    opacity *= paint.color[3];
                }
            }
        }
        let image = if let Some(i) = self.pool.iter().position(|i| {
            i.width() == w && i.height() == h && i.format() == self.bound().pixel_format()
        }) {
            self.pool.swap_remove(i)
        } else {
            Image::gpu_surface(w, h, self.bound().pixel_format())?
        };
        if let Some(layer) = layer
            && !empty(clip)
        {
            let size = layer.size();
            layer.0.size.set(std::array::from_fn(|i| {
                size[i].max([w, h][i] as f32 * 96. / self.dpi[i])
            }));
        }
        self.layers.push(Active {
            image,
            origin,
            clip: self.clip,
            depth: self.clips.len(),
            opacity,
            opacity_paint,
            mask,
            _lease: lease,
        });
        if !empty(clip) {
            // Clear the entire allocation before reusing its edge pixels.
            self.clip = bounds;
            self.emit(
                self.clip,
                [0.; 2],
                Matrix::IDENTITY,
                Ink::solid([0.; 4]),
                PrimitiveBlend::Copy,
            );
        }
        self.clip = clip;
        Ok(())
    }

    pub fn pop_layer(&mut self) {
        if self.capture(|| Command::PopLayer) || !self.active() {
            return;
        }
        let Some(layer) = self
            .layers
            .last_mut()
            .filter(|l| l.depth == self.clips.len())
        else {
            return self.fail(Error::PUSH_POP_UNBALANCED);
        };
        let visible = !empty(self.clip);
        if visible && let Some((rect, matrix, paint)) = layer.opacity_paint.take() {
            // Multiply the whole isolated group once. Its subpixel clip
            // already affected the content and must not attenuate it twice.
            let [x, y] = layer.origin;
            self.clip = [
                x,
                y,
                x + layer.image.width() as f32,
                y + layer.image.height() as f32,
            ];
            self.emit(rect, [0.; 2], matrix, paint, PrimitiveBlend::DestinationIn);
        }
        let Active {
            image,
            clip,
            origin: [x, y],
            opacity,
            mask,
            ..
        } = self.layers.pop().unwrap();
        self.clip = clip;
        if visible {
            let w = image.width() as f32;
            let h = image.height() as f32;
            let ink = Ink {
                source: Some(image.clone()),
                coords: [0., 0., w, h],
                color: [opacity; 4],
                mode: 1,
            };
            let bounds = [x, y, x + w, y + h];
            if let Some(mask) = mask {
                self.emit_mask(bounds, mask, ink.coords, &ink);
            } else {
                self.emit(bounds, [0.; 2], Matrix::IDENTITY, ink, self.state.blend);
            }
        }
        if self.pool.len() < 4 {
            self.pool.push(image);
        }
    }
}

#[test]
fn layer_replay_clips_the_group_and_applies_brush_alpha_once() {
    let (mut gpu, d, mut c) = crate::direct2d::tests::setup();
    let original = c.target().unwrap();
    let list = Rc::new(d.create_command_list());
    let layer = d.create_layer(Some([1., 9.])).unwrap();
    let brush = d.create_solid_color_brush([0., 0., 0., 0.5]);
    brush.set_opacity(0.25);
    let p = LayerParameters {
        bounds: [0., 0., 12., 12.],
        opacity: 0.5,
        geometry: Some(
            d.factory()
                .create_rectangle_geometry([1., 1., 9., 9.])
                .unwrap(),
        ),
        mask_transform: Matrix::translation([5., 6.]),
        mask_antialias: Antialias::Aliased,
        opacity_brush: Some(brush.clone()),
    };
    c.set_command_target(&list).unwrap();
    c.begin_draw();
    c.push_layer_with(&p, Some(&layer));
    c.clear([1.; 4]);
    c.clear([0.; 4]);
    c.pop_layer();
    c.end_draw(&mut gpu).unwrap();
    list.close().unwrap();
    brush.set_opacity(1.);
    c.set_target(Some(&original));
    c.set_transform(Matrix::translation([1., 2.]));
    c.begin_draw();
    c.draw_command_list(&list);
    c.end_draw(&mut gpu).unwrap();
    assert_eq!(layer.size(), [6., 9.]);
    let frame = &gpu.frames[0];
    let composite = frame.spans.last().unwrap();
    let mask = composite.mask.as_ref().unwrap();
    assert_eq!([mask.width(), mask.height()], [6, 5]);
    mask.try_read(|bytes| {
        for row in bytes.chunks(mask.pitch() as usize) {
            assert_eq!(&row[..6], &[255; 6]);
        }
    })
    .unwrap();
    assert_eq!(composite.instances, 3..4);
    assert_eq!(frame.quads[3].params[2], 65.);
    assert_eq!(frame.quads[3].color, [0.0625; 4]);
    assert_eq!(frame.quads[3].bounds, [7., 9., 13., 14.]);
}

#[test]
fn named_layers_release_on_pop_end_and_drop_including_invalid_recordings() {
    let (mut gpu, d, mut c) = crate::direct2d::tests::setup();
    let p = LayerParameters {
        bounds: [0., 0., 1., 1.],
        opacity: 1.,
        geometry: None,
        mask_transform: Matrix::IDENTITY,
        mask_antialias: Antialias::PerPrimitive,
        opacity_brush: None,
    };
    let layer = d.create_layer(None).unwrap();
    let list = Rc::new(d.create_command_list());
    let mut recorder = d.create_device_context();
    recorder.set_command_target(&list).unwrap();
    recorder.begin_draw();
    recorder.push_layer_with(&p, Some(&layer));
    c.begin_draw();
    c.set_tags([5, 6]);
    c.push_layer_with(&p, Some(&layer));
    assert_eq!(
        c.end_draw(&mut gpu),
        Err(DrawError {
            error: Error::LAYER_ALREADY_IN_USE,
            tags: [5, 6]
        })
    );
    drop(recorder);
    assert_eq!(list.close(), Err(Error::PUSH_POP_UNBALANCED));
    c.begin_draw();
    c.push_layer_with(&p, Some(&layer));
    assert_eq!(
        c.end_draw(&mut gpu).unwrap_err().error,
        Error::PUSH_POP_UNBALANCED
    );
    c.begin_draw();
    for _ in 0..2 {
        c.push_layer_with(&p, Some(&layer));
        c.pop_layer();
    }
    c.end_draw(&mut gpu).unwrap();
    let (_, other, _) = crate::direct2d::tests::setup();
    c.begin_draw();
    c.push_layer_with(&p, Some(&other.create_layer(None).unwrap()));
    assert_eq!(
        c.end_draw(&mut gpu).unwrap_err().error,
        Error::WRONG_RESOURCE_DOMAIN
    );
}

#[test]
fn gradient_opacity_uses_the_push_transform_and_only_the_active_layer() {
    let (mut gpu, d, mut c) = crate::direct2d::tests::setup();
    let stops = d
        .create_gradient_stops(&[
            GradientStop {
                position: 0.,
                color: [0.; 4],
            },
            GradientStop {
                position: 1.,
                color: [1.; 4],
            },
        ])
        .unwrap();
    let ramp = d
        .create_linear_gradient_brush([0.; 2], [8., 0.], &stops)
        .unwrap();
    let mut params = LayerParameters {
        bounds: [0., 0., 8., 8.],
        mask_antialias: Antialias::Aliased,
        geometry: None,
        opacity: 0.5,
        mask_transform: Matrix::IDENTITY,
        opacity_brush: Some(ramp.clone()),
    };
    c.begin_draw();
    c.set_transform(Matrix::translation([1., 2.]));
    c.push_layer_with(&params, None);
    ramp.set_opacity(0.);
    c.set_transform(Matrix::IDENTITY);
    c.clear([1.; 4]);
    c.pop_layer();
    c.end_draw(&mut gpu).unwrap();
    let frame = &gpu.frames[0];
    let mask = &frame.spans[1];
    assert_eq!(mask.composite, PrimitiveBlend::DestinationIn);
    assert_eq!(mask.target.id(), frame.spans[0].target.id());
    assert_eq!(
        frame.spans[2].source.as_ref().unwrap().id(),
        mask.target.id()
    );
    assert_eq!(frame.quads[2].color, [1.; 4]);
    assert_eq!(frame.quads[2].source, [1., 2., 9., 2.]);
    assert_eq!(frame.quads[3].color, [0.5; 4]);
    params.opacity_brush = Some(
        d.create_image_brush(
            None,
            ImageBrushProperties {
                source: params.bounds,
                extend: [0; 2],
                interpolation: 0,
            },
        )
        .unwrap(),
    );
    let list = Rc::new(d.create_command_list());
    c.set_command_target(&list).unwrap();
    c.begin_draw();
    c.push_layer_with(&params, None);
    c.pop_layer();
    c.end_draw(&mut gpu).unwrap();
    list.close().unwrap();
}

#[test]
fn masked_copy_attenuates_by_coverage_independently_of_group_opacity() {
    let (mut gpu, d, mut c) = crate::direct2d::tests::setup();
    c.begin_draw();
    c.push_layer_with(
        &LayerParameters {
            bounds: [0., 0., 10., 10.],
            opacity: 0.25,
            geometry: Some(
                d.factory()
                    .create_rectangle_geometry([2.5, 1., 5., 3.])
                    .unwrap(),
            ),
            mask_transform: Matrix::IDENTITY,
            mask_antialias: Antialias::PerPrimitive,
            opacity_brush: None,
        },
        None,
    );
    c.clear([1.; 4]);
    c.set_primitive_blend(PrimitiveBlend::Copy);
    c.pop_layer();
    c.end_draw(&mut gpu).unwrap();
    let frame = &gpu.frames[0];
    let [_, attenuate, add] = frame.spans.as_slice() else {
        panic!()
    };
    assert_eq!(attenuate.composite, PrimitiveBlend::DestinationOut);
    assert_eq!(add.composite, PrimitiveBlend::Add);
    assert_eq!(attenuate.target.id(), add.target.id());
    let mask = add.mask.as_ref().unwrap();
    assert_eq!(attenuate.source.as_ref().unwrap().id(), mask.id());
    mask.try_read(|raw| assert_eq!(raw[..3], [128, 255, 255]))
        .unwrap();
    assert_eq!(frame.quads[2].color, [1.; 4]);
    assert_eq!(frame.quads[3].color, [0.25; 4]);
}
