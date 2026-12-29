use super::*;
use crate::direct2d::Device;
use crate::graphics::coverage;
use lyon_tessellation::{
    BuffersBuilder, FillOptions, FillRule, FillTessellator, FillVertex, VertexBuffers,
    path::Path as LyonPath,
};

pub struct Mask {
    pub bounds: [i32; 4],
    pub coverage: Vec<u8>,
}

#[derive(PartialEq)]
struct Projection {
    transform: Matrix,
    clip: [i32; 4],
    aliased: bool,
}

struct Triangles {
    factory: Factory,
    vertices: Vec<Point>,
    bounds: Rect,
    indices: Vec<u32>,
    last: RefCell<Option<(Projection, Rc<Mask>)>>,
}

#[derive(Clone)]
pub struct Mesh(Rc<Triangles>);

#[derive(Default)]
pub(super) struct Cache {
    tolerance: f32,
    before: Matrix,
    stroke: Option<(f32, Option<StrokeStyle>)>,
    mesh: Option<Mesh>,
}

impl Mesh {
    fn new(factory: &Factory, data: VertexBuffers<Point, u32>) -> Result<Self> {
        if data.vertices.iter().any(|&v| !finite(v)) {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(Self(Rc::new(Triangles {
            factory: factory.clone(),
            bounds: flatten::bounds(data.vertices.iter().copied()),
            vertices: data.vertices,
            indices: data.indices,
            last: RefCell::default(),
        })))
    }

    pub fn factory(&self) -> &Factory {
        &self.0.factory
    }
    pub fn vertices(&self) -> &[Point] {
        &self.0.vertices
    }
    pub fn indices(&self) -> &[u32] {
        &self.0.indices
    }
    pub fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
    pub fn bounds(&self) -> Rect {
        self.0.bounds
    }
    pub fn triangles(&self) -> impl ExactSizeIterator<Item = [Point; 3]> + '_ {
        self.indices()
            .chunks_exact(3)
            .map(|tri| [0, 1, 2].map(|i| self.vertices()[tri[i] as usize]))
    }

    pub fn mask(&self, transform: Matrix, clip: [i32; 4], aliased: bool) -> Result<Rc<Mask>> {
        let projection = Projection {
            transform,
            clip,
            aliased,
        };
        if let Some((old, mask)) = &*self.0.last.borrow()
            && *old == projection
        {
            return Ok(mask.clone());
        }
        if !transform.0.into_iter().all(f32::is_finite) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let mut vertices = Vec::new();
        vertices
            .try_reserve_exact(self.vertices().len())
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        for &p in self.vertices() {
            let projected = transform.point(p);
            if !finite(projected) {
                return Err(Error::INVALID_ARGUMENT);
            }
            vertices.push(projected);
        }
        let [l, t, r, b] = flatten::bounds(vertices.iter().copied());
        let left = (l.floor() as i32).max(clip[0]);
        let top = (t.floor() as i32).max(clip[1]);
        let right = (r.ceil() as i32).min(clip[2]).max(left);
        let bottom = (b.ceil() as i32).min(clip[3]).max(top);
        let bounds = [left, top, right, bottom];
        let coverage = coverage::path_mask(&vertices, self.indices(), bounds, aliased)
            .ok_or(Error::OUT_OF_MEMORY)?;
        let mask = Rc::new(Mask { bounds, coverage });
        self.0.last.replace(Some((projection, mask.clone())));
        Ok(mask)
    }

