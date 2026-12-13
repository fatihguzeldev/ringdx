use super::*;
mod image;
mod radial;
use crate::graphics::{Image, PixelFormat};
pub use image::ImageBrushProperties;
pub use radial::RadialGradient;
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GradientExtend {
    #[default]
    Clamp,
    Wrap,
    Mirror,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GradientGamma {
    #[default]
    Srgb,
    Linear,
}

#[derive(Clone)]
pub struct GradientStops(Rc<Stops>);
struct Stops {
    device: Device,
    stops: Vec<GradientStop>,
    ramp: Image,
    gamma: GradientGamma,
    extend: GradientExtend,
}
impl GradientStops {
    pub fn stops(&self) -> &[GradientStop] {
        &self.0.stops
    }
    pub fn gamma(&self) -> GradientGamma {
        self.0.gamma
    }
    pub fn extend(&self) -> GradientExtend {
        self.0.extend
    }
    pub(crate) fn weak_native(&self) -> std::rc::Weak<dyn std::any::Any> {
        Rc::downgrade(&self.0) as std::rc::Weak<dyn std::any::Any>
    }
    pub fn sample(&self, t: f32) -> Color {
        let t = match self.extend() {
            GradientExtend::Clamp => t.clamp(0., 1.),
            GradientExtend::Wrap => t.rem_euclid(1.),
            GradientExtend::Mirror => 1. - (t.rem_euclid(2.) - 1.).abs(),
        };
        sample(self.stops(), t, self.gamma())
    }
}

fn linear(v: f32) -> f32 {
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}
fn srgb(v: f32) -> f32 {
    if v <= 0.0031308 {
        v * 12.92
    } else {
        1.055 * v.powf(1. / 2.4) - 0.055
    }
}
fn sample(stops: &[GradientStop], t: f32, gamma: GradientGamma) -> Color {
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
    std::array::from_fn(|i| {
        let (a, b) = (left.color[i], right.color[i]);
        if i < 3 && gamma == GradientGamma::Linear {
            let a = linear(a);
            srgb(a + factor * (linear(b) - a))
        } else {
            a + factor * (b - a)
        }
    })
}

#[derive(Clone)]
enum Paint {
    Solid(Cell<Color>),
    Image(Box<image::ImagePaint>),
    Linear(GradientStops, Cell<[Point; 2]>),
    Radial(GradientStops, Cell<RadialGradient>),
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
    pub fn linear_gradient(&self) -> Option<(&GradientStops, [Point; 2])> {
        let Paint::Linear(stops, points) = &self.0.paint else {
            return None;
        };
        Some((stops, points.get()))
    }
    pub fn set_linear_gradient(&self, points: [Point; 2]) -> Result<()> {
        let Paint::Linear(_, current) = &self.0.paint else {
            return Err(Error::WRONG_STATE);
        };
        if !points.into_iter().flatten().all(f32::is_finite) {
            return Err(Error::INVALID_ARGUMENT);
        }
        current.set(points);
        Ok(())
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
        self.ink_in(device, Matrix::IDENTITY)
    }
    pub(super) fn ink_in(&self, device: &Device, world: Matrix) -> Result<Ink> {
        self.device().validate(device)?;
        let opacity = self.opacity().clamp(0., 1.);
        match &self.0.paint {
            Paint::Image(_) => Err(Error::UNSUPPORTED),
            Paint::Solid(c) => Ok(Ink::solid(premultiply(c.get(), opacity))),
            Paint::Radial(stops, properties) => {
                Ok(properties
                    .get()
                    .ink(stops, self.transform().then(world), opacity))
            }
            Paint::Linear(stops, points) => {
                let m = self.transform().then(world);
                let [start, end] = points.get();
                let [x, y] = m.point(start);
                // The gradient is a linear functional. Its normal transforms
                // by the inverse transpose, including under shear.
                let Some(Matrix([a, b, c, d, _, _])) = m.inverse() else {
                    return Ok(Ink::solid([0.; 4]));
                };
                let dx = end[0] - start[0];
                let dy = end[1] - start[1];
                let (nx, ny) = (a * dx + b * dy, c * dx + d * dy);
                let ratio = (dx * dx + dy * dy) / (nx * nx + ny * ny).max(f32::MIN_POSITIVE);
                let (u, v) = (x + nx * ratio, y + ny * ratio);
                Ok(Ink {
                    color: [opacity; 4],
                    source: Some(stops.0.ramp.clone()),
                    coords: [x, y, u, v],
                    mode: 4 | ((stops.extend() as u32) << 4),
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
        self.create_gradient_stops_with(stops, GradientGamma::Srgb, GradientExtend::Clamp)
    }
    pub fn create_gradient_stops_with(
        &self,
        stops: &[GradientStop],
        gamma: GradientGamma,
        extend: GradientExtend,
    ) -> Result<GradientStops> {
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
            let color = premultiply(sample(stops, i as f32 / (width - 1) as f32, gamma), 1.);
            bytes.extend(color.map(|x| (x * 255.).round() as u8));
        }
        let ramp = Image::from_bytes(width, 1, PixelFormat::Abgr8888, width * 4, bytes)?;
        let mut records = Vec::new();
        records
            .try_reserve_exact(stops.len())
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        records.extend_from_slice(stops);
        Ok(GradientStops(Rc::new(Stops {
            device: self.clone(),
            stops: records,
            ramp,
            gamma,
            extend,
        })))
    }
    pub fn create_linear_gradient_brush(
        &self,
        start: Point,
        end: Point,
        stops: &GradientStops,
    ) -> Result<Brush> {
        self.validate(&stops.0.device)?;
        if !start.into_iter().chain(end).all(f32::is_finite) {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(self.brush(Paint::Linear(stops.clone(), Cell::new([start, end]))))
    }
}
