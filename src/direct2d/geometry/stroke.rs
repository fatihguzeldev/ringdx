use super::{
    flatten::{Polyline, length},
    *,
};
use lyon_tessellation::{
    BuffersBuilder, LineCap, LineJoin, StrokeOptions, StrokeTessellator, StrokeVertex,
    VertexBuffers, path::Path as LyonPath,
};

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub enum Cap {
    #[default]
    Flat,
    Square,
    Round,
    Triangle,
}
impl Cap {
    fn lyon(self) -> LineCap {
        match self {
            Self::Flat | Self::Triangle => LineCap::Butt,
            Self::Square => LineCap::Square,
            Self::Round => LineCap::Round,
        }
    }
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub enum Join {
    #[default]
    Miter,
    Bevel,
    Round,
    MiterOrBevel,
}

#[derive(Clone, Default, Debug, PartialEq)]
pub enum Dash {
    #[default]
    Solid,
    Dash,
    Dot,
    DashDot,
    DashDotDot,
    Custom(Vec<f32>),
}
impl Dash {
    fn lengths(&self) -> &[f32] {
        match self {
            Self::Solid => &[],
            Self::Dash => &[2., 2.],
            Self::Dot => &[0., 2.],
            Self::DashDot => &[2., 2., 0., 2.],
            Self::DashDotDot => &[2., 2., 0., 2., 0., 2.],
            Self::Custom(values) => values,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct StrokeStyleDesc {
    pub start: Cap,
    pub end: Cap,
    pub dash_cap: Cap,
    pub join: Join,
    pub miter_limit: f32,
    pub dash: Dash,
    pub dash_offset: f32,
}

impl Default for StrokeStyleDesc {
    fn default() -> Self {
        Self {
            start: Cap::Flat,
            end: Cap::Flat,
            dash_cap: Cap::Flat,
            join: Join::Miter,
            miter_limit: 10.,
            dash: Dash::Solid,
            dash_offset: 0.,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StrokeTransform {
    #[default]
    Normal,
    Fixed,
    Hairline,
}
impl StrokeTransform {
    /// The centerline receives the entire transform. Only the part after
    /// tessellation scales the stroked outline.
    pub(super) fn split(
        style: Option<&StrokeStyle>,
        world: Matrix,
        dpi: Matrix,
    ) -> (Matrix, Matrix) {
        match style.map_or(Self::Normal, StrokeStyle::transform_type) {
            Self::Normal => (Matrix::IDENTITY, world.then(dpi)),
            Self::Fixed => (world, dpi),
            Self::Hairline => (world.then(dpi), Matrix::IDENTITY),
        }
    }
}

#[derive(Clone)]
pub struct StrokeStyle(Factory, Rc<StrokeStyleDesc>, StrokeTransform);
impl StrokeStyle {
    pub fn factory(&self) -> &Factory {
        &self.0
    }
    pub fn transform_type(&self) -> StrokeTransform {
        self.2
    }
    pub fn desc(&self) -> &StrokeStyleDesc {
        &self.1
    }
}
impl PartialEq for StrokeStyle {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.1, &other.1)
    }
}
impl Factory {
    pub fn create_stroke_style(&self, desc: StrokeStyleDesc) -> Result<StrokeStyle> {
        self.create_transformed_stroke_style(desc, StrokeTransform::Normal)
    }
    pub fn create_transformed_stroke_style(
        &self,
        desc: StrokeStyleDesc,
        transform: StrokeTransform,
    ) -> Result<StrokeStyle> {
        let lengths = desc.dash.lengths();
        if !desc.miter_limit.is_finite()
            || desc.miter_limit < 1.
            || !desc.dash_offset.is_finite()
            || lengths.iter().any(|&x| !x.is_finite() || x < 0.)
            || matches!(desc.dash, Dash::Custom(_)) && lengths.iter().all(|&x| x == 0.)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(StrokeStyle(self.clone(), Rc::new(desc), transform))
    }
}

type Triangles = VertexBuffers<Point, u32>;

fn triangle_cap(out: &mut Triangles, tip: Point, inside: Point, radius: f32) -> Result<()> {
    let dx = tip[0] - inside[0];
    let dy = tip[1] - inside[1];
    let scale = radius / dx.hypot(dy);
    if !scale.is_finite() {
        return Ok(());
    }
    let (x, y) = (dx * scale, dy * scale);
    let start = u32::try_from(out.vertices.len() + 2).map_err(|_| Error::OUT_OF_MEMORY)? - 2;
    out.vertices.extend([
        [tip[0] - y, tip[1] + x],
        [tip[0] + x, tip[1] + y],
        [tip[0] + y, tip[1] - x],
    ]);
    out.indices.extend([start, start + 1, start + 2]);
    Ok(())
}

struct Stroke<'a> {
    desc: &'a StrokeStyleDesc,
    width: f32,
    tolerance: f32,
    tess: StrokeTessellator,
    out: &'a mut Triangles,
}

impl Stroke<'_> {
    fn run(
        &mut self,
        points: &[Point],
        closed: bool,
        start: Cap,
        end: Cap,
        rounded: bool,
    ) -> Result<()> {
        if points.is_empty() {
            return Ok(());
        }
        let mut path = LyonPath::builder();
        path.begin(points[0].into());
        for &p in &points[1..] {
            path.line_to(p.into());
        }
        path.end(closed);
        let join = match self.desc.join {
            _ if rounded => LineJoin::Round,
            Join::Miter => LineJoin::MiterClip,
            Join::Round => LineJoin::Round,
            Join::Bevel => LineJoin::Bevel,
            Join::MiterOrBevel => LineJoin::Miter,
        };
        let opts = StrokeOptions::default()
            .with_line_width(self.width)
            .with_tolerance(self.tolerance)
            .with_miter_limit(self.desc.miter_limit)
            .with_start_cap(start.lyon())
            .with_end_cap(end.lyon())
            .with_line_join(join);
        self.tess
            .tessellate_path(
                &path.build(),
                &opts,
                &mut BuffersBuilder::new(self.out, |v: StrokeVertex| v.position().to_array()),
            )
            .map_err(|_| Error::INVALID_ARGUMENT)?;
        if !closed && points.len() >= 2 {
            let last = points.len() - 1;
            if start == Cap::Triangle {
                triangle_cap(self.out, points[0], points[1], self.width * 0.5)?;
            }
            if end == Cap::Triangle {
                triangle_cap(self.out, points[last], points[last - 1], self.width * 0.5)?;
            }
        }
        Ok(())
    }

    fn draw(&mut self, line: &Polyline) -> Result<()> {
        let dashes = self.desc.dash.lengths();
        let rounded = line.flags.iter().any(|f| f.round_join);
        if dashes.is_empty() && !line.flags.iter().any(|f| f.unstroked) {
            let n = line.points.len() - usize::from(line.closed);
            return self.run(
                &line.points[..n],
                line.closed,
                self.desc.start,
                self.desc.end,
                rounded,
            );
        }
        let mut run = Vec::new();
        let width = f64::from(self.width);
        let dash = |i: usize| f64::from(dashes[i % dashes.len()]) * width;
        let mut index = 0;
        let mut remaining = f64::INFINITY;
        if !dashes.is_empty() {
            let count = dashes.len() * (1 + dashes.len() % 2);
            let period = (0..count).map(dash).sum::<f64>();
            let mut offset =
                (f64::from(self.desc.dash_offset) * f64::from(self.width)).rem_euclid(period);
            while offset > 0. && offset >= dash(index) {
                offset -= dash(index);
                index += 1;
            }
            remaining = dash(index) - offset;
        }
        let cap = if dashes.is_empty() {
            Cap::Flat
        } else {
            self.desc.dash_cap
        };
        let mut start = if line.closed { cap } else { self.desc.start };
        let mut transitions = 0;
        for (edge, flags) in line.points.windows(2).zip(&line.flags) {
            if flags.unstroked {
                self.run(&run, false, start, cap, rounded)?;
                run.clear();
                start = cap;
                continue;
            }
            let len = length(edge);
            let mut at = 0.;
            let sample = |x: f64| {
                [0, 1].map(|i| {
                    (f64::from(edge[0][i])
                        + (f64::from(edge[1][i]) - f64::from(edge[0][i])) * (x / len))
                        as f32
                })
            };
            while at < len {
                let next = (at + remaining).min(len);
                if index % 2 == 0 {
                    if run.is_empty() {
                        run.push(sample(at));
                    }
                    run.push(sample(next));
                }
                if next == len && remaining > len - at {
                    remaining -= len - at;
                    break;
                }
                if index % 2 == 0 {
                    self.run(&run, false, start, cap, rounded)?;
                    run.clear();
                }
                if transitions >= 1_048_576 {
                    return Err(Error::OUT_OF_MEMORY);
                }
                transitions += 1;
                index += 1;
                remaining = dash(index);
                start = cap;
                at = next;
            }
        }
        self.run(
            &run,
            false,
            start,
            if line.closed { cap } else { self.desc.end },
            rounded,
        )
    }
}

pub(super) fn build(
    lines: &[Polyline],
    width: f32,
    style: Option<&StrokeStyle>,
    tolerance: f32,
    out: &mut Triangles,
) -> Result<()> {
    if width == 0. {
        return Ok(());
    }
    let default = StrokeStyleDesc::default();
    let mut stroke = Stroke {
        desc: style.map_or(&default, StrokeStyle::desc),
        width,
        tolerance,
        tess: StrokeTessellator::new(),
        out,
    };
    for line in lines {
        stroke.draw(line)?;
    }
    Ok(())
}
