use super::*;
use crate::direct3d::{Light as LightValue, Material as MaterialValue};
use std::ops::Range;

pub type Material = Object<MaterialValue>;
pub type Light = Object<LightData>;
pub struct LightData {
    value: LightValue,
    pub(super) ambient_only: bool,
}
pub type Mesh = Object<MeshData>;
pub type Face = Object<FaceData>;
pub type Wrap = Object<Mapping>;
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WrapKind {
    Flat,
    Cylinder,
    Sphere,
    Chrome,
    Sheet,
    Box,
}
#[derive(Clone, Copy, Debug)]
pub struct Mapping {
    pub kind: WrapKind,
    pub origin: Vec3,
    pub right: Vec3,
    pub up: Vec3,
    pub offset: [f32; 2],
    pub scale: [f32; 2],
}
impl Mapping {
    fn uv(self, p: Vec3, n: Vec3) -> [f32; 2] {
        let v = sub(p, self.origin);
        let x = dot(v, self.right);
        let y = dot(v, self.up);
        let z = dot(v, cross(self.right, self.up));
        let u = 0.5 + x.atan2(z) / std::f32::consts::TAU;
        let coords = match self.kind {
            WrapKind::Flat | WrapKind::Sheet => [x, y],
            WrapKind::Cylinder => [u, y],
            WrapKind::Sphere => [u, 0.5 - y.atan2(x.hypot(z)) / std::f32::consts::PI],
            WrapKind::Chrome => [0.5 + dot(n, self.right) * 0.5, 0.5 - dot(n, self.up) * 0.5],
            WrapKind::Box if n[0].abs() > n[2].abs().max(n[1].abs()) => [z, y],
            WrapKind::Box if n[1].abs() > n[2].abs() => [x, z],
            WrapKind::Box => [x, y],
        };
        std::array::from_fn(|i| self.offset[i] + self.scale[i] * coords[i])
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Corner {
    pub vertex: usize,
    pub normal: Option<Vec3>,
    pub uv: [f32; 2],
}
impl Corner {
    pub fn new(vertex: usize) -> Self {
        Self {
            vertex,
            normal: None,
            uv: [0.; 2],
        }
    }
}
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct Appearance {
    pub material: Option<Material>,
    pub texture: Option<Texture>,
}
impl Appearance {
    pub(super) fn validate(&self, f: &Factory) -> Result<()> {
        if let Some(m) = &self.material {
            f.owns(m)?
        }
        if let Some(t) = &self.texture {
            f.owns(t)?
        }
        Ok(())
    }
    pub(super) fn inherit(&self, parent: &Self) -> Self {
        Self {
            material: self.material.clone().or_else(|| parent.material.clone()),
            texture: self.texture.clone().or_else(|| parent.texture.clone()),
        }
    }
}
#[derive(Clone)]
pub struct FaceData {
    pub(super) corners: Vec<Corner>,
    pub(super) appearance: Appearance,
    pub(super) shape: Polygon,
    owner: Weak<Entry<MeshData>>,
}
#[derive(Default, Clone)]
pub(super) struct Polygon {
    pub normal: Vec3,
    pub triangles: Vec<[usize; 3]>,
}
impl Polygon {
    fn build(corners: &[Corner], position: impl Fn(usize) -> Option<Vec3>) -> Result<Self> {
        let n = corners.len();
        if n < 3 {
            return Err(Error::BAD_VALUE);
        }
        let mut points = Vec::new();
        points.try_reserve(n)?;
        for c in corners {
            if !c
                .uv
                .into_iter()
                .chain(c.normal.into_iter().flatten())
                .all(f32::is_finite)
            {
                return Err(Error::BAD_VALUE);
            }
            points.push(position(c.vertex).ok_or(Error::BAD_VALUE)?);
        }
        let signed = |a, b, c| cross(sub(points[b], points[a]), sub(points[c], points[a]));
        let mut area = [0.; 3];
        for i in 2..n {
            let v = signed(0, i - 1, i);
            for j in 0..3 {
                area[j] += v[j]
            }
        }
        let axis = (0..3)
            .max_by(|&i, &j| area[i].abs().total_cmp(&area[j].abs()))
            .unwrap();
        if area[axis] == 0. || !dot(area, area).is_finite() {
            return Err(Error::BAD_VALUE);
        }
        let mut triangles = Vec::new();
        triangles.try_reserve(n - 2)?;
        if n == 3 {
            triangles.push([0, 1, 2])
        } else {
            let side = |i, j, k| signed(i, j, k)[axis] * area[axis].signum();
            for i in 0..n {
                let j = (i + 1) % n;
                for k in i + 1..n {
                    if points[i] == points[k] {
                        return Err(Error::BAD_VALUE);
                    }
                    let l = (k + 1) % n;
                    if k != j
                        && l != i
                        && side(i, j, k) * side(i, j, l) < 0.
                        && side(k, l, i) * side(k, l, j) < 0.
                    {
                        return Err(Error::BAD_VALUE);
                    }
                }
            }
            let mut ring: Vec<usize> = (0..n).collect();
            while ring.len() > 3 {
                let len = ring.len();
                let mut ear = None;
                for i in 0..len {
                    let (a, b, c) = (ring[(i + len - 1) % len], ring[i], ring[(i + 1) % len]);
                    if side(a, b, c) > 0.
                        && !ring.iter().any(|&p| {
                            p != a
                                && p != b
                                && p != c
                                && side(a, b, p) >= 0.
                                && side(b, c, p) >= 0.
                                && side(c, a, p) >= 0.
                        })
                    {
                        triangles.push([a, b, c]);
                        ear = Some(i);
                        break;
                    }
                }
                ring.remove(ear.ok_or(Error::BAD_VALUE)?);
            }
            if side(ring[0], ring[1], ring[2]) <= 0. {
                return Err(Error::BAD_VALUE);
            }
            triangles.push([ring[0], ring[1], ring[2]]);
        }
        Ok(Self {
            normal: normalize(area),
            triangles,
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Changes {
    pub vertices: Option<Range<usize>>,
    pub faces: Option<Range<usize>>,
}
fn merge(dst: &mut Option<Range<usize>>, range: Range<usize>) {
    if range.is_empty() {
        return;
    }
    if let Some(old) = dst {
        old.start = old.start.min(range.start);
        old.end = old.end.max(range.end)
    } else {
        *dst = Some(range)
    }
}
#[derive(Default)]
pub struct MeshData {
    pub(super) positions: Vec<Vec3>,
    pub(super) quality: Option<u32>,
    pub(super) faces: Vec<Face>,
    incident: Vec<Vec<usize>>,
    bounds: Option<Bounds>,
    changes: Changes,
    pub(super) revision: u64,
    pub(super) snapshot: Snapshot,
    pub(super) dirty: bool,
    children: Vec<Mesh>,
    pub(super) traversal: u32,
}
impl Factory {
    pub fn create_material(&self, value: MaterialValue) -> Result<Material> {
        value.validate().map_err(|_| Error::BAD_VALUE)?;
        self.object(Class::Material, value)
    }
    pub fn create_light(&self, value: LightValue) -> Result<Light> {
        value.validate().map_err(|_| Error::BAD_VALUE)?;
        self.object(
            Class::Light,
            LightData {
                value,
                ambient_only: false,
            },
        )
    }
    pub fn create_wrap(&self, mut m: Mapping) -> Result<Wrap> {
        let n = cross(m.right, m.up);
        if !m
            .origin
            .into_iter()
            .chain(m.offset)
            .chain(m.scale)
            .chain(n)
            .all(f32::is_finite)
            || dot(n, n) == 0.
        {
            return Err(Error::BAD_VALUE);
        }
        m.right = normalize(m.right);
        m.up = normalize(cross(n, m.right));
        self.object(Class::Wrap, m)
    }
    pub fn create_mesh_builder(&self) -> Result<Mesh> {
        self.object(
            Class::MeshBuilder,
            MeshData {
                traversal: 3,
                ..Default::default()
            },
        )
    }
    pub fn create_mesh(&self) -> Result<Mesh> {
        self.object(
            Class::Mesh,
            MeshData {
                traversal: 3,
                ..Default::default()
            },
        )
    }
    pub fn create_face(&self, corners: &[Corner], appearance: Appearance) -> Result<Face> {
        appearance.validate(self)?;
        if corners.len() < 3 {
            return Err(Error::BAD_VALUE);
        }
        self.object(
            Class::Face,
            FaceData {
                corners: corners.to_vec(),
                appearance,
                shape: Default::default(),
                owner: Weak::new(),
            },
        )
    }
}
impl Material {
    pub fn material(&self) -> MaterialValue {
        *self.data()
    }
    pub fn set_material(&self, value: MaterialValue) -> Result<()> {
        value.validate().map_err(|_| Error::BAD_VALUE)?;
        *self.edit() = value;
        self.touch();
        Ok(())
    }
}
impl Light {
    pub fn light(&self) -> LightValue {
        self.data().value
    }
    pub fn set_light(&self, value: LightValue) -> Result<()> {
        self.set_source(value, false)
    }
    pub(super) fn set_source(&self, value: LightValue, ambient_only: bool) -> Result<()> {
        value.validate().map_err(|_| Error::BAD_VALUE)?;
        *self.edit() = LightData {
            value,
            ambient_only,
        };
        self.touch();
        Ok(())
    }
}
impl Face {
    pub fn corners(&self) -> Vec<Corner> {
        self.data().corners.clone()
    }
    pub fn appearance(&self) -> Appearance {
        self.data().appearance.clone()
    }
    pub fn set_appearance(&self, value: Appearance) -> Result<()> {
        value.validate(&self.factory())?;
        let old = std::mem::replace(&mut self.edit().appearance, value);
        if let Some(owner) = self.data().owner.upgrade() {
            let mut d = owner.value.borrow_mut();
            d.snapshot = Default::default();
            d.dirty = true;
        }
        self.touch();
        drop(old);
        Ok(())
    }
    pub fn triangles(&self) -> Vec<[usize; 3]> {
        let d = self.data();
        d.shape
            .triangles
            .iter()
            .map(|t| t.map(|i| d.corners[i].vertex))
            .collect()
    }
}
impl Mesh {
    pub fn set_traversal(&self, flags: u32) -> Result<()> {
        if flags & !3 != 0 {
            return Err(Error::BAD_VALUE);
        }
        self.edit().traversal = flags;
        self.touch();
        Ok(())
    }
    pub fn faces(&self) -> Vec<Face> {
        self.data().faces.clone()
    }
    pub fn face(&self, index: usize) -> Result<Face> {
        self.data()
            .faces
            .get(index)
            .cloned()
            .ok_or(Error::NOT_FOUND)
    }
    pub fn vertices(&self) -> Vec<Vec3> {
        self.data().positions.clone()
    }
    pub fn vertex_count(&self) -> usize {
        self.data().positions.len()
    }
    pub fn face_count(&self) -> usize {
        self.data().faces.len()
    }
    pub fn changes(&self) -> Changes {
        self.data().changes.clone()
    }
    pub fn take_changes(&self) -> Changes {
        std::mem::take(&mut self.edit().changes)
    }
    fn changed(&self, d: &mut MeshData) {
        d.revision = self.0.meta.session.revision();
        d.dirty = true;
        self.touch()
    }
    pub fn bounds(&self) -> Option<Bounds> {
        let mut d = self.edit();
        if d.bounds.is_none() {
            let p = *d.positions.first()?;
            let mut b = Bounds { min: p, max: p };
            for &p in &d.positions {
                b.extend(p)
            }
            d.bounds = Some(b);
        }
        d.bounds
    }
    pub fn add_vertices(&self, points: &[Vec3]) -> Result<usize> {
        let start = self.vertex_count();
        self.set_vertices(start, points)?;
        Ok(start)
    }
    // A batch owns a separate vertex range. Prepare its topology before
    // publishing any face handles. Only infallible moves follow publication.
    pub(super) fn append_batch(
        &self,
        batch: Mesh,
        publish: impl FnOnce(&[Face]) -> Result<()>,
    ) -> Result<()> {
        self.factory().owns(&batch)?;
        if self == &batch {
            return Err(Error::BAD_OBJECT);
        }
        let mut d = self.edit();
        let mut new = batch.edit();
        let v = d.positions.len();
        let f = d.faces.len();
        let end = v.checked_add(new.positions.len()).ok_or(Error::BAD_VALUE)?;
        let last = f.checked_add(new.faces.len()).ok_or(Error::BAD_VALUE)?;
        if end > u32::MAX as usize || last > u32::MAX as usize {
            return Err(Error::BAD_VALUE);
        }
        d.positions.try_reserve(new.positions.len())?;
        d.incident.try_reserve(new.incident.len())?;
        d.faces.try_reserve(new.faces.len())?;
        publish(&new.faces)?;
        for index in new.incident.iter_mut().flatten() {
            *index += f;
        }
        for face in &new.faces {
            let mut b = face.edit();
            b.owner = Rc::downgrade(&self.0);
            for c in &mut b.corners {
                c.vertex += v;
            }
        }
        d.positions.append(&mut new.positions);
        d.incident.append(&mut new.incident);
        d.faces.append(&mut new.faces);
        d.bounds = None;
        d.invalidate(f);
        merge(&mut d.changes.vertices, v..end);
        merge(&mut d.changes.faces, f..last);
        self.changed(&mut d);
        Ok(())
    }

    pub(super) fn set_uv(&self, index: usize, uv: [f32; 2]) -> Result<()> {
        if !uv.into_iter().all(f32::is_finite) {
            return Err(Error::BAD_VALUE);
        }
        let mut d = self.edit();
        let faces = d.incident.get(index).ok_or(Error::BAD_VALUE)?.clone();
        for fi in faces {
            let face = &d.faces[fi];
            for c in &mut face.edit().corners {
                if c.vertex == index {
                    c.uv = uv;
                }
            }
            face.touch();
            d.invalidate(fi);
        }
        merge(&mut d.changes.vertices, index..index + 1);
        self.changed(&mut d);
        Ok(())
    }
    pub fn set_vertices_strided(
        &self,
        start: usize,
        count: usize,
        stride: usize,
        bytes: &[u8],
    ) -> Result<()> {
        if count == 0 {
            return Ok(());
        }
        if stride < 12
            || (count - 1)
                .checked_mul(stride)
                .and_then(|n| n.checked_add(12))
                .is_none_or(|n| n > bytes.len())
        {
            return Err(Error::BAD_VALUE);
        }
        let mut points = Vec::new();
        points.try_reserve(count)?;
        for record in bytes.chunks(stride).take(count) {
            points.push(std::array::from_fn(|i| {
                f32::from_le_bytes(record[i * 4..i * 4 + 4].try_into().unwrap())
            }))
        }
        self.set_vertices(start, &points)
    }
    pub fn set_vertices(&self, start: usize, points: &[Vec3]) -> Result<()> {
        let mut d = self.edit();
        let n = d.positions.len();
        if start > n || !points.iter().flatten().all(|v| v.is_finite()) {
            return Err(Error::BAD_VALUE);
        }
        if points.is_empty() {
            return Ok(());
        }
        let end = start.checked_add(points.len()).ok_or(Error::BAD_VALUE)?;
        let mut affected: Vec<_> = d.incident[start..end.min(n)]
            .iter()
            .flatten()
            .copied()
            .collect();
        affected.sort_unstable();
        affected.dedup();
        let mut shapes = Vec::new();
        shapes.try_reserve(affected.len())?;
        for &idx in &affected {
            shapes.push(Polygon::build(&d.faces[idx].data().corners, |i| {
                if (start..end).contains(&i) {
                    Some(points[i - start])
                } else {
                    d.positions.get(i).copied()
                }
            })?);
        }
        if end > n {
            d.positions.try_reserve(end - n)?;
            d.incident.try_reserve(end - n)?;
            d.incident.resize_with(end, Vec::new);
            d.positions.resize(end, [0.; 3]);
        }
        d.positions[start..end].copy_from_slice(points);
        for (i, shape) in affected.into_iter().zip(shapes) {
            let face = &d.faces[i];
            if face.data().shape.triangles != shape.triangles {
                merge(&mut d.changes.faces, i..i + 1)
            }
            d.faces[i].edit().shape = shape;
            d.invalidate(i);
        }
        merge(&mut d.changes.vertices, start..end);
        d.bounds = None;
        self.changed(&mut d);
        Ok(())
    }
    pub fn truncate_vertices(&self, len: usize) -> Result<()> {
        let mut d = self.edit();
        let n = d.positions.len();
        if len > n {
            return Err(Error::BAD_VALUE);
        }
        if d.incident[len..].iter().any(|v| !v.is_empty()) {
            return Err(Error::ELEMENT_IN_USE);
        }
        d.positions.truncate(len);
        d.incident.truncate(len);
        d.bounds = None;
        merge(&mut d.changes.vertices, len..n);
        self.changed(&mut d);
        Ok(())
    }
    pub fn add_face(&self, corners: &[Corner], appearance: Appearance) -> Result<Face> {
        let face = self.factory().create_face(corners, appearance)?;
        self.attach_face(&face)?;
        Ok(face)
    }
    pub fn attach_face(&self, face: &Face) -> Result<()> {
        self.factory().owns(face)?;
        let mut f = face.edit();
        if f.owner.upgrade().is_some() {
            return Err(Error::FACE_USED);
        }
        let mut d = self.edit();
        let shape = Polygon::build(&f.corners, |i| d.positions.get(i).copied())?;
        d.faces.try_reserve(1)?;
        for c in &f.corners {
            d.incident[c.vertex].try_reserve(1)?;
        }
        let index = d.faces.len();
        for c in &f.corners {
            d.incident[c.vertex].push(index);
        }
        f.owner = Rc::downgrade(&self.0);
        f.shape = shape;
        d.faces.push(face.clone());
        d.invalidate(index);
        merge(&mut d.changes.faces, index..index + 1);
        self.changed(&mut d);
        Ok(())
    }
    pub fn remove_face(&self, index: usize) -> Result<Face> {
        let mut d = self.edit();
        let n = d.faces.len();
        if index >= n {
            return Err(Error::NOT_FOUND);
        }
        let f = d.faces.remove(index);
        Rc::make_mut(&mut d.snapshot).truncate(index / CHUNK);
        f.edit().owner = Weak::new();
        for c in &f.data().corners {
            d.incident[c.vertex].retain(|&i| i != index)
        }
        for i in index..n - 1 {
            let face = d.faces[i].clone();
            for c in &face.data().corners {
                if let Some(k) = d.incident[c.vertex].iter_mut().find(|j| **j == i + 1) {
                    *k = i
                }
            }
        }
        merge(&mut d.changes.faces, index..n);
        self.changed(&mut d);
        Ok(f)
    }
    pub fn generate_normals(&self, crease: f32, flags: u32) -> Result<()> {
        if flags & !3 != 0 || !(0. ..=std::f32::consts::PI).contains(&crease) {
            return Err(Error::BAD_VALUE);
        }
        let mut d = self.edit();
        let normals: Vec<_> = d.faces.iter().map(|f| f.data().shape.normal).collect();
        let threshold = if flags & 2 == 0 { -1. } else { crease.cos() };
        let mut merged = BTreeMap::<[u32; 3], Vec<usize>>::new();
        if flags & 1 != 0 {
            for (i, v) in d.positions.iter().enumerate() {
                merged
                    .entry(v.map(f32::to_bits))
                    .or_default()
                    .extend_from_slice(&d.incident[i]);
            }
        }
        for (i, face) in d.faces.iter().enumerate() {
            for corner in &mut face.edit().corners {
                let incident = if flags & 1 == 0 {
                    &d.incident[corner.vertex]
                } else {
                    &merged[&d.positions[corner.vertex].map(f32::to_bits)]
                };
                let mut n = [0.; 3];
                for &j in incident {
                    if i == j || dot(normals[i], normals[j]) >= threshold {
                        for (k, v) in n.iter_mut().enumerate() {
                            *v += normals[j][k]
                        }
                    }
                }
                corner.normal = Some(normalize(n));
            }
            face.touch()
        }
        let n = d.positions.len();
        d.snapshot = Default::default();
        merge(&mut d.changes.vertices, 0..n);
        self.changed(&mut d);
        Ok(())
    }
    pub fn apply_wrap(&self, wrap: &Wrap) -> Result<()> {
        self.factory().owns(wrap)?;
        let mut d = self.edit();
        for face in &d.faces {
            let mut f = face.edit();
            let normal = f.shape.normal;
            for c in &mut f.corners {
                c.uv = wrap
                    .data()
                    .uv(d.positions[c.vertex], c.normal.unwrap_or(normal))
            }
            face.touch()
        }
        let n = d.positions.len();
        d.snapshot = Default::default();
        merge(&mut d.changes.vertices, 0..n);
        self.changed(&mut d);
        Ok(())
    }
    pub fn create_mesh(&self) -> Result<Mesh> {
        let mesh = self.factory().create_mesh()?;
        let d = self.data();
        mesh.edit().quality = d.quality;
        mesh.add_vertices(&d.positions)?;
        for f in &d.faces {
            mesh.add_face(&f.data().corners, f.appearance())?;
        }
        for child in &d.children {
            mesh.add_submesh(&child.create_mesh()?)?
        }
        Ok(mesh)
    }
    pub fn submeshes(&self) -> Vec<Mesh> {
        self.data().children.clone()
    }
    pub fn add_submesh(&self, other: &Mesh) -> Result<()> {
        self.factory().owns(other)?;
        let mut stack = vec![other.clone()];
        while let Some(m) = stack.pop() {
            if m == *self {
                return Err(Error::BAD_OBJECT);
            }
            stack.extend(m.submeshes())
        }
        let mut d = self.edit();
        if d.children.contains(other) {
            return Err(Error::ELEMENT_IN_USE);
        }
        d.children.try_reserve(1)?;
        d.children.push(other.clone());
        self.touch();
        Ok(())
    }
    pub fn remove_submesh(&self, other: &Mesh) -> Result<()> {
        self.factory().owns(other)?;
        let mut d = self.edit();
        let i = d
            .children
            .iter()
            .position(|v| v == other)
            .ok_or(Error::NOT_FOUND)?;
        d.children.remove(i);
        self.touch();
        Ok(())
    }
}

impl Mesh {
    /// Validate a complete native split before changing any held face. The
    /// caller has already appended the new point and retains the inverse fan.
    pub(super) fn update_fan(
        &self,
        vertex: usize,
        position: Vec3,
        edits: &[(usize, [Corner; 2])],
        reverse: bool,
    ) -> Result<()> {
        let mut d = self.edit();
        let mut changed = Vec::new();
        changed.try_reserve(edits.len())?;
        for &(index, pair) in edits {
            let [old, new] = if reverse { [pair[1], pair[0]] } else { pair };
            let mut corners = d.faces.get(index).ok_or(Error::BAD_PM_DATA)?.corners();
            let c = corners
                .iter_mut()
                .find(|v| **v == old)
                .ok_or(Error::BAD_PM_DATA)?;
            *c = new;
            let shape = Polygon::build(&corners, |v| {
                if v == vertex {
                    Some(position)
                } else {
                    d.positions.get(v).copied()
                }
            })?;
            changed.push((index, corners, shape, old.vertex, new.vertex));
        }
        // Only the two endpoints can gain incident faces.
        let last = d.positions.len() - 1;
        d.incident[if reverse { vertex } else { last }].try_reserve(edits.len())?;
        d.positions[vertex] = position;
        d.bounds = None;
        merge(&mut d.changes.vertices, vertex..vertex + 1);
        for (index, corners, shape, from, to) in changed {
            if from != to {
                d.incident[from].retain(|&f| f != index);
                d.incident[to].push(index);
            }
            let face = &d.faces[index];
            let mut data = face.edit();
            data.corners = corners;
            data.shape = shape;
            face.touch();
            drop(data);
            d.invalidate(index);
            merge(&mut d.changes.faces, index..index + 1);
        }
        self.changed(&mut d);
        Ok(())
    }

    /// Rewire the incident fan in a vertex split without changing held face identities.
    pub(super) fn redirect(&self, indices: &[usize], from: usize, to: usize) -> Result<()> {
        let mut d = self.edit();
        if from >= d.positions.len() || to >= d.positions.len() {
            return Err(Error::BAD_PM_DATA);
        }
        let mut changed = vec![];
        changed.try_reserve(indices.len())?;
        for &i in indices {
            let mut corners = d.faces.get(i).ok_or(Error::BAD_PM_DATA)?.corners();
            let c = corners
                .iter_mut()
                .find(|c| c.vertex == from)
                .ok_or(Error::BAD_PM_DATA)?;
            c.vertex = to;
            let shape = Polygon::build(&corners, |i| d.positions.get(i).copied())?;
            changed.push((i, corners, shape))
        }
        d.incident[to].try_reserve(indices.len())?;
        for (i, corners, shape) in changed {
            d.incident[from].retain(|&k| k != i);
            d.incident[to].push(i);
            let face = &d.faces[i];
            let mut f = face.edit();
            f.corners = corners;
            f.shape = shape;
            face.touch();
            drop(f);
            d.invalidate(i);
            merge(&mut d.changes.faces, i..i + 1)
        }
        self.changed(&mut d);
        Ok(())
    }
}
