use super::*;
use crate::direct3d::{Light as LightValue, LightType, Material as MaterialValue};
pub type Shadow = Object<ShadowData>;
pub type UserVisual = Object<UserCallback>;
pub type ClippedVisual = Object<ClipData>;
pub type UserCallback = Rc<dyn Fn(VisualReason, &Frame, &Viewport) -> Result<bool>>;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VisualReason {
    CanSee,
    Render,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Visual {
    Progressive(ProgressiveMesh),
    Mesh(Mesh),
    Shadow(Shadow),
    Clipped(ClippedVisual),
    User(UserVisual),
}
#[derive(Clone)]
pub struct ShadowData {
    pub(super) mesh: Mesh,
    pub(super) light: Light,
    pub(super) plane: [f32; 4],
    pub(super) color: [f32; 4],
    pub(super) local_anchor: Option<Vec3>,
}
pub struct ClipData {
    mesh: Mesh,
    planes: BTreeMap<u32, [f32; 4]>,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fog {
    pub mode: u32,
    pub method: u32,
    pub color: u32,
    pub start: f32,
    pub end: f32,
    pub density: f32,
}
#[derive(Clone, Default)]
pub(super) struct Node {
    visuals: Vec<Visual>,
    lights: Vec<Light>,
    appearance: Appearance,
    override_material: bool,
    fog: Option<Fog>,
}
pub(super) fn plane([x, y, z, d]: [f32; 4]) -> Result<[f32; 4]> {
    let len = dot([x, y, z], [x, y, z]).sqrt();
    if len == 0. || !len.is_finite() || !(d / len).is_finite() {
        return Err(Error::BAD_VALUE);
    }
    Ok([x, y, z, d].map(|v| v / len))
}
fn light_at(light: &Light, m: Matrix) -> LightValue {
    let mut l = light.light();
    l.position = point(l.position, m);
    l.direction = normalize(direction(l.direction, m));
    l
}
impl Factory {
    pub fn create_shadow(&self, mesh: &Mesh, light: &Light, p: [f32; 4]) -> Result<Shadow> {
        self.owns(mesh)?;
        self.owns(light)?;
        self.object(
            Class::Shadow,
            ShadowData {
                mesh: mesh.clone(),
                light: light.clone(),
                plane: plane(p)?,
                color: [0., 0., 0., 0.5],
                local_anchor: None,
            },
        )
    }
    pub fn create_clipped_visual(&self, mesh: &Mesh) -> Result<ClippedVisual> {
        self.owns(mesh)?;
        self.object(
            Class::ClippedVisual,
            ClipData {
                mesh: mesh.clone(),
                planes: Default::default(),
            },
        )
    }
    pub fn create_user_visual(
        &self,
        callback: impl Fn(VisualReason, &Frame, &Viewport) -> Result<bool> + 'static,
    ) -> Result<UserVisual> {
        self.object(Class::UserVisual, Rc::new(callback) as UserCallback)
    }
}
impl Shadow {
    pub fn set_shadow(
        &self,
        mesh: &Mesh,
        light: &Light,
        p: [f32; 4],
        color: [f32; 4],
    ) -> Result<()> {
        self.factory().owns(mesh)?;
        self.factory().owns(light)?;
        if !color.into_iter().all(f32::is_finite) {
            return Err(Error::BAD_VALUE);
        }
        let old = self.0.value.replace(ShadowData {
            mesh: mesh.clone(),
            light: light.clone(),
            plane: plane(p)?,
            local_anchor: None,
            color,
        });
        self.touch();
        drop(old);
        Ok(())
    }
}
impl ClippedVisual {
    pub fn add_plane(&self, p: [f32; 4]) -> Result<u32> {
        self.add_plane_with(p, |_| Ok(()))
    }
    pub(super) fn add_plane_with(
        &self,
        p: [f32; 4],
        publish: impl FnOnce(u32) -> Result<()>,
    ) -> Result<u32> {
        if self.data().planes.len() >= 6 {
            return Err(Error::BAD_VALUE);
        }
        let id = token()?;
        let p = plane(p)?;
        publish(id)?;
        self.edit().planes.insert(id, p);
        self.touch();
        Ok(id)
    }
    pub fn replace_plane(&self, id: u32, p: [f32; 4]) -> Result<()> {
        let p = plane(p)?;
        *self.edit().planes.get_mut(&id).ok_or(Error::NOT_FOUND)? = p;
        self.touch();
        Ok(())
    }
    pub fn remove_plane(&self, id: u32) -> Result<()> {
        self.edit().planes.remove(&id).ok_or(Error::NOT_FOUND)?;
        self.touch();
        Ok(())
    }
    pub fn planes(&self) -> BTreeMap<u32, [f32; 4]> {
        self.data().planes.clone()
    }
}
impl Frame {
    pub fn add_visual(&self, v: Visual) -> Result<()> {
        let f = self.factory();
        match &v {
            Visual::Mesh(m) => f.owns(m)?,
            Visual::Progressive(m) => f.owns(m)?,
            Visual::Shadow(s) => f.owns(s)?,
            Visual::User(u) => f.owns(u)?,
            Visual::Clipped(c) => f.owns(c)?,
        }
        let mut d = self.edit();
        if d.node.visuals.contains(&v) {
            return Err(Error::ELEMENT_IN_USE);
        }
        d.node.visuals.try_reserve(1)?;
        d.node.visuals.push(v);
        self.touch();
        Ok(())
    }
    pub fn remove_visual(&self, v: &Visual) -> Result<()> {
        let mut d = self.edit();
        let i = d
            .node
            .visuals
            .iter()
            .position(|x| x == v)
            .ok_or(Error::NOT_FOUND)?;
        d.node.visuals.remove(i);
        self.touch();
        Ok(())
    }
    pub fn visuals(&self) -> Vec<Visual> {
        self.data().node.visuals.clone()
    }
    pub fn lights(&self) -> Vec<Light> {
        self.data().node.lights.clone()
    }
    pub fn add_light(&self, l: &Light) -> Result<()> {
        self.factory().owns(l)?;
        let mut d = self.edit();
        if d.node.lights.contains(l) {
            return Err(Error::ELEMENT_IN_USE);
        }
        d.node.lights.try_reserve(1)?;
        d.node.lights.push(l.clone());
        self.touch();
        Ok(())
    }
    pub fn remove_light(&self, l: &Light) -> Result<()> {
        let mut d = self.edit();
        let i = d
            .node
            .lights
            .iter()
            .position(|x| x == l)
            .ok_or(Error::NOT_FOUND)?;
        d.node.lights.remove(i);
        self.touch();
        Ok(())
    }
    pub fn set_appearance(&self, value: Appearance, override_material: bool) -> Result<()> {
        value.validate(&self.factory())?;
        let mut d = self.edit();
        d.node.override_material = override_material;
        let old = std::mem::replace(&mut d.node.appearance, value);
        self.touch();
        drop(d);
        drop(old);
        Ok(())
    }
    pub fn set_fog(&self, fog: Option<Fog>) -> Result<()> {
        if fog.is_some_and(|f| {
            f.mode > 2
                || !matches!(f.method, 1 | 2 | 4)
                || f.density < 0.
                || ![f.start, f.end, f.density].into_iter().all(f32::is_finite)
        }) {
            return Err(Error::BAD_VALUE);
        }
        self.edit().node.fog = fog;
        self.touch();
        Ok(())
    }
    pub fn hierarchy_bounds(&self) -> Result<Bounds> {
        let mut bounds = None;
        for g in self.scene(1)?.geometry {
            let b = g.bounds;
            match &mut bounds {
                Some(old) => {
                    Bounds::extend(old, b.min);
                    old.extend(b.max)
                }
                None => bounds = Some(b),
            }
        }
        bounds.ok_or(Error::BOX_NOT_SET)
    }
}

#[derive(Clone, Copy)]
pub(super) struct Vertex {
    pub p: Vec3,
    pub normal: Vec3,
    pub uv: [f32; 2],
}
pub(super) struct Triangle {
    pub face: Face,
    pub v: [Vertex; 3],
}
pub(super) struct Group {
    pub revision: u64,
    pub appearance: Appearance,
    pub triangles: Vec<Triangle>,
}
// Keep one resident snapshot per mesh. A local edit only rebuilds its face blocks.
pub(super) const CHUNK: usize = 256;
pub(super) type Snapshot = Rc<Vec<Rc<[Group]>>>;
impl MeshData {
    pub(super) fn invalidate(&mut self, index: usize) {
        if let Some(block) = Rc::make_mut(&mut self.snapshot).get_mut(index / CHUNK) {
            *block = Rc::default()
        }
    }
}
impl Mesh {
    fn snapshot(&self) -> Snapshot {
        let mut d = self.edit();
        if !d.dirty {
            return d.snapshot.clone();
        }
        let MeshData {
            snapshot,
            faces,
            positions,
            revision,
            ..
        } = &mut *d;
        let blocks = Rc::make_mut(snapshot);
        blocks.resize_with(faces.len().div_ceil(CHUNK), Rc::default);
        for (block, faces) in blocks.iter_mut().zip(faces.chunks(CHUNK)) {
            if !block.is_empty() {
                continue;
            }
            let mut groups: Vec<Group> = vec![];
            for face in faces {
                let f = face.data();
                if groups.last().is_none_or(|g| g.appearance != f.appearance) {
                    groups.push(Group {
                        appearance: f.appearance.clone(),
                        triangles: vec![],
                        revision: *revision,
                    })
                }
                let group = groups.last_mut().unwrap();
                for indices in &f.shape.triangles {
                    group.triangles.push(Triangle {
                        face: face.clone(),
                        v: indices.map(|i| {
                            let c = f.corners[i];
                            Vertex {
                                p: positions[c.vertex],
                                normal: c.normal.unwrap_or(f.shape.normal),
                                uv: c.uv,
                            }
                        }),
                    })
                }
            }
            *block = groups.into()
        }
        d.dirty = false;
        d.snapshot.clone()
    }
}
pub(super) struct Geometry {
    pub frame: Frame,
    pub mesh: Mesh,
    pub groups: Snapshot,
    pub world: Matrix,
    pub bounds: Bounds,
    pub planes: Vec<[f32; 4]>,
    pub appearance: Appearance,
    pub override_material: bool,
    pub shadow: Option<ShadowData>,
    pub fog: Option<Fog>,
}
impl Geometry {
    pub fn material(&self, group: &Group) -> (MaterialValue, Option<Texture>) {
        if let Some(s) = &self.shadow {
            return (
                MaterialValue {
                    diffuse: s.color,
                    ..Default::default()
                },
                None,
            );
        }
        let appearance = if self.override_material {
            self.appearance.inherit(&group.appearance)
        } else {
            group.appearance.inherit(&self.appearance)
        };
        (
            appearance
                .material
                .map(|m| m.material())
                .unwrap_or_default(),
            appearance.texture,
        )
    }
    pub fn project_shadow(&self, lights: &[(ObjectId, LightValue)], v: Vec3) -> Result<Vec3> {
        let Some(s) = &self.shadow else { return Ok(v) };
        let l = lights
            .iter()
            .find(|(id, _)| *id == s.light.id())
            .map(|(_, v)| *v)
            .unwrap_or_else(|| s.light.light());
        let [a, b, c, d] = s.plane;
        let n = [a, b, c];
        let ray = if l.kind == LightType::Directional {
            l.direction
        } else {
            sub(v, l.position)
        };
        let denom = dot(n, ray);
        if denom.abs() < f32::EPSILON {
            return Err(Error::BAD_VALUE);
        }
        let t = -(dot(n, v) + d) / denom;
        Ok(std::array::from_fn(|i| v[i] + ray[i] * t))
    }
}
pub(super) enum Item<'a> {
    Geometry(&'a Geometry),
    User(&'a Frame, &'a UserVisual),
}
#[derive(Default)]
pub(super) struct Scene {
    pub geometry: Vec<Geometry>,
    // Only user visuals need an insertion point in the contiguous geometry.
    pub callbacks: Vec<(usize, Frame, UserVisual)>,
    pub lights: Vec<(ObjectId, LightValue)>,
    pub visited: usize,
    pub transformed: usize,
}
impl Scene {
    pub fn items(&self) -> impl Iterator<Item = Item<'_>> {
        let mut index = 0;
        let mut callbacks = self.callbacks.iter().peekable();
        std::iter::from_fn(move || {
            if let Some((_, frame, user)) = callbacks.next_if(|(before, _, _)| *before == index) {
                return Some(Item::User(frame, user));
            }
            let item = self.geometry.get(index)?;
            index += 1;
            Some(Item::Geometry(item))
        })
    }
}
impl Frame {
    pub(super) fn scene(&self, mask: u32) -> Result<Scene> {
        let parent = self.parent().map_or_else(World::default, |p| p.world());
        let mut stack = vec![(self.clone(), parent, Appearance::default(), false, None)];
        let mut scene = Scene::default();
        while let Some((frame, parent, inherited, force, fog)) = stack.pop() {
            if frame.traversal() & mask == 0 {
                continue;
            }
            scene.visited += 1;
            let revision = frame.data().world_revision();
            let world = frame.resolve_world(parent);
            scene.transformed += usize::from(world.revision != revision);
            let node = frame.data().node.clone();
            let app = node.appearance.inherit(&inherited);
            let force = force || node.override_material;
            let fog = node.fog.or(fog);
            for light in node.lights {
                scene
                    .lights
                    .push((light.id(), light_at(&light, world.matrix)))
            }
            for v in node.visuals {
                let mut planes = vec![];
                let mut shadow = None;
                let mesh = match v {
                    Visual::Mesh(m) => m,
                    Visual::Progressive(p) => {
                        if p.load_status().flags & 16 == 0 {
                            continue;
                        }
                        p.active_mesh()?
                    }
                    Visual::Shadow(s) => {
                        let mut data = s.data().clone();
                        if let Some(anchor) = data.local_anchor {
                            let [x, y, z, _] = data.plane;
                            data.plane[3] = -dot([x, y, z], point(anchor, world.matrix));
                        }
                        let mesh = data.mesh.clone();
                        shadow = Some(data);
                        mesh
                    }
                    Visual::Clipped(c) => {
                        planes = c.data().planes.values().copied().collect();
                        c.data().mesh.clone()
                    }
                    Visual::User(u) => {
                        scene
                            .callbacks
                            .push((scene.geometry.len(), frame.clone(), u));
                        continue;
                    }
                };
                let mut meshes = vec![mesh];
                while let Some(m) = meshes.pop() {
                    if m.data().traversal & mask == 0 {
                        continue;
                    }
                    meshes.extend(m.submeshes().into_iter().rev());
                    let Some(bounds) = m.bounds() else { continue };
                    scene.geometry.push(Geometry {
                        frame: frame.clone(),
                        groups: m.snapshot(),
                        mesh: m,
                        world: world.matrix,
                        bounds: bounds.transformed(world.matrix),
                        planes: planes.clone(),
                        appearance: app.clone(),
                        override_material: force,
                        shadow: shadow.clone(),
                        fog,
                    })
                }
            }
            for child in frame.children().into_iter().rev() {
                stack.push((child, world, app.clone(), force, fog))
            }
        }
        Ok(scene)
    }
}

impl Frame {
    /// Only a private, freshly decoded .x root can be adopted. Its descendants
    /// have already passed cycle and reference checks. Reserve both lists before
    /// exposing either to the target.
    pub(super) fn adopt_loaded(&self, staged: Frame) -> Result<()> {
        self.factory().owns(&staged)?;
        let children = staged.children();
        let visuals = staged.visuals();
        self.reserve_children(children.len())?;
        self.edit().node.visuals.try_reserve(visuals.len())?;
        for child in children {
            self.add_child(&child)?;
        }
        self.edit().node.visuals.extend(visuals);
        self.touch();
        Ok(())
    }
}