    fn contains(&self, p: Point) -> Result<bool> {
        if !finite(p) {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(self.triangles().any(|[a, b, c]| {
            let x = cross(a, b, p);
            let y = cross(b, c, p);
            let z = cross(c, a, p);
            (x >= 0. && y >= 0. && z >= 0. || x <= 0. && y <= 0. && z <= 0.) && cross(a, b, c) != 0.
        }))
    }
}

pub(super) fn cross(a: Point, b: Point, c: Point) -> f64 {
    let [ax, ay] = a.map(f64::from);
    let [bx, by] = b.map(f64::from);
    let [cx, cy] = c.map(f64::from);
    (bx - ax) * (cy - ay) - (by - ay) * (cx - ax)
}

impl Geometry {
    pub fn tessellate(
        &self,
        tolerance: f32,
        stroke: Option<(f32, Option<&StrokeStyle>)>,
    ) -> Result<Mesh> {
        self.tessellate_at(tolerance, stroke, Matrix::IDENTITY)
    }
    fn tessellate_at(
        &self,
        tolerance: f32,
        mut stroke: Option<(f32, Option<&StrokeStyle>)>,
        before: Matrix,
    ) -> Result<Mesh> {
        if let Some((width, style)) = stroke {
            if !width.is_finite() || width < 0. {
                return Err(Error::INVALID_ARGUMENT);
            }
            if style.is_some_and(|s| !s.factory().same_object(self.factory())) {
                return Err(Error::WRONG_FACTORY);
            }
            if style.is_some_and(|s| s.transform_type() == StrokeTransform::Hairline) {
                stroke = Some((1., style));
            }
        }
        let slot = &self.0.cache[usize::from(stroke.is_some())];
        let key = stroke.map(|(width, style)| (width, style.cloned()));
        {
            let cache = slot.borrow();
            if cache.tolerance == tolerance
                && cache.before == before
                && cache.stroke == key
                && let Some(mesh) = &cache.mesh
            {
                return Ok(mesh.clone());
            }
        }
        let lines = if before == Matrix::IDENTITY {
            self.flattened(tolerance)?
        } else {
            self.factory()
                .create_transformed_geometry(self, before)?
                .flattened(tolerance)?
        };
        let mut data = VertexBuffers::<Point, u32>::new();
        if let Some((width, style)) = stroke {
            stroke::build(&lines, width, style, tolerance, &mut data)?;
        } else {
            let mut path = LyonPath::builder();
            for line in lines.iter().filter(|line| line.filled) {
                let len = line.points.len() - usize::from(line.closed);
                if len < 3 {
                    continue;
                }
                path.begin(line.points[0].into());
                for &p in &line.points[1..len] {
                    path.line_to(p.into());
                }
                path.end(true);
            }
            let rule = match self.fill_mode()? {
                FillMode::Alternate => FillRule::EvenOdd,
                FillMode::Winding => FillRule::NonZero,
            };
            let options = FillOptions::default()
                .with_tolerance(tolerance)
                .with_fill_rule(rule);
            FillTessellator::new()
                .tessellate_path(
                    &path.build(),
                    &options,
                    &mut BuffersBuilder::new(&mut data, |v: FillVertex| v.position().to_array()),
                )
                .map_err(|_| Error::INVALID_ARGUMENT)?;
        }
        let mesh = Mesh::new(self.factory(), data)?;
        slot.replace(Cache {
            tolerance,
            before,
            stroke: key,
            mesh: Some(mesh.clone()),
        });
        Ok(mesh)
    }

