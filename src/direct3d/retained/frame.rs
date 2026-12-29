use super::*;

pub type Vec3 = [f32; 3];
pub type Frame = Object<FrameData>;
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bounds {
    pub min: Vec3,
    pub max: Vec3,
}
impl Bounds {
    pub(crate) fn extend(&mut self, p: Vec3) {
        for (i, x) in p.into_iter().enumerate() {
            self.min[i] = self.min[i].min(x);
            self.max[i] = self.max[i].max(x)
        }
    }
    pub(super) fn corners(self) -> [Vec3; 8] {
        std::array::from_fn(|i| {
            std::array::from_fn(|j| {
                if i & (1 << j) == 0 {
                    self.min[j]
                } else {
                    self.max[j]
                }
            })
        })
    }
    pub fn transformed(self, m: Matrix) -> Self {
        let points = self.corners().map(|p| point(p, m));
        let mut b = Self {
            min: points[0],
            max: points[0],
        };
        for p in points {
            b.extend(p)
        }
        b
    }
}
pub(super) fn point([x, y, z]: Vec3, m: Matrix) -> Vec3 {
    let [x, y, z, _] = transform([x, y, z, 1.], m);
    [x, y, z]
}
pub(super) fn direction([x, y, z]: Vec3, m: Matrix) -> Vec3 {
    let [x, y, z, _] = transform([x, y, z, 0.], m);
    [x, y, z]
}
pub(super) fn inverse(m: Matrix) -> Result<Matrix> {
    let inv = inverse_normal(m).ok_or(Error::BAD_VALUE)?;
    let mut result = IDENTITY;
    for (i, row) in inv.into_iter().enumerate() {
        for (j, v) in row.into_iter().enumerate() {
            result[j][i] = v
        }
        result[3][i] = -dot([m[3][0], m[3][1], m[3][2]], row);
    }
    Ok(result)
}
pub(super) fn cross(a: Vec3, b: Vec3) -> Vec3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
pub(super) fn sub(a: Vec3, b: Vec3) -> Vec3 {
    std::array::from_fn(|i| a[i] - b[i])
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Quaternion {
    pub s: f32,
    pub v: Vec3,
}
impl Quaternion {
    pub fn unit(self) -> Result<Self> {
        let len = (self.s * self.s + dot(self.v, self.v)).sqrt();
        if !len.is_finite() || len == 0. {
            return Err(Error::BAD_VALUE);
        }
        Ok(Self {
            s: self.s / len,
            v: self.v.map(|x| x / len),
        })
    }
    pub fn matrix(self) -> Result<Matrix> {
        let Self { s, v: [x, y, z] } = self.unit()?;
        Ok([
            [
                1. - 2. * (y * y + z * z),
                2. * (x * y + s * z),
                2. * (x * z - s * y),
                0.,
            ],
            [
                2. * (x * y - s * z),
                1. - 2. * (x * x + z * z),
                2. * (y * z + s * x),
                0.,
            ],
            [
                2. * (x * z + s * y),
                2. * (y * z - s * x),
                1. - 2. * (x * x + y * y),
                0.,
            ],
            IDENTITY[3],
        ])
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Combine {
    Replace,
    Before,
    After,
}

#[derive(Clone, Copy)]
pub(super) struct World {
    pub matrix: Matrix,
    pub revision: u64,
    parent: u64,
}
impl Default for World {
    fn default() -> Self {
        Self {
            matrix: IDENTITY,
            revision: 0,
            parent: 0,
        }
    }
}
#[derive(Clone)]
pub struct FrameData {
    parent: Weak<Entry<FrameData>>,
    children: Vec<Frame>,
    local: Matrix,
    world: World,
    axes: Option<[Vec3; 2]>,
    bounds: Option<Bounds>,
    pub(super) traversal: u32,
    pub(super) background: u32,
    pub(super) node: Node,
    pub(super) moves: Vec<Move>,
}
impl Default for FrameData {
    fn default() -> Self {
        Self {
            parent: Default::default(),
            children: vec![],
            local: IDENTITY,
            world: World::default(),
            axes: None,
            bounds: None,
            traversal: 3,
            background: 0xff000000,
            node: Node::default(),
            moves: vec![],
        }
    }
}
impl Factory {
    pub fn create_frame(&self, parent: Option<&Frame>) -> Result<Frame> {
        if let Some(p) = parent {
            self.owns(p)?;
        }
        let frame = self.object(Class::Frame, FrameData::default())?;
        if let Some(p) = parent {
            p.add_child(&frame)?;
        }
        Ok(frame)
    }
}
impl Frame {
    /// A new detached root shares its visuals, not parent links or child ownership.
    pub fn clone_frame(&self) -> Result<Self> {
        let mut data = self.data().clone();
        data.children.clear();
        data.moves.clear();
        data.parent = Weak::new();
        data.world = World::default();
        self.factory().object(Class::Frame, data)
    }
    pub fn parent(&self) -> Option<Self> {
        self.data().parent.upgrade().map(|p| Object(p, self.1))
    }
    pub fn children(&self) -> Vec<Self> {
        self.data().children.clone()
    }
    pub fn add_child(&self, child: &Self) -> Result<()> {
        self.factory().owns(child)?;
        let mut ancestor = Some(self.clone());
        while let Some(node) = ancestor {
            if *child == node {
                return Err(Error::BAD_OBJECT);
            }
            ancestor = node.parent();
        }
        let old = child.parent();
        if old.as_ref() == Some(self) {
            return Ok(());
        }
        self.reserve_children(1)?;
        if let Some(p) = old {
            p.remove_child(child)?;
        }
        self.attach_new(child);
        Ok(())
    }
    pub(super) fn reserve_children(&self, count: usize) -> Result<()> {
        Ok(self.edit().children.try_reserve(count)?)
    }
    pub(super) fn attach_new(&self, child: &Self) {
        debug_assert!(child.parent().is_none());
        self.edit().children.push(child.clone());
        child.edit().parent = Rc::downgrade(&self.0);
        self.touch();
        child.touch();
    }
    pub fn remove_child(&self, child: &Self) -> Result<()> {
        self.factory().owns(child)?;
        let mut data = self.edit();
        let i = data
            .children
            .iter()
            .position(|c| c == child)
            .ok_or(Error::NOT_FOUND)?;
        data.children.remove(i);
        child.edit().parent = Weak::new();
        self.touch();
        child.touch();
        Ok(())
    }
    pub fn local_matrix(&self) -> Matrix {
        self.data().local
    }
    pub fn set_transform(&self, m: Matrix, op: Combine) -> Result<()> {
        let mut d = self.edit();
        let m = match op {
            Combine::Replace => m,
            Combine::Before => multiply(m, d.local),
            Combine::After => multiply(d.local, m),
        };
        if !m.iter().flatten().all(|v| v.is_finite()) || m.map(|r| r[3]) != [0., 0., 0., 1.] {
            return Err(Error::BAD_VALUE);
        }
        if d.local != m {
            d.local = m;
            d.world.revision = 0;
            self.touch()
        }
        Ok(())
    }
    pub fn set_position(&self, p: Vec3) -> Result<()> {
        let mut m = self.local_matrix();
        m[3][..3].copy_from_slice(&p);
        self.set_transform(m, Combine::Replace)
    }
    pub fn set_orientation(&self, q: Quaternion) -> Result<()> {
        let mut m = q.matrix()?;
        m[3] = self.local_matrix()[3];
        self.set_transform(m, Combine::Replace)
    }
    pub fn set_axes(&self, axes: Option<[Vec3; 2]>) -> Result<()> {
        if let Some([a, b]) = axes {
            let c = cross(a, b);
            if !c.into_iter().all(f32::is_finite) || dot(c, c) == 0. {
                return Err(Error::BAD_VALUE);
            }
        }
        self.edit().axes = axes.map(|a| a.map(normalize));
        self.touch();
        Ok(())
    }
    pub fn axes(&self) -> [Vec3; 2] {
        let mut current = Some(self.clone());
        while let Some(node) = current {
            if let Some(axes) = node.data().axes {
                return axes;
            }
            current = node.parent()
        }
        [[0., 0., 1.], [0., 1., 0.]]
    }
    pub(super) fn resolve_world(&self, parent: World) -> World {
        let mut d = self.edit();
        if d.world.revision == 0 || d.world.parent != parent.revision {
            d.world = World {
                matrix: multiply(d.local, parent.matrix),
                parent: parent.revision,
                revision: self.0.meta.session.revision(),
            };
        }
        d.world
    }
    pub(super) fn world(&self) -> World {
        let mut path = Vec::new();
        let mut current = Some(self.clone());
        while let Some(node) = current {
            current = node.parent();
            path.push(node)
        }
        path.into_iter()
            .rev()
            .fold(World::default(), |parent, f| f.resolve_world(parent))
    }
    pub fn world_matrix(&self) -> Matrix {
        self.world().matrix
    }
    pub fn transform(&self, p: Vec3) -> Vec3 {
        point(p, self.world_matrix())
    }
    pub fn inverse_transform(&self, p: Vec3) -> Result<Vec3> {
        Ok(point(p, inverse(self.world_matrix())?))
    }
    pub fn transform_vectors(&self, vectors: &mut [Vec3], reverse: bool) -> Result<()> {
        let mut m = self.world_matrix();
        if reverse {
            m = inverse(m)?;
        }
        for v in vectors {
            *v = point(*v, m)
        }
        Ok(())
    }
    pub fn set_box(&self, b: Option<Bounds>) -> Result<()> {
        if b.is_some_and(|b| {
            (0..3).any(|i| !b.min[i].is_finite() || !b.max[i].is_finite() || b.min[i] > b.max[i])
        }) {
            return Err(Error::BAD_VALUE);
        }
        self.edit().bounds = b;
        self.touch();
        Ok(())
    }
    pub fn explicit_box(&self) -> Result<Bounds> {
        self.data().bounds.ok_or(Error::BOX_NOT_SET)
    }
    pub fn set_traversal(&self, flags: u32) -> Result<()> {
        if flags & !3 != 0 {
            return Err(Error::BAD_VALUE);
        }
        self.edit().traversal = flags;
        self.touch();
        Ok(())
    }
    pub fn traversal(&self) -> u32 {
        self.data().traversal
    }
    pub fn set_background(&self, color: u32) {
        self.edit().background = color;
        self.touch()
    }
    pub fn background(&self) -> u32 {
        self.data().background
    }
}
impl FrameData {
    pub(super) fn world_revision(&self) -> u64 {
        self.world.revision
    }
}
