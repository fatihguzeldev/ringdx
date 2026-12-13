//! Immutable, factory-scoped path geometry. An open sink is the only writer.
//! The original figures survive every tolerance, projection and device loss.
use super::{Error, Factory, Matrix, Point, Rect, Result};
use std::{
    cell::{Cell, OnceCell, RefCell},
    rc::Rc,
};

mod boolean;
pub use boolean::{Combine, Relation};
mod flatten;
pub use flatten::PointDescription;
mod mesh;
mod stroke;
pub use mesh::{DeviceMesh, Mask, Mesh, TessellationSink};
pub use stroke::{Cap, Dash, Join, StrokeStyle, StrokeStyleDesc, StrokeTransform};

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub enum FillMode {
    #[default]
    Alternate,
    Winding,
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct SegmentFlags {
    pub unstroked: bool,
    pub round_join: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Segment {
    Line(Point),
    Quadratic(Point, Point),
    Cubic(Point, Point, Point),
    Arc {
        end: Point,
        radii: Point,
        rotation: f32,
        clockwise: bool,
        large: bool,
    },
}

fn finite(point: Point) -> bool {
    point.into_iter().all(f32::is_finite)
}

fn valid_radii(radii: Point) -> bool {
    finite(radii) && radii[0] >= 0. && radii[1] >= 0.
}

impl Segment {
    fn valid(self) -> bool {
        match self {
            Self::Line(p) => finite(p),
            Self::Quadratic(a, b) => finite(a) && finite(b),
            Self::Cubic(a, b, c) => finite(a) && finite(b) && finite(c),
            Self::Arc {
                end,
                radii,
                rotation,
                ..
            } => finite(end) && valid_radii(radii) && rotation.is_finite(),
        }
    }
}

#[derive(Clone)]
pub struct Figure {
    pub start: Point,
    pub filled: bool,
    pub closed: bool,
    pub segments: Rc<[(SegmentFlags, Segment)]>,
    pub transform: Matrix,
}

#[derive(Default)]
struct Path {
    fill: FillMode,
    figures: Vec<Figure>,
}

struct Core {
    factory: Factory,
    opened: Cell<bool>,
    path: OnceCell<Path>,
    flattened: RefCell<Option<flatten::Cached>>,
    cache: [RefCell<mesh::Cache>; 2],
}

#[derive(Clone)]
pub struct Geometry(Rc<Core>);

impl Geometry {
    pub fn factory(&self) -> &Factory {
        &self.0.factory
    }
    pub fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }

    pub fn open(&self) -> Result<GeometrySink> {
        if self.0.opened.replace(true) {
            return Err(Error::WRONG_STATE);
        }
        Ok(GeometrySink {
            target: self.clone(),
            path: Path::default(),
            active: None,
            flags: SegmentFlags::default(),
            error: None,
            closed: false,
        })
    }

    fn path(&self) -> Result<&Path> {
        self.0.path.get().ok_or(Error::WRONG_STATE)
    }
    pub fn figures(&self) -> Result<&[Figure]> {
        Ok(&self.path()?.figures)
    }
    pub fn fill_mode(&self) -> Result<FillMode> {
        Ok(self.path()?.fill)
    }
    pub fn segment_count(&self) -> Result<usize> {
        Ok(self
            .figures()?
            .iter()
            .map(|f| f.segments.len() + usize::from(f.closed))
            .sum())
    }
}

struct Pending {
    start: Point,
    filled: bool,
    segments: Vec<(SegmentFlags, Segment)>,
}

pub struct GeometrySink {
    target: Geometry,
    path: Path,
    active: Option<Pending>,
    flags: SegmentFlags,
    error: Option<Error>,
    closed: bool,
}

impl GeometrySink {
    fn fail(&mut self, error: Error) {
        self.error.get_or_insert(error);
    }
    pub fn set_fill_mode(&mut self, fill: FillMode) {
        if self.active.is_some() || !self.path.figures.is_empty() {
            self.fail(Error::WRONG_STATE);
        } else {
            self.path.fill = fill;
        }
    }
    pub fn set_segment_flags(&mut self, flags: SegmentFlags) {
        self.flags = flags;
    }

    pub fn begin_figure(&mut self, start: Point, filled: bool) {
        if self.closed || self.active.is_some() {
            self.fail(Error::WRONG_STATE);
        } else if !finite(start) {
            self.fail(Error::INVALID_ARGUMENT);
        } else {
            self.active = Some(Pending {
                start,
                filled,
                segments: Vec::new(),
            });
        }
    }

    pub fn add(&mut self, segment: Segment) {
        if self.error.is_some() {
            return;
        }
        let Some(figure) = self.active.as_mut() else {
            return self.fail(Error::WRONG_STATE);
        };
        if !segment.valid() {
            return self.fail(Error::INVALID_ARGUMENT);
        }
        if figure.segments.try_reserve(1).is_err() {
            return self.fail(Error::OUT_OF_MEMORY);
        }
        figure.segments.push((self.flags, segment));
    }

    pub fn add_line(&mut self, end: Point) {
        self.add(Segment::Line(end));
    }
    pub fn add_quadratic(&mut self, control: Point, end: Point) {
        self.add(Segment::Quadratic(control, end));
    }
    pub fn add_cubic(&mut self, a: Point, b: Point, end: Point) {
        self.add(Segment::Cubic(a, b, end));
    }
    pub fn add_arc(
        &mut self,
        end: Point,
        radii: Point,
        rotation: f32,
        clockwise: bool,
        large: bool,
    ) {
        self.add(Segment::Arc {
            end,
            radii,
            rotation,
            clockwise,
            large,
        });
    }

    pub fn end_figure(&mut self, closed: bool) {
        let Some(figure) = self.active.take() else {
            return self.fail(Error::WRONG_STATE);
        };
        if self.path.figures.try_reserve(1).is_err() {
            return self.fail(Error::OUT_OF_MEMORY);
        }
        self.path.figures.push(Figure {
            start: figure.start,
            filled: figure.filled,
            closed,
            segments: figure.segments.into(),
            transform: Matrix::IDENTITY,
        });
    }

    pub fn close(&mut self) -> Result<()> {
        if std::mem::replace(&mut self.closed, true) || self.active.is_some() {
            self.fail(Error::WRONG_STATE);
        }
        if let Some(error) = self.error {
            return Err(error);
        }
        self.target
            .0
            .path
            .set(std::mem::take(&mut self.path))
            .map_err(|_| Error::WRONG_STATE)
    }
}

impl Factory {
    pub fn create_path_geometry(&self) -> Geometry {
        Geometry(Rc::new(Core {
            factory: self.clone(),
            opened: Cell::new(false),
            path: OnceCell::new(),
            flattened: RefCell::default(),
            cache: Default::default(),
        }))
    }

    pub fn create_geometry_group(&self, fill: FillMode, children: &[Geometry]) -> Result<Geometry> {
        let geometry = self.create_path_geometry();
        let mut sink = geometry.open()?;
        sink.set_fill_mode(fill);
        for child in children {
            if !self.same_object(child.factory()) {
                return Err(Error::WRONG_FACTORY);
            }
            let figures = child.figures()?;
            sink.path
                .figures
                .try_reserve(figures.len())
                .map_err(|_| Error::OUT_OF_MEMORY)?;
            sink.path.figures.extend_from_slice(figures);
        }
        sink.close()?;
        Ok(geometry)
    }

    pub fn create_transformed_geometry(
        &self,
        source: &Geometry,
        transform: Matrix,
    ) -> Result<Geometry> {
        if !transform.0.into_iter().all(f32::is_finite) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let mut geometry =
            self.create_geometry_group(source.fill_mode()?, std::slice::from_ref(source))?;
        let path = Rc::get_mut(&mut geometry.0)
            .unwrap()
            .path
            .get_mut()
            .unwrap();
        for figure in &mut path.figures {
            figure.transform = figure.transform.then(transform);
            if !figure.transform.0.into_iter().all(f32::is_finite) {
                return Err(Error::INVALID_ARGUMENT);
            }
        }
        Ok(geometry)
    }

    pub fn create_rectangle_geometry(&self, rect: Rect) -> Result<Geometry> {
        self.create_rounded_rectangle_geometry(rect, [0., 0.])
    }

    pub fn create_rounded_rectangle_geometry(
        &self,
        [l, t, r, b]: Rect,
        radii: Point,
    ) -> Result<Geometry> {
        if ![l, t, r, b].into_iter().all(f32::is_finite) || r < l || b < t || !valid_radii(radii) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let [mut x, mut y] = radii;
        if x == 0. || y == 0. {
            x = 0.;
            y = 0.;
        }
        let x = x.min((r - l) * 0.5);
        let y = y.min((b - t) * 0.5);
        let geometry = self.create_path_geometry();
        let mut sink = geometry.open()?;
        sink.begin_figure([l + x, t], true);
        let corners = [
            ([r - x, t], [r, t + y]),
            ([r, b - y], [r - x, b]),
            ([l + x, b], [l, b - y]),
            ([l, t + y], [l + x, t]),
        ];
        for (i, (a, c)) in corners.into_iter().enumerate() {
            if i != 3 || x > 0. {
                sink.add_line(a);
            }
            if x > 0. && y > 0. {
                sink.add_arc(c, [x, y], 0., true, false);
            }
        }
        sink.end_figure(true);
        sink.close()?;
        Ok(geometry)
    }

    pub fn create_ellipse_geometry(&self, [x, y]: Point, radii: Point) -> Result<Geometry> {
        if !valid_radii(radii) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let geometry = self.create_path_geometry();
        let mut sink = geometry.open()?;
        sink.begin_figure([x + radii[0], y], true);
        sink.add_arc([x - radii[0], y], radii, 0., true, false);
        sink.add_arc([x + radii[0], y], radii, 0., true, false);
        sink.end_figure(true);
        sink.close()?;
        Ok(geometry)
    }
}

#[cfg(test)]
mod tests;