    pub fn area(&self, tolerance: f32) -> Result<f32> {
        let mesh = self.tessellate(tolerance, None)?;
        Ok((mesh
            .triangles()
            .map(|[a, b, c]| cross(a, b, c).abs())
            .sum::<f64>()
            * 0.5) as f32)
    }
    pub fn fill_contains(&self, p: Point, tolerance: f32) -> Result<bool> {
        self.tessellate(tolerance, None)?.contains(p)
    }
    pub fn stroke_contains(
        &self,
        p: Point,
        width: f32,
        style: Option<&StrokeStyle>,
        tolerance: f32,
    ) -> Result<bool> {
        self.tessellate(tolerance, Some((width, style)))?
            .contains(p)
    }
    pub fn mask(
        &self,
        transform: Matrix,
        clip: [i32; 4],
        stroke: Option<(f32, Option<&StrokeStyle>)>,
        aliased: bool,
    ) -> Result<Rc<Mask>> {
        self.mask_with_dpi(transform, Matrix::IDENTITY, clip, stroke, aliased)
    }
    pub(in super::super) fn mask_with_dpi(
        &self,
        world: Matrix,
        dpi: Matrix,
        clip: [i32; 4],
        stroke: Option<(f32, Option<&StrokeStyle>)>,
        aliased: bool,
    ) -> Result<Rc<Mask>> {
        let (before, transform) = StrokeTransform::split(stroke.and_then(|(_, s)| s), world, dpi);
        let [a, b, c, d, _, _] = transform.0.map(f32::abs);
        // Upper bound on the spectral norm; round up to reuse meshes across nearby scales.
        let scale = (((a + b).max(c + d)) * ((a + c).max(b + d))).sqrt().max(1.);
        let tolerance = 0.25 / scale.log2().ceil().exp2();
        self.tessellate_at(tolerance, stroke, before)?
            .mask(transform, clip, aliased)
    }
}

/// A device mesh has one writer. Its triangle data becomes visible only
/// after a successful Close, even when the sink outlives the guest handle.
#[derive(Clone)]
pub struct DeviceMesh(Rc<MeshState>);
struct MeshState {
    device: Device,
    opened: Cell<bool>,
    triangles: OnceCell<Mesh>,
}
impl Device {
    pub fn create_mesh(&self) -> DeviceMesh {
        DeviceMesh(Rc::new(MeshState {
            device: self.clone(),
            opened: Cell::new(false),
            triangles: OnceCell::new(),
        }))
    }
}
impl DeviceMesh {
    pub(crate) fn device(&self) -> &Device {
        &self.0.device
    }

    pub fn open(&self) -> Result<TessellationSink> {
        if self.0.opened.replace(true) {
            return Err(Error::WRONG_STATE);
        }
        let mut sink = self.0.device.factory().create_tessellation_sink();
        sink.target = Some(self.clone());
        Ok(sink)
    }
    pub fn mesh(&self) -> Result<&Mesh> {
        self.0.triangles.get().ok_or(Error::WRONG_STATE)
    }
    pub(in super::super) fn validate(&self, device: &Device) -> Result<&Mesh> {
        device.validate(&self.0.device)?;
        self.mesh()
    }
}

pub struct TessellationSink {
    target: Option<DeviceMesh>,
    factory: Factory,
    data: Option<VertexBuffers<Point, u32>>,
    error: Option<Error>,
}
impl Factory {
    pub fn create_tessellation_sink(&self) -> TessellationSink {
        TessellationSink {
            target: None,
            factory: self.clone(),
            data: Some(VertexBuffers::new()),
            error: None,
        }
    }
}
impl TessellationSink {
    pub fn add_triangles(&mut self, triangles: &[[Point; 3]]) {
        self.extend(triangles.iter().copied());
    }
    pub(crate) fn extend(&mut self, triangles: impl ExactSizeIterator<Item = [Point; 3]>) {
        if self.error.is_some() {
            return;
        }
        let Some(data) = self.data.as_mut() else {
            self.error = Some(Error::WRONG_STATE);
            return;
        };
        let size = triangles.len().saturating_mul(3);
        if data.vertices.len().saturating_add(size) > u32::MAX as usize
            || data.vertices.try_reserve(size).is_err()
            || data.indices.try_reserve(size).is_err()
        {
            self.error = Some(Error::OUT_OF_MEMORY);
            return;
        }
        for tri in triangles {
            if !tri.iter().copied().all(finite) {
                self.error = Some(Error::INVALID_ARGUMENT);
                return;
            }
            let index = data.vertices.len() as u32;
            data.vertices.extend_from_slice(&tri);
            data.indices.extend([index, index + 1, index + 2]);
        }
    }
    pub fn close(&mut self) -> Result<Mesh> {
        let data = self.data.take().ok_or(Error::WRONG_STATE)?;
        if let Some(error) = self.error {
            return Err(error);
        }
        let mesh = Mesh::new(&self.factory, data)?;
        if let Some(target) = self.target.take() {
            target
                .0
                .triangles
                .set(mesh.clone())
                .map_err(|_| Error::WRONG_STATE)?;
        }
        Ok(mesh)
    }
}
