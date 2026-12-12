use super::*;
mod image;
use crate::graphics::{Image, PixelFormat};
pub use image::ImageBrushProperties;
pub type Color = [f32; 4];

pub(super) fn premultiply([r, g, b, a]: Color, opacity: f32) -> Color {
    let alpha = a.clamp(0., 1.) * opacity.clamp(0., 1.);
    [r * alpha, g * alpha, b * alpha, alpha]
}

#[derive(Clone, Copy, Debug)]
pub struct GradientStop {
    pub position: f32,
    pub color: Color,
}

#[derive(Clone)]
pub struct GradientStops(Rc<Stops>);
struct Stops {
    device: Device,
    stops: Vec<GradientStop>,
    ramp: Image,
}
impl GradientStops {
    pub fn stops(&self) -> &[GradientStop] {
        &self.0.stops
    }
    pub fn sample(&self, t: f32) -> Color {
        sample(self.stops(), t)
    }
}

fn sample(stops: &[GradientStop], t: f32) -> Color {
    let next = stops.partition_point(|s| s.position <= t);
    if next == 0 {
        return stops[0].color;
    }
    let left = stops[next - 1];
    if next == stops.len() {
        return left.color;
    }
    let right = stops[next];
    let factor = (t - left.position) / (right.position - left.position);
    std::array::from_fn(|i| left.color[i] + factor * (right.color[i] - left.color[i]))
}

#[derive(Clone)]
enum Paint {
    Solid(Cell<Color>),
    Image(Box<image::ImagePaint>),
    Linear(GradientStops, Point, Point),
}
#[derive(Clone)]
struct Properties {
    device: Device,
    paint: Paint,
    opacity: Cell<f32>,
    transform: Cell<Matrix>,
}
#[derive(Clone)]
pub struct Brush(Rc<Properties>);
pub(super) struct Ink {
    pub color: Color,
    pub source: Option<Image>,
    pub coords: Rect,
    pub mode: u32,
}
impl Ink {
    pub fn solid(color: Color) -> Self {
        Self {
            color,
            source: None,
            coords: [0.; 4],
            mode: 0,
        }
    }
}

impl Brush {
    pub(super) fn snapshot(&self) -> Self {
        Self(Rc::new((*self.0).clone()))
    }
    pub fn device(&self) -> &Device {
        &self.0.device
    }
    pub fn opacity(&self) -> f32 {
        self.0.opacity.get()
    }
    pub fn set_opacity(&self, v: f32) {
        self.0.opacity.set(v);
    }
    pub fn transform(&self) -> Matrix {
        self.0.transform.get()
    }
    pub fn set_transform(&self, m: Matrix) {
        if self.0.transform.replace(m) != m {
            self.reset_graph();
        }
    }
    pub fn set_color(&self, v: Color) -> Result<()> {
        let Paint::Solid(c) = &self.0.paint else {
            return Err(Error::WRONG_STATE);
        };
        c.set(v);
        Ok(())
    }
    pub fn color(&self) -> Option<Color> {
        match &self.0.paint {
            Paint::Solid(c) => Some(c.get()),
            _ => None,
        }
    }
    pub(super) fn ink(&self, device: &Device) -> Result<Ink> {
        self.device().validate(device)?;
        let opacity = self.opacity().clamp(0., 1.);
        match &self.0.paint {
            Paint::Image(_) => Err(Error::UNSUPPORTED),
            Paint::Solid(c) => Ok(Ink::solid(premultiply(c.get(), opacity))),
            Paint::Linear(stops, start, end) => {
                let m = self.transform();
                let [x, y] = m.point(*start);
                let [u, v] = m.point(*end);
                Ok(Ink {
                    color: [opacity; 4],
                    source: Some(stops.0.ramp.clone()),
                    coords: [x, y, u, v],
                    mode: 4,
                })
            }
        }
    }
}

impl Device {
    fn brush(&self, paint: Paint) -> Brush {
        Brush(Rc::new(Properties {
            device: self.clone(),
            paint,
            opacity: Cell::new(1.),
            transform: Cell::default(),
        }))
    }
    pub fn create_solid_color_brush(&self, color: Color) -> Brush {
        self.brush(Paint::Solid(Cell::new(color)))
    }
    pub fn create_gradient_stops(&self, stops: &[GradientStop]) -> Result<GradientStops> {
        if stops.is_empty()
            || stops
                .iter()
                .any(|s| !s.position.is_finite() || !s.color.into_iter().all(f32::is_finite))
            || stops.windows(2).any(|w| w[0].position > w[1].position)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let width = self.maximum_bitmap_size().min(1025);
        if width < 2 {
            return Err(Error::UNSUPPORTED);
        }
        let mut bytes = Vec::with_capacity(width as usize * 4);
        for i in 0..width {
            let color = premultiply(sample(stops, i as f32 / (width - 1) as f32), 1.);
            bytes.extend(color.map(|x| (x * 255.).round() as u8));
        }
        let ramp = Image::from_bytes(width, 1, PixelFormat::Abgr8888, width * 4, bytes)?;
        Ok(GradientStops(Rc::new(Stops {
            device: self.clone(),
            stops: stops.to_vec(),
            ramp,
        })))
    }
    pub fn create_linear_gradient_brush(
        &self,
        start: Point,
        end: Point,
        stops: &GradientStops,
    ) -> Result<Brush> {
        self.validate(&stops.0.device)?;
        Ok(self.brush(Paint::Linear(stops.clone(), start, end)))
    }
}
