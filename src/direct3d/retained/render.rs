use super::*;
use crate::direct3d::{
    self as im, Device as Immediate, Light as LightValue, Material as MaterialValue, Primitive,
    Values, Viewport as Rect, vertex::InputVertex,
};
use crate::directdraw::{self, DirectDraw, SurfaceDesc};
use crate::graphics::{DrawVertex, PixelFormat, PreparedGeometryId, Renderer};

pub type Device = Object<DeviceData>;
pub type Viewport = Object<ViewportData>;
pub type ImmediateDevice = Rc<RefCell<Immediate>>;
type Update = Rc<dyn Fn(&Device) -> Result<()>>;
pub struct DeviceData {
    immediate: ImmediateDevice,
    mode: u32,
    updates: Vec<(u32, Update)>,
    options: BTreeMap<(bool, u32), u32>,
    values: BTreeMap<(bool, u32), u32>,
    state_age: u64,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Projection {
    pub near: f32,
    pub far: f32,
    pub field: f32,
    pub orthographic: bool,
    pub right_handed: bool,
}
impl Default for Projection {
    fn default() -> Self {
        Self {
            near: 0.1,
            far: 1000.,
            field: 2.,
            orthographic: false,
            right_handed: false,
        }
    }
}
impl Projection {
    fn matrix(self, rect: Rect) -> Matrix {
        let s = if self.right_handed { -1. } else { 1. };
        let y = 2. / self.field;
        let x = y * rect.height as f32 / rect.width as f32;
        let z = if self.orthographic { 1. } else { self.far } / (self.far - self.near);
        [
            [x, 0., 0., 0.],
            [0., y, 0., 0.],
            [0., 0., z * s, if self.orthographic { 0. } else { s }],
            [
                0.,
                0.,
                -z * self.near,
                if self.orthographic { 1. } else { 0. },
            ],
        ]
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RenderStats {
    pub visited: usize,
    pub transformed: usize,
    pub culled: usize,
    pub draws: usize,
    pub triangles: usize,
    pub prepared_bytes: usize,
    pub reused: usize,
}
pub struct ViewportData {
    device: Device,
    camera: Frame,
    rect: Rect,
    projection: Projection,
    cache: Vec<Cached>,
}
impl Factory {
    pub fn device_from_immediate(&self, device: ImmediateDevice) -> Result<Device> {
        let d = device.try_borrow().map_err(|_| Error::BAD_DEVICE)?;
        if d.version() == im::Version::V7
            || (self.version >= Version::V2 && d.version() < im::Version::V2)
        {
            return Err(Error::BAD_DEVICE);
        }
        d.render_target().render_image()?;
        drop(d);
        self.object(
            Class::Device,
            DeviceData {
                immediate: device,
                mode: 3,
                updates: vec![],
                options: BTreeMap::new(),
                values: BTreeMap::new(),
                state_age: 0,
            },
        )
    }
    pub fn device_from_surface(&self, surface: &Surface) -> Result<Device> {
        let d = Immediate::new(im::Version::V2, surface.clone())?;
        self.device_from_immediate(Rc::new(RefCell::new(d)))
    }
    pub fn create_device(&self, width: u32, height: u32) -> Result<Device> {
        self.device_from_clipper(width, height, None)
    }
    pub fn device_from_clipper(
        &self,
        width: u32,
        height: u32,
        clipper: Option<directdraw::Clipper>,
    ) -> Result<Device> {
        let dd = DirectDraw::new(directdraw::Version::V7);
        dd.set_cooperative_level(directdraw::CooperativeLevel::Normal { window: None })?;
        let surface = dd.create_surface(SurfaceDesc::render_target(
            width,
            height,
            PixelFormat::Xrgb8888,
        ))?;
        surface.set_clipper(clipper);
        surface.attach_depth(&dd.create_surface(SurfaceDesc::depth(
            width,
            height,
            PixelFormat::Z16,
        ))?)?;
        self.device_from_surface(&surface)
    }
    pub fn create_viewport(&self, device: &Device, camera: &Frame, rect: Rect) -> Result<Viewport> {
        self.owns(device)?;
        self.owns(camera)?;
        rect.validate().map_err(|_| Error::BAD_VALUE)?;
        let target = device.surface()?.descriptor();
        if rect.x + rect.width > target.width
            || rect.y + rect.height > target.height
            || rect.projection != im::ViewportProjection::Standard
        {
            return Err(Error::BAD_VALUE);
        }
        self.object(
            Class::Viewport,
            ViewportData {
                device: device.clone(),
                camera: camera.clone(),
                rect,
                projection: Projection {
                    right_handed: self.options() == 2,
                    ..Default::default()
                },
                cache: vec![],
            },
        )
    }
}
impl Device {
    pub fn immediate(&self) -> ImmediateDevice {
        self.data().immediate.clone()
    }
    pub fn immediate2(&self) -> Result<ImmediateDevice> {
        let d = self.immediate();
        if d.try_borrow().map_err(|_| Error::BAD_DEVICE)?.version() < im::Version::V2 {
            return Err(Error::NO_INTERFACE);
        }
        Ok(d)
    }
    pub fn surface(&self) -> Result<Surface> {
        Ok(self
            .immediate()
            .try_borrow()
            .map_err(|_| Error::BAD_DEVICE)?
            .render_target())
    }
    pub fn set_render_mode(&self, mode: u32) -> Result<()> {
        if mode & !0x3b != 0 {
            return Err(Error::BAD_VALUE);
        }
        self.edit().mode = mode;
        self.touch();
        Ok(())
    }
    pub fn render_mode(&self) -> u32 {
        self.data().mode
    }
    pub fn preferred_format(&self, formats: &[PixelFormat]) -> Result<PixelFormat> {
        let caps = self
            .immediate()
            .try_borrow()
            .map_err(|_| Error::BAD_DEVICE)?
            .version()
            .capabilities();
        formats
            .iter()
            .find(|f| caps.textures.contains(f))
            .copied()
            .ok_or(Error::TEXTURE_FORMAT_NOT_FOUND)
    }
    fn check_state(&self, light: bool, index: u32) -> Result<()> {
        let device = self.immediate();
        let d = device.try_borrow().map_err(|_| Error::BAD_DEVICE)?;
        if light {
            d.light_state(index)
        } else {
            d.render_state(index)
        }
        .map_err(|_| Error::BAD_VALUE)?;
        Ok(())
    }
    pub fn state_change(&self, kind: u32, index: u32, options: u32) -> Result<()> {
        let light = match kind {
            32 => false,
            64 => true,
            _ => return Err(Error::BAD_VALUE),
        };
        if !matches!(options, 2 | 4) {
            return Err(Error::BAD_VALUE);
        }
        if index != 0 {
            self.check_state(light, index)?;
        }
        let mut d = self.edit();
        if index == 0 {
            d.options.retain(|&(k, _), _| k != light);
            d.values.retain(|&(k, _), _| k != light);
        } else {
            d.values.remove(&(light, index));
        }
        d.options.insert((light, index), options);
        self.touch();
        Ok(())
    }
    pub fn state_options(&self, light: bool, index: u32) -> Option<u32> {
        if index != 0 {
            self.check_state(light, index).ok()?
        }
        let d = self.data();
        Some(
            d.options
                .get(&(light, index))
                .or_else(|| d.options.get(&(light, 0)))
                .copied()
                .unwrap_or(2),
        )
    }
    pub(super) fn notify_state(
        &self,
        light: bool,
        index: u32,
        value: u32,
        flags: u32,
    ) -> Result<()> {
        if flags > 1 || index == 0 {
            return Err(Error::BAD_VALUE);
        }
        let cached = self.state_options(light, index).ok_or(Error::BAD_VALUE)? == 4;
        let key = (light, index);
        if cached && self.data().values.get(&key) == Some(&value) {
            return Ok(());
        }
        if flags == 0 {
            let device = self.immediate();
            let mut d = device.try_borrow_mut().map_err(|_| Error::BAD_DEVICE)?;
            if light {
                d.set_light_state(index, value)
            } else {
                d.set_render_state(index, value)
            }
            .map_err(|_| Error::BAD_VALUE)?;
        }
        let mut d = self.edit();
        if cached {
            d.values.insert(key, value);
        }
        d.state_age += 1;
        self.touch();
        Ok(())
    }

    pub(super) fn preferred_dd_format(&self, depths: u32, flags: u32) -> Result<[u8; 32]> {
        if depths & !0x1f00 != 0 || flags & !15 != 0 || flags & 3 == 3 || flags & 12 == 12 {
            return Err(Error::BAD_VALUE);
        }
        let device = self.immediate();
        let caps = device
            .try_borrow()
            .map_err(|_| Error::BAD_DEVICE)?
            .version()
            .capabilities();
        for &format in caps.textures.iter().rev() {
            let mut bytes = [0u8; 32];
            directdraw::write_format(&mut bytes, 0, format);
            let ddpf = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
            let bits = match bytes[12] {
                4 => 0x1000,
                8 => 0x800,
                16 => 0x400,
                24 => 0x200,
                32 => 0x100,
                _ => continue,
            };
            let alpha = if ddpf & 1 != 0 { 1 } else { 2 };
            let palette = if ddpf & 0x20 != 0 { 4 } else { 8 };
            if ddpf & 0x40 != 0
                && (depths == 0 || depths & bits != 0)
                && flags & !(alpha | palette) == 0
            {
                return Ok(bytes);
            }
        }
        Err(Error::TEXTURE_FORMAT_NOT_FOUND)
    }
    pub fn on_update(&self, callback: impl Fn(&Device) -> Result<()> + 'static) -> Result<u32> {
        let id = token()?;
        self.edit().updates.push((id, Rc::new(callback)));
        Ok(id)
    }
    pub fn remove_update(&self, id: u32) -> Result<()> {
        let i = self
            .data()
            .updates
            .iter()
            .position(|(key, _)| *key == id)
            .ok_or(Error::NOT_FOUND)?;
        let old = self.edit().updates.remove(i);
        drop(old);
        Ok(())
    }
    pub fn update(&self) -> Result<()> {
        let callbacks = self.data().updates.clone();
        for (_, cb) in callbacks {
            cb(self)?
        }
        Ok(())
    }
}

#[derive(PartialEq)]
struct Key {
    shadow: bool,
    revision: u64,
    first: ObjectId,
    count: usize,
    world: Matrix,
    view: Matrix,
    projection: Matrix,
    lights: Vec<LightValue>,
    lit_material: Option<MaterialValue>,
    planes: Vec<[f32; 4]>,
    fog: Option<Fog>,
    textured: bool,
    extent: [u32; 2],
    state_age: u64,
}
struct Cached {
    key: Key,
    id: PreparedGeometryId,
    vertices: Vec<DrawVertex>,
    indices: crate::direct3d::draw::Indices,
}
impl Viewport {
    pub fn device(&self) -> Device {
        self.data().device.clone()
    }
    pub fn camera(&self) -> Frame {
        self.data().camera.clone()
    }
    pub fn rect(&self) -> Rect {
        self.data().rect
    }
    pub fn set_projection(&self, p: Projection) -> Result<()> {
        if ![p.field, p.near, p.far].into_iter().all(f32::is_finite)
            || p.near <= 0.
            || p.far <= p.near
            || p.field <= 0.
        {
            return Err(Error::BAD_VALUE);
        }
        self.edit().projection = p;
        self.touch();
        Ok(())
    }
    pub fn projection(&self) -> Projection {
        self.data().projection
    }
    // Native D3DRMVECTOR4D contains homogeneous screen coordinates.
    // Fold the viewport into the projection once for the entire batch.
    pub(super) fn screen_matrix(&self, reverse: bool) -> Result<Matrix> {
        let r = self.rect();
        let (x, y) = (r.width as f32 * 0.5, r.height as f32 * 0.5);
        let viewport = [
            [x, 0., 0., 0.],
            [0., -y, 0., 0.],
            [0., 0., 1., 0.],
            [x + r.x as f32, y + r.y as f32, 0., 1.],
        ];
        let m = self.projection().matrix(r);
        let camera = self.camera().world_matrix();
        if !reverse {
            return Ok(multiply(inverse(camera)?, multiply(m, viewport)));
        }
        let det = m[2][2] * m[3][3] - m[3][2] * m[2][3];
        if det == 0. || !det.is_finite() {
            return Err(Error::BAD_VALUE);
        }
        let projection_inverse = [
            [m[0][0].recip(), 0., 0., 0.],
            [0., m[1][1].recip(), 0., 0.],
            [0., 0., m[3][3] / det, -m[2][3] / det],
            [0., 0., -m[3][2] / det, m[2][2] / det],
        ];
        Ok(multiply(
            multiply(inverse(viewport)?, projection_inverse),
            camera,
        ))
    }
    pub fn transform_vectors(&self, vectors: &mut [Vec3], reverse: bool) -> Result<()> {
        let rect = self.rect();
        let p = self.projection();
        let m = p.matrix(rect);
        let camera = self.camera().world_matrix();
        let basis = if reverse { camera } else { inverse(camera)? };
        if vectors.iter().any(|v| {
            !v.iter().all(|x| x.is_finite())
                || (!p.orthographic
                    && if reverse {
                        v[2] == 0.
                    } else {
                        point(*v, basis)[2] == 0.
                    })
        }) {
            return Err(Error::BAD_VALUE);
        }
        for v in vectors {
            if reverse {
                let w = v[2] * m[2][3] + m[3][3];
                let x = ((v[0] - rect.x as f32) * 2. / rect.width as f32 - 1.) * w / m[0][0];
                let y = (1. - (v[1] - rect.y as f32) * 2. / rect.height as f32) * w / m[1][1];
                *v = point([x, y, v[2]], basis);
            } else {
                let [x, y, z] = point(*v, basis);
                let [x, y, _, w] = transform([x, y, z, 1.], m);
                let [x, y] = rect.project_xy(x, y, w);
                *v = [x / w, y / w, z]
            }
        }
        Ok(())
    }
    pub fn clear(&self, r: &mut impl Renderer, root: &Frame, flags: u32) -> Result<()> {
        self.factory().owns(root)?;
        if flags & !7 != 0 {
            return Err(Error::BAD_VALUE);
        }
        let dev = self.device().immediate();
        let d = dev.try_borrow().map_err(|_| Error::BAD_DEVICE)?;
        let depth = flags & 2 != 0 && d.render_target().attached_depth().is_some();
        d.clear_view(
            r,
            self.rect(),
            &[],
            (flags & 1 != 0).then(|| root.background()),
            depth.then_some(im::clear::ClearDepth::Value(1.)),
            None,
        )?;
        Ok(())
    }
    pub fn render(&self, r: &mut impl Renderer, root: &Frame) -> Result<RenderStats> {
        self.factory().owns(root)?;
        let scene = root.scene(1)?;
        let mut stats = RenderStats {
            visited: scene.visited,
            transformed: scene.transformed,
            ..Default::default()
        };
        let rect = self.rect();
        let view = inverse(self.camera().world_matrix())?;
        let projection = self.projection().matrix(rect);
        let vp = multiply(view, projection);
        let device = self.device();
        let mode = device.render_mode();
        let mut jobs = vec![];
        let mut transparent = vec![];
        for item in scene.items() {
            match item {
                Item::User(frame, user) => {
                    jobs.push(Job::Callback(frame, user));
                }
                Item::Geometry(g) => {
                    if g.shadow.is_none() && culled(g, vp) {
                        stats.culled += 1;
                        continue;
                    }
                    for group in g.groups.iter().flat_map(|b| b.iter()) {
                        let (mat, tex) = g.material(group);
                        let job = Job::Draw(g, group, mat, tex);
                        if mat.diffuse[3] < 1. && mode & 2 != 0 {
                            let z = point(g.bounds.min, view)[2].abs();
                            transparent.push((z, job))
                        } else {
                            jobs.push(job)
                        }
                    }
                }
            }
        }
        transparent.sort_by(|a, b| b.0.total_cmp(&a.0));
        jobs.extend(transparent.into_iter().map(|(_, job)| job));
        let mut cache = std::mem::take(&mut self.edit().cache).into_iter();
        let mut next = vec![];
        for job in jobs {
            let (g, group, mat, tex) = match job {
                Job::Callback(frame, user) => {
                    let cb = user.data().clone();
                    if cb(VisualReason::CanSee, frame, self)? {
                        cb(VisualReason::Render, frame, self)?;
                    }
                    continue;
                }
                Job::Draw(g, group, mat, tex) => (g, group, mat, tex),
            };
            // Validation may call guest code and reenter a device method.
            let surface = tex
                .map(|tex| tex.sample_surface(&device.surface()?.creator(), r))
                .transpose()?;
            let immediate = device.immediate();
            let mut d = immediate.try_borrow_mut().map_err(|_| Error::BAD_DEVICE)?;
            if d.pending.is_some() {
                return Err(Direct3dError::IN_BEGIN.into());
            }
            let target = d.render_target();
            let descriptor = target.descriptor();
            let mut state = Values::new(rect, target.attached_depth().is_some());
            state.world[0] = if g.shadow.is_some() {
                IDENTITY
            } else {
                g.world
            };
            state.view = view;
            state.projection = projection;
            state.material = mat;
            state.render[22] = 1;
            state.render[143] = 1;
            state.render[141] = 0;
            if let Some(surface) = surface {
                d.check_texture(&surface)?;
                state.textures[0] = Some(surface);
            }
            let quality = g.mesh.data().quality;
            if let Some(q) = quality {
                state.render[8] = (q >> 6) + 1;
                state.render[9] = (q & 7) + 1;
            }
            let lit = g.shadow.is_none()
                && !scene.lights.is_empty()
                && quality.is_none_or(|q| q & 8 != 0);
            state.render[137] = lit as u32;
            if lit {
                for (i, (_, l)) in scene.lights.iter().enumerate() {
                    state.lights.insert(i as u32, *l);
                    state.enabled.insert(i as u32);
                }
            } else {
                // Keep the constant colour out of resident unlit geometry.
                state.render[60] = im::transform::pack_argb(mat.diffuse);
                let stage = &mut state.stages[0];
                stage[1] = if state.textures[0].is_some() { 4 } else { 2 };
                stage[2] = 3;
                stage[3] = 2;
                stage[4] = stage[1];
                stage[5] = 3;
                stage[6] = 2;
            }
            if mat.diffuse[3] < 1. && mode & 3 != 0 {
                state.render[27] = 1;
                state.render[19] = 5;
                state.render[20] = 6;
                if mode & 32 != 0 || g.shadow.is_some() {
                    state.render[14] = 0;
                }
            }
            for (i, p) in g.planes.iter().enumerate() {
                state.render[152] |= 1 << i;
                state.planes[i] = *p
            }
            if let Some(f) = g.fog {
                state.render[28] = 1;
                state.render[34] = f.color;
                state.render[140] = [3, 1, 2][f.mode as usize];
                state.render[36] = f.start.to_bits();
                state.render[37] = f.end.to_bits();
                state.render[38] = f.density.to_bits();
            }
            let key = Key {
                shadow: g.shadow.is_some(),
                revision: group.revision,
                first: group.triangles[0].face.id(),
                count: group.triangles.len(),
                world: g.world,
                view,
                projection,
                lights: state.lights.values().copied().collect(),
                lit_material: lit.then_some(mat),
                planes: g.planes.clone(),
                fog: g.fog,
                textured: state.textures[0].is_some(),
                extent: [descriptor.width, descriptor.height],
                state_age: device.data().state_age,
            };
            let cached = cache.next().filter(|c| c.key == key && g.shadow.is_none());
            let (mut packet, id) = if let Some(c) = cached {
                let mut packet = d.resolve_packet(&state, rect, Primitive::Triangles)?;
                packet.vertices = c.vertices;
                packet.indices = c.indices;
                packet.count = key.count as u64;
                stats.reused += 1;
                (packet, c.id)
            } else {
                let vertices = (0..group.triangles.len() * 3).map(|i| {
                    let v = group.triangles[i / 3].v[i % 3];
                    let mut input = InputVertex::new(false, 3);
                    let p = if g.shadow.is_some() {
                        g.project_shadow(&scene.lights, point(v.p, g.world))
                            .map_err(|_| Direct3dError::INVALID_VERTEX)?
                    } else {
                        v.p
                    };
                    input.position[..3].copy_from_slice(&p);
                    input.normal = lit.then_some(v.normal);
                    input.texcoords[0][..2].copy_from_slice(&v.uv);
                    input.texcoord_sizes[0] = 2;
                    Ok(input)
                });
                let packet = d.prepare(&state, rect, None, Primitive::Triangles, vertices, None)?;
                stats.prepared_bytes += packet.vertices.len() * std::mem::size_of::<DrawVertex>()
                    + 4 * packet.indices.len();
                (
                    packet,
                    PreparedGeometryId::allocate().ok_or(Error::BAD_ALLOC)?,
                )
            };
            d.finish_packet(r, &packet, Some(id))?;
            stats.draws += 1;
            stats.triangles += packet.indices.len() / 3;
            next.push(Cached {
                key,
                id,
                vertices: std::mem::take(&mut packet.vertices),
                indices: std::mem::take(&mut packet.indices),
            });
        }
        self.edit().cache = next;
        Ok(stats)
    }
}
enum Job<'a> {
    Draw(&'a Geometry, &'a Group, MaterialValue, Option<Texture>),
    Callback(&'a Frame, &'a UserVisual),
}
fn culled(g: &Geometry, vp: Matrix) -> bool {
    let corners = g.bounds.corners();
    let points = corners.map(|[x, y, z]| transform([x, y, z, 1.], vp));
    (0..6).any(|i| {
        points
            .iter()
            .all(|&[x, y, z, w]| [x + w, w - x, y + w, w - y, z, w - z][i] < 0.)
    }) || g
        .planes
        .iter()
        .any(|&[a, b, c, d]| corners.iter().all(|&p| dot([a, b, c], p) + d < 0.))
}
