use super::*;
use effects::{Effect, Input, Kind, Value};
use std::cell::RefCell;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImageBrushProperties {
    pub source: Rect,
    pub extend: [u32; 2],
    pub interpolation: u32,
}
impl ImageBrushProperties {
    fn validate(self) -> Result<()> {
        if self.interpolation > 5
            || self.extend.iter().any(|&v| v > 2)
            || !self.source.into_iter().all(f32::is_finite)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(())
    }
}

#[derive(Clone)]
pub(super) struct ImagePaint {
    bitmap: bool,
    input: RefCell<Option<Input>>,
    properties: Cell<ImageBrushProperties>,
    // Replacing brush state leaves command-list snapshots on the old chain.
    graph: RefCell<Option<(UnitMode, Effect)>>,
}

impl Device {
    pub fn create_image_brush(
        &self,
        input: Option<Input>,
        properties: ImageBrushProperties,
    ) -> Result<Brush> {
        self.image_brush(input, properties, false)
    }
    pub fn create_bitmap_brush(
        &self,
        bitmap: Option<&Bitmap>,
        extend: [u32; 2],
        interpolation: u32,
    ) -> Result<Brush> {
        self.image_brush(
            bitmap.cloned().map(Input::Bitmap),
            ImageBrushProperties {
                source: [0.; 4],
                extend,
                interpolation,
            },
            true,
        )
    }
    fn image_brush(
        &self,
        input: Option<Input>,
        properties: ImageBrushProperties,
        bitmap: bool,
    ) -> Result<Brush> {
        properties.validate()?;
        let brush = self.brush(Paint::Image(Box::new(ImagePaint {
            bitmap,
            input: RefCell::default(),
            properties: Cell::new(properties),
            graph: Default::default(),
        })));
        brush.set_image(input)?;
        Ok(brush)
    }
}

impl Brush {
    fn image_paint(&self) -> Result<&ImagePaint> {
        match &self.0.paint {
            Paint::Image(p) => Ok(p),
            _ => Err(Error::WRONG_STATE),
        }
    }
    pub fn is_bitmap_brush(&self) -> bool {
        self.image_paint().is_ok_and(|p| p.bitmap)
    }
    pub fn image_properties(&self) -> Option<ImageBrushProperties> {
        self.image_paint().ok().map(|p| p.properties.get())
    }
    pub fn set_image_properties(&self, mut properties: ImageBrushProperties) -> Result<()> {
        properties.validate()?;
        let p = self.image_paint()?;
        if p.bitmap {
            properties.source = p.properties.get().source;
        }
        if p.properties.replace(properties) != properties {
            p.graph.take();
        }
        Ok(())
    }
    pub fn image(&self) -> Option<Input> {
        self.image_paint().ok()?.input.borrow().clone()
    }
    pub fn set_image(&self, input: Option<Input>) -> Result<()> {
        let p = self.image_paint()?;
        if let Some(input) = &input {
            self.device().validate(match input {
                Input::Bitmap(b) => b.device(),
                Input::Effect(e) => e.device(),
            })?;
        }
        if p.bitmap {
            let source = match &input {
                None => [0.; 4],
                Some(Input::Bitmap(b)) => {
                    let [w, h] = b.size();
                    [0., 0., w, h]
                }
                Some(Input::Effect(_)) => return Err(Error::INVALID_ARGUMENT),
            };
            p.properties.set(ImageBrushProperties {
                source,
                ..p.properties.get()
            });
        }
        p.graph.take();
        p.input.replace(input);
        Ok(())
    }
    pub(super) fn reset_graph(&self) {
        if let Ok(p) = self.image_paint() {
            p.graph.take();
        }
    }
    pub(in super::super) fn image_graph(&self, units: UnitMode) -> Result<Option<Effect>> {
        let p = self.image_paint()?;
        if let Some((mode, effect)) = &*p.graph.borrow()
            && units == *mode
        {
            return Ok(Some(effect.clone()));
        }
        let props = p.properties.get();
        if target::empty(props.source) || p.input.borrow().is_none() {
            return Ok(None);
        }
        let crop = self.device().create_effect(Kind::Crop);
        crop.set_input(0, p.input.borrow().as_ref())?;
        crop.set_value(0, Value::Color(props.source))?;
        let border = self.device().create_effect(Kind::Border);
        border.set_input(0, Some(&Input::Effect(crop)))?;
        for (i, mode) in props.extend.into_iter().enumerate() {
            border.set_value(i as u32, Value::Enum(mode))?;
        }
        let affine = self.device().create_effect(Kind::Affine);
        affine.set_input(0, Some(&Input::Effect(border)))?;
        affine.set_value(0, Value::Enum(props.interpolation))?;
        // Bitmap inputs in the effect graph use DIPs. In pixel mode one
        // source texel spans one local unit, independent of bitmap DPI.
        let transform = match (p.bitmap, units, &*p.input.borrow()) {
            (true, UnitMode::Pixels, Some(Input::Bitmap(b))) => {
                Matrix::scale(b.dpi().map(|x| x / 96.)).then(self.transform())
            }
            _ => self.transform(),
        };
        affine.set_value(2, Value::Matrix(transform))?;
        p.graph.replace(Some((units, affine.clone())));
        Ok(Some(affine))
    }
}
