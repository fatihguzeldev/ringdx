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
    input: RefCell<Option<Input>>,
    properties: Cell<ImageBrushProperties>,
    // Replacing brush state leaves command-list snapshots on the old chain.
    graph: RefCell<Option<Effect>>,
}

impl Device {
    pub fn create_image_brush(
        &self,
        input: Option<Input>,
        properties: ImageBrushProperties,
    ) -> Result<Brush> {
        properties.validate()?;
        let brush = self.brush(Paint::Image(Box::new(ImagePaint {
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
    pub fn image_properties(&self) -> Option<ImageBrushProperties> {
        self.image_paint().ok().map(|p| p.properties.get())
    }
    pub fn set_image_properties(&self, properties: ImageBrushProperties) -> Result<()> {
        properties.validate()?;
        let p = self.image_paint()?;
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
        p.graph.take();
        p.input.replace(input);
        Ok(())
    }
    pub(super) fn reset_graph(&self) {
        if let Ok(p) = self.image_paint() {
            p.graph.take();
        }
    }
    pub(in super::super) fn image_graph(&self) -> Result<Option<Effect>> {
        let p = self.image_paint()?;
        if let Some(effect) = &*p.graph.borrow() {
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
        affine.set_value(2, Value::Matrix(self.transform()))?;
        p.graph.replace(Some(affine.clone()));
        Ok(Some(affine))
    }
}
