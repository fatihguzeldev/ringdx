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
    fn paint_mode(&self, kind: u32) -> u32 {
        let linear = self.gamma() == GradientGamma::Linear && self.0.ramp.height() > 1;
        kind | ((self.extend() as u32) << 4) | ((linear as u32) << 7)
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

fn gradient_image(stops: &[GradientStop], gamma: GradientGamma, limit: u32) -> Result<Image> {
    let width = limit.min(1025);
    if width < 2 {
        return Err(Error::UNSUPPORTED);
    }
    // Bilinear filtering cannot preserve a jump or a whole segment
    // within one ramp interval. Only those gradients need the
    // exact stop lookup in overlay.wgsl.
    if stops
        .windows(2)
        .any(|w| w[1].position - w[0].position <= 1. / (width - 1) as f32)
    {
        return stop_image(stops, gamma, limit);
    }
    let mut bytes = Vec::with_capacity(width as usize * 4);
    for i in 0..width {
        let color = premultiply(sample(stops, i as f32 / (width - 1) as f32, gamma), 1.);
        bytes.extend(color.map(|x| (x * 255.).round() as u8));
    }
    Image::from_bytes(width, 1, PixelFormat::Abgr8888, width * 4, bytes).map_err(Into::into)
}

// Five rows per strip, one little-endian float per RGBA8 texel.
// Pad the last strip by repeating the final stop so upper_bound is unchanged.
fn stop_image(stops: &[GradientStop], gamma: GradientGamma, limit: u32) -> Result<Image> {
    let count = u32::try_from(stops.len()).map_err(|_| Error::OUT_OF_MEMORY)?;
    let strips = count.div_ceil(limit);
    if strips > limit / 5 {
        return Err(Error::UNSUPPORTED);
    }
    let width = count.div_ceil(strips);
    let height = strips * 5;
    let len = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or(Error::OUT_OF_MEMORY)?;
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(len)
        .map_err(|_| Error::OUT_OF_MEMORY)?;
    for strip in stops.chunks(width as usize) {
        for channel in 0..5 {
            for x in 0..width as usize {
                let s = strip[x.min(strip.len() - 1)];
                let value = match channel {
                    0 => s.position,
                    1..=3 if gamma == GradientGamma::Linear => linear(s.color[channel - 1]),
                    _ => s.color[channel - 1],
                };
                bytes.extend(value.to_le_bytes());
            }
        }
    }
    Image::from_bytes(width, height, PixelFormat::Abgr8888, width * 4, bytes).map_err(Into::into)
}

#[test]
fn narrow_gradient_stops_span_strips_without_changing_the_last_color() {
    let stops: [GradientStop; 11] = std::array::from_fn(|i| GradientStop {
        position: i as f32 / 16.,
        color: [0.25, 0.5, 1., i as f32 / 10.],
    });
    let image = gradient_image(&stops, GradientGamma::Srgb, 10).unwrap();
    assert_eq!((image.width(), image.height()), (6, 10));
    image
        .try_read(|bytes| {
            for i in 0..12 {
                let stop = stops[i.min(10)];
                let [r, g, b, a] = stop.color;
                for (channel, value) in [stop.position, r, g, b, a].into_iter().enumerate() {
                    let offset = ((i / 6 * 5 + channel) * 6 + i % 6) * 4;
                    assert_eq!(bytes[offset..offset + 4], value.to_le_bytes());
                }
            }
        })
        .unwrap();
    let wide = [stops[0], stops[10]];
    assert_eq!(
        gradient_image(&wide, GradientGamma::Srgb, 10)
            .unwrap()
            .height(),
        1
    );
    let interval = [stops[0], stops[1]];
    assert_eq!(
        gradient_image(&interval, GradientGamma::Srgb, 17)
            .unwrap()
            .height(),
        5
    );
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
                    mode: stops.paint_mode(4),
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
        let ramp = gradient_image(stops, gamma, self.maximum_bitmap_size())?;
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
