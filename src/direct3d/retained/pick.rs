use super::*;
#[derive(Debug, Clone)]
pub struct Hit {
    pub frame: Frame,
    pub mesh: Mesh,
    pub face: Option<Face>,
    pub distance: f32,
    pub point: Vec3,
    pub normal: Option<Vec3>,
    pub uv: Option<[f32; 2]>,
    pub color: Option<[f32; 4]>,
}
fn ray_box(b: Bounds, p: Vec3, d: Vec3) -> Option<f32> {
    let mut min = 0f32;
    let mut max = f32::INFINITY;
    for i in 0..3 {
        if d[i] == 0. {
            if !(b.min[i]..=b.max[i]).contains(&p[i]) {
                return None;
            }
            continue;
        }
        let a = (b.min[i] - p[i]) / d[i];
        let b = (b.max[i] - p[i]) / d[i];
        min = min.max(a.min(b));
        max = max.min(a.max(b));
    }
    (min <= max).then_some(min)
}
impl Frame {
    pub fn ray_pick(&self, origin: Vec3, dir: Vec3, flags: u32) -> Result<Vec<Hit>> {
        if flags & !31 != 0
            || !origin.into_iter().chain(dir).all(f32::is_finite)
            || dot(dir, dir) == 0.
        {
            return Err(Error::BAD_VALUE);
        }
        let dir = normalize(dir);
        let at = |t: f32| std::array::from_fn(|i| origin[i] + dir[i] * t);
        let mut hits = vec![];
        let scene = self.scene(2)?;
        for item in &scene.items {
            let Item::Geometry(g) = item else { continue };
            let bounds = g
                .frame
                .explicit_box()
                .map_or(g.bounds, |b| b.transformed(g.world));
            let make = |distance| Hit {
                distance,
                frame: g.frame.clone(),
                mesh: g.mesh.clone(),
                face: None,
                normal: None,
                uv: None,
                color: None,
                point: at(distance),
            };
            if flags & 1 != 0 {
                if let Some(t) = ray_box(bounds, origin, dir) {
                    hits.push(make(t))
                }
                continue;
            }
            if g.shadow.is_none() && ray_box(g.bounds, origin, dir).is_none() {
                continue;
            }
            for group in g.groups.iter().flat_map(|b| b.iter()) {
                let color = g.material(group).0.diffuse;
                let mut last = None;
                for tri in &group.triangles {
                    if last == Some(tri.face.id()) {
                        continue;
                    }
                    let mut p = tri.v.map(|v| point(v.p, g.world));
                    for v in &mut p {
                        *v = g.project_shadow(&scene.lights, *v)?
                    }
                    let e = sub(p[1], p[0]);
                    let f = sub(p[2], p[0]);
                    let h = cross(dir, f);
                    let det = dot(e, h);
                    if det.abs() <= f32::EPSILON {
                        continue;
                    }
                    let s = sub(origin, p[0]);
                    let u = dot(s, h) / det;
                    let q = cross(s, e);
                    let v = dot(dir, q) / det;
                    let t = dot(f, q) / det;
                    if u < 0. || v < 0. || u + v > 1. || t < 0. {
                        continue;
                    }
                    let mut hit = make(t);
                    if g.planes
                        .iter()
                        .any(|&[a, b, c, d]| dot([a, b, c], hit.point) + d < 0.)
                    {
                        continue;
                    }
                    last = Some(tri.face.id());
                    hit.face = Some(tri.face.clone());
                    let mix = |[a, b, c]: Vec3| a * (1. - u - v) + b * u + c * v;
                    if flags & 4 != 0 {
                        hit.uv = Some(std::array::from_fn(|i| mix(tri.v.map(|v| v.uv[i]))))
                    }
                    if flags & 8 != 0 {
                        hit.color = Some(color)
                    }
                    if flags & 16 != 0 {
                        let n: Vec3 = std::array::from_fn(|i| mix(tri.v.map(|v| v.normal[i])));
                        let normal = inverse_normal(g.world).ok_or(Error::BAD_VALUE)?;
                        hit.normal = Some(normalize(std::array::from_fn(|i| {
                            dot(n, normal.map(|row| row[i]))
                        })));
                    }
                    hits.push(hit)
                }
            }
        }
        hits.sort_by(|a, b| a.distance.total_cmp(&b.distance));
        if flags & 2 != 0 {
            hits.truncate(1)
        }
        Ok(hits)
    }
}
impl Viewport {
    pub fn pick(&self, root: &Frame, x: f32, y: f32, flags: u32) -> Result<Vec<Hit>> {
        self.factory().owns(root)?;
        let r = self.rect();
        if !(r.x as f32..(r.x + r.width) as f32).contains(&x)
            || !(r.y as f32..(r.y + r.height) as f32).contains(&y)
        {
            return Err(Error::BAD_VALUE);
        }
        let p = self.projection();
        let sign = if p.right_handed { -1. } else { 1. };
        let mut line = [[x, y, p.near * sign], [x, y, p.far * sign]];
        self.transform_vectors(&mut line, true)?;
        let dir = sub(line[1], line[0]);
        let length = dot(dir, dir).sqrt();
        let mut hits = root.ray_pick(line[0], dir, flags)?;
        hits.retain(|h| h.distance <= length);
        Ok(hits)
    }
}
