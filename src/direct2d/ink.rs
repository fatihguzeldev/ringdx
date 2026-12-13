//! Variable-radius cubic strokes. Rendering and streaming use the same cached
//! union of swept nib contours, in device-independent units.
use super::{
    Brush, Device, Error, Matrix, Point, Rect, RenderTarget, Result,
    geometry::{FillMode, Geometry, GeometrySink},
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct InkPoint {
    pub point: Point,
    pub radius: f32,
}
impl InkPoint {
    fn valid(self) -> bool {
        self.point.into_iter().all(f32::is_finite) && self.radius.is_finite() && self.radius >= 0.
    }
    fn sample(self) -> [f64; 3] {
        [self.point[0], self.point[1], self.radius].map(f64::from)
    }
}

pub type InkSegment = [InkPoint; 3];

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum Nib {
    #[default]
    Round,
    Square,
}

#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct InkStyleDesc {
    pub nib: Nib,
    pub transform: Matrix,
}

#[derive(Clone)]
pub struct InkStyle(Device, Rc<Cell<InkStyleDesc>>);

impl InkStyle {
    pub fn device(&self) -> &Device {
        &self.0
    }
    pub fn desc(&self) -> InkStyleDesc {
        self.1.get()
    }
    pub fn set_nib(&self, nib: Nib) {
        self.1.set(InkStyleDesc { nib, ..self.desc() });
    }
    pub fn set_transform(&self, transform: Matrix) -> Result<()> {
        if !transform.0.into_iter().all(f32::is_finite) {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.1.set(InkStyleDesc {
            transform,
            ..self.desc()
        });
        Ok(())
    }
}

struct Envelope {
    style: InkStyleDesc,
    tolerance: f32,
    geometry: Geometry,
}
struct Stroke {
    start: InkPoint,
    segments: Vec<InkSegment>,
    envelope: Option<Envelope>,
}
#[derive(Clone)]
pub struct Ink(Device, Rc<RefCell<Stroke>>);

impl Device {
    pub fn create_ink(&self, start: InkPoint) -> Result<Ink> {
        if !start.valid() {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(Ink(
            self.clone(),
            Rc::new(RefCell::new(Stroke {
                start,
                segments: Vec::new(),
                envelope: None,
            })),
        ))
    }
    pub fn create_ink_style(&self, desc: InkStyleDesc) -> Result<InkStyle> {
        if !desc.transform.0.into_iter().all(f32::is_finite) {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(InkStyle(self.clone(), Rc::new(Cell::new(desc))))
    }
}

impl Ink {
    pub fn device(&self) -> &Device {
        &self.0
    }
    pub(super) fn snapshot(&self) -> Result<Self> {
        let stroke = Stroke {
            start: self.start_point(),
            segments: self.segments(0, self.segment_count())?,
            envelope: None,
        };
        Ok(Self(self.0.clone(), Rc::new(RefCell::new(stroke))))
    }
    pub fn start_point(&self) -> InkPoint {
        self.1.borrow().start
    }
    pub fn set_start_point(&self, point: InkPoint) -> Result<()> {
        if !point.valid() {
            return Err(Error::INVALID_ARGUMENT);
        }
        let mut ink = self.1.borrow_mut();
        ink.start = point;
        ink.envelope = None;
        Ok(())
    }
    pub fn segment_count(&self) -> u32 {
        self.1.borrow().segments.len() as u32
    }
    pub fn segments(&self, first: u32, count: u32) -> Result<Vec<InkSegment>> {
        let end = first.checked_add(count).ok_or(Error::INVALID_ARGUMENT)?;
        let ink = self.1.borrow();
        let source = ink
            .segments
            .get(first as usize..end as usize)
            .ok_or(Error::INVALID_ARGUMENT)?;
        let mut result = Vec::new();
        result
            .try_reserve_exact(source.len())
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        result.extend_from_slice(source);
        Ok(result)
    }
    fn edit(&self, first: Option<u32>, segments: &[InkSegment]) -> Result<()> {
        if !segments.iter().flatten().all(|p| p.valid()) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let mut ink = self.1.borrow_mut();
        if let Some(first) = first {
            let start = first as usize;
            let end = start
                .checked_add(segments.len())
                .ok_or(Error::INVALID_ARGUMENT)?;
            ink.segments
                .get_mut(start..end)
                .ok_or(Error::INVALID_ARGUMENT)?
                .copy_from_slice(segments);
        } else {
            if ink.segments.len().saturating_add(segments.len()) > u32::MAX as usize {
                return Err(Error::OUT_OF_MEMORY);
            }
            ink.segments
                .try_reserve(segments.len())
                .map_err(|_| Error::OUT_OF_MEMORY)?;
            ink.segments.extend_from_slice(segments);
        }
        ink.envelope = None;
        Ok(())
    }
    pub fn add_segments(&self, segments: &[InkSegment]) -> Result<()> {
        self.edit(None, segments)
    }
    pub fn set_segments(&self, first: u32, segments: &[InkSegment]) -> Result<()> {
        self.edit(Some(first), segments)
    }
    pub fn set_segment_at_end(&self, segment: InkSegment) -> Result<()> {
        let index = self
            .segment_count()
            .checked_sub(1)
            .ok_or(Error::INVALID_ARGUMENT)?;
        self.set_segments(index, &[segment])
    }
    pub fn remove_segments_at_end(&self, count: u32) -> Result<()> {
        let len = self
            .segment_count()
            .checked_sub(count)
            .ok_or(Error::INVALID_ARGUMENT)?;
        let mut ink = self.1.borrow_mut();
        ink.segments.truncate(len as usize);
        ink.envelope = None;
        Ok(())
    }

    fn envelope(
        &self,
        style: Option<&InkStyle>,
        world: Matrix,
        tolerance: f32,
    ) -> Result<Geometry> {
        if !tolerance.is_finite() || tolerance <= 0. || !world.0.into_iter().all(f32::is_finite) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let mut desc = if let Some(style) = style {
            self.device().validate(style.device())?;
            style.desc()
        } else {
            InkStyleDesc::default()
        };
        // The nib transforms offsets from the pen center. Its translation
        // is observable through GetNibTransform but does not move the stroke.
        desc.transform.0[4..].fill(0.);
        let tolerance = tolerance / world.maximum_scale_factor().max(1.);
        if tolerance <= 0. {
            return Err(Error::INVALID_ARGUMENT);
        }
        let mut ink = self.1.borrow_mut();
        if let Some(saved) = &ink.envelope
            && saved.style == desc
            && saved.tolerance == tolerance
        {
            return Ok(saved.geometry.clone());
        }
        let geometry = ink.build(self.device(), desc, tolerance)?;
        ink.envelope = Some(Envelope {
            style: desc,
            tolerance,
            geometry: geometry.clone(),
        });
        Ok(geometry)
    }

    pub fn stream_as_geometry(
        &self,
        style: Option<&InkStyle>,
        world: Matrix,
        tolerance: f32,
        sink: &mut GeometrySink,
    ) -> Result<()> {
        let geometry = self.envelope(style, world, tolerance)?;
        sink.set_fill_mode(FillMode::Winding);
        for figure in geometry.figures()? {
            sink.begin_figure(world.point(figure.start), true);
            for (_, segment) in figure.segments.iter() {
                if let super::geometry::Segment::Line(p) = segment {
                    sink.add_line(world.point(*p));
                }
            }
            sink.end_figure(true);
        }
        Ok(())
    }
    pub fn bounds(&self, style: Option<&InkStyle>, world: Matrix) -> Result<Rect> {
        let geometry = self.envelope(style, world, 0.25)?;
        self.device()
            .factory()
            .create_transformed_geometry(&geometry, world)?
            .bounds(0.25)
    }
}

// Bound the whole expanded stroke, not just recursion depth per cubic.
// Each adjacent pair forms a hull over two copies of the nib.
const MAX_CORNERS: usize = 2 * 1024 * 1024;
type Sample = [f64; 3];
fn flatten(
    curve: [Sample; 4],
    nib: f64,
    tolerance: f64,
    depth: u8,
    out: &mut Vec<Sample>,
) -> Result<()> {
    let [a, b, c, d] = curve;
    let error = |p: Sample, t: f64| {
        let e: Sample = std::array::from_fn(|i| p[i] - (a[i] + (d[i] - a[i]) * t));
        e[0].hypot(e[1]) + e[2].abs() * nib
    };
    if error(b, 1. / 3.).max(error(c, 2. / 3.)) <= tolerance {
        if out.len() > MAX_CORNERS / 8 {
            return Err(Error::OUT_OF_MEMORY);
        }
        out.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
        out.push(d);
        return Ok(());
    }
    if depth >= 20 {
        return Err(Error::OUT_OF_MEMORY);
    }
    let mid = |a: Sample, b: Sample| std::array::from_fn(|i| (a[i] + b[i]) * 0.5);
    let (ab, bc, cd) = (mid(a, b), mid(b, c), mid(c, d));
    let (left, right) = (mid(ab, bc), mid(bc, cd));
    let center = mid(left, right);
    flatten([a, ab, left, center], nib, tolerance, depth + 1, out)?;
    flatten([center, right, cd, d], nib, tolerance, depth + 1, out)
}

// Between adjacent samples both nib position and radius vary linearly.
// The swept boundary is the convex hull of those two copies of the nib.
fn hull(points: &mut [Point], out: &mut Vec<Point>) {
    points.sort_unstable_by(|a, b| a[0].total_cmp(&b[0]).then_with(|| a[1].total_cmp(&b[1])));
    out.clear();
    for reverse in [false, true] {
        let base = out.len();
        for i in 0..points.len() {
            let p = points[if reverse { points.len() - 1 - i } else { i }];
            while out.len() >= base + 2 {
                let n = out.len();
                let [a, b] = out[n - 2].map(f64::from);
                let [c, d] = out[n - 1].map(f64::from);
                if (c - a) * (f64::from(p[1]) - b) > (d - b) * (f64::from(p[0]) - a) {
                    break;
                }
                out.pop();
            }
            out.push(p);
        }
        out.pop();
    }
}

impl Stroke {
    fn build(&self, device: &Device, style: InkStyleDesc, tolerance: f32) -> Result<Geometry> {
        let mut samples = vec![self.start.sample()];
        let factor = f64::from(style.transform.maximum_scale_factor())
            * if style.nib == Nib::Square {
                std::f64::consts::SQRT_2
            } else {
                1.
            };
        let error = f64::from(tolerance) * 0.5;
        for segment in &self.segments {
            let [b, c, d] = segment.map(InkPoint::sample);
            flatten(
                [*samples.last().unwrap(), b, c, d],
                factor,
                error,
                0,
                &mut samples,
            )?;
        }
        if samples.len() == 1 {
            samples.push(samples[0]);
        }
        let radius = samples.iter().map(|p| p[2]).fold(0., f64::max) * factor;
        let nib = match style.nib {
            Nib::Square => vec![[-1., -1.], [1., -1.], [1., 1.], [-1., 1.]],
            Nib::Round => {
                let count = (std::f64::consts::PI * (radius / (2. * error)).sqrt())
                    .ceil()
                    .max(4.);
                if count > 65_536. {
                    return Err(Error::OUT_OF_MEMORY);
                }
                let steps = (count as usize).next_multiple_of(4);
                (0..steps)
                    .map(|i| {
                        let angle = std::f64::consts::TAU * i as f64 / steps as f64;
                        [angle.cos() as f32, angle.sin() as f32]
                    })
                    .collect()
            }
        };
        if samples.len() - 1 > MAX_CORNERS / (2 * nib.len()) {
            return Err(Error::OUT_OF_MEMORY);
        }
        let mut corners = Vec::with_capacity(2 * nib.len());
        let mut boundary = Vec::with_capacity(2 * nib.len());
        let shape = device.factory().create_path_geometry();
        let mut sink = shape.open()?;
        sink.set_fill_mode(FillMode::Winding);
        for pair in samples.windows(2) {
            corners.clear();
            for &[x, y, r] in pair {
                for &v in &nib {
                    let [u, w] = style.transform.point(v.map(|a| a * r as f32));
                    corners.push([x as f32 + u, y as f32 + w]);
                }
            }
            hull(&mut corners, &mut boundary);
            if boundary.len() < 3 {
                continue;
            }
            sink.begin_figure(boundary[0], true);
            for &p in &boundary[1..] {
                sink.add_line(p);
            }
            sink.end_figure(true);
        }
        sink.close()?;
        shape.outline(tolerance)
    }
}

impl RenderTarget {
    pub fn draw_ink(&mut self, ink: &Ink, brush: &Brush, style: Option<&InkStyle>) {
        if self.capture(|| super::Command::Ink(ink.clone(), brush.clone(), style.cloned()))
            || !self.active()
        {
            return;
        }
        if let Err(error) = self.device().validate(ink.device()) {
            return self.fail(error);
        }
        match ink.envelope(style, self.transform(), 0.25) {
            Ok(geometry) => self.fill_geometry(&geometry, brush),
            Err(e) => self.fail(e),
        }
    }
}
