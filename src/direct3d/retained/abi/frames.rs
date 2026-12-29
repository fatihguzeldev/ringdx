use super::*;

pub(super) fn floats<const N: usize>(h: &impl Host, p: u64) -> Result<[f32; N]> {
    let mut values = [[0u8; 4]; N];
    if p == 0 {
        return Err(POINTER);
    }
    h.read(p, values.as_flattened_mut())?;
    Ok(values.map(f32::from_le_bytes))
}

fn combine(v: u64) -> Result<Combine> {
    match v {
        0 => Ok(Combine::Replace),
        1 => Ok(Combine::Before),
        2 => Ok(Combine::After),
        _ => Err(Error::BAD_VALUE),
    }
}
pub(super) fn scene(f: &Frame) -> Frame {
    let mut root = f.clone();
    while let Some(p) = root.parent() {
        root = p
    }
    root
}
impl Process {
    fn space(&self, h: &impl Host, f: &Frame, reference: u64) -> Result<Matrix> {
        if reference == 0 {
            return Ok(IDENTITY);
        }
        let r: Frame = self.get(h, reference)?;
        f.factory().owns(&r)?;
        Ok(r.world_matrix())
    }
    fn visual(&self, h: &impl Host, p: u64) -> Result<Visual> {
        let (_, l) = self.lookup(h, p)?;
        Ok(match l.class() {
            Class::Mesh | Class::MeshBuilder => Visual::Mesh(l.typed()?),
            Class::Shadow => Visual::Shadow(l.typed()?),
            Class::ProgressiveMesh => Visual::Progressive(l.typed()?),
            Class::ClippedVisual => Visual::Clipped(l.typed()?),
            Class::UserVisual => Visual::User(l.typed()?),
            _ => return Err(Error::BAD_TYPE),
        })
    }
    pub(super) fn frame(
        &self,
        h: &mut impl Host,
        f: &Frame,
        slot: usize,
        a: &[u64],
    ) -> Result<u64> {
        // Frame3 drops the two texture-topology slots and the old callback
        // extension. Map common methods to their Frame2 positions.
        let slot = if f.version() == Version::V3 {
            match slot {
                33..=63 => slot + 1,
                64..=66 => slot + 2,
                67.. => slot + 3,
                _ => slot,
            }
        } else {
            slot
        };
        let factory = f.factory();
        match (slot, a) {
            (11, &[p]) => f.add_child(&self.get(h, p)?)?,
            (12, &[p]) => f.add_light(&self.get(h, p)?)?,
            (13 | 69, &[cb, cookie, ..]) => {
                let flags = a.get(2).copied().unwrap_or(0);
                if cb == 0 || flags > 1 {
                    return Err(Error::BAD_VALUE);
                }
                let version = if f.version() == Version::V3 {
                    Version::V3
                } else {
                    Version::V1
                };
                let target = h.movement(cb, cookie, version)?;
                let id = f.on_move(flags == 1, move |frame, dt| target(frame, dt))?;
                self.register(&f.0.meta, callbacks::Event::Move, cb, cookie, id)
            }
            (40, &[cb, cookie]) => {
                let id = self.unregister(&f.0.meta, callbacks::Event::Move, cb, cookie)?;
                f.remove_move(id)?
            }
            (14, &[op, p]) => {
                let values = floats::<16>(h, p)?;
                f.set_transform(
                    std::array::from_fn(|i| std::array::from_fn(|j| values[i * 4 + j])),
                    combine(op)?,
                )?
            }
            (15 | 16, &[op, x, y, z]) => {
                let mut m = IDENTITY;
                for (i, v) in [x, y, z].into_iter().enumerate() {
                    m[if slot == 15 { 3 } else { i }][i] = float(v)
                }
                f.set_transform(m, combine(op)?)?
            }
            (17, &[op, x, y, z, angle]) => {
                let axis = [x, y, z].map(float);
                let length = dot(axis, axis).sqrt();
                if length == 0. {
                    return Err(Error::BAD_VALUE);
                }
                let (sin, s) = (float(angle) * 0.5).sin_cos();
                let q = Quaternion {
                    s,
                    v: axis.map(|v| v * sin / length),
                };
                f.set_transform(q.matrix()?, combine(op)?)?
            }
            (18, &[p]) => f.add_visual(self.visual(h, p)?)?,
            (19, &[out]) => {
                let children = f.children().iter().map(Lease::from).collect::<Vec<_>>();
                return self.give(h, out, &factory.object(Class::FrameArray, children)?);
            }
            (21, &[out]) => {
                let lights = f.lights().iter().map(Lease::from).collect::<Vec<_>>();
                return self.give(h, out, &factory.object(Class::LightArray, lights)?);
            }
            (23 | 26, &[out]) => {
                let node = if slot == 23 {
                    f.parent()
                } else {
                    Some(scene(f))
                };
                let Some(node) = node else {
                    return write_ptr(h, out, 0);
                };
                let index = if f.version() == Version::V3 { 2 } else { 0 };
                return self.publish(h, out, (&node).into(), Class::Frame.iids()[index]);
            }
            (24, &[r, out]) => {
                let p = frame::point(f.transform([0.; 3]), frame::inverse(self.space(h, f, r)?)?);
                return write(h, out, p.map(f32::to_le_bytes).as_flattened());
            }
            (29, &[out]) => {
                return write(
                    h,
                    out,
                    f.local_matrix()
                        .map(|r| r.map(f32::to_le_bytes))
                        .as_flattened()
                        .as_flattened(),
                );
            }
            (29, &[r, out]) => {
                let m = multiply(f.world_matrix(), frame::inverse(self.space(h, f, r)?)?);
                return write(
                    h,
                    out,
                    m.map(|r| r.map(f32::to_le_bytes))
                        .as_flattened()
                        .as_flattened(),
                );
            }
            (32, &[out]) => {
                let values = f.visuals().iter().map(Lease::from).collect::<Vec<_>>();
                return self.give(h, out, &factory.object(Class::VisualArray, values)?);
            }
            (32, &[count, visuals]) => return self.visuals(h, f, count, visuals),
            (34 | 68, &[out, p]) => {
                let v = floats(h, p)?;
                let v = if slot == 34 {
                    f.inverse_transform(v)?
                } else {
                    f.transform(v)
                };
                return write(h, out, v.map(f32::to_le_bytes).as_flattened());
            }
            (35, &[source, object, flags, callback, context]) => self.load_frame(
                h,
                f,
                source,
                object,
                flags as u32,
                load::Callback::new(callback, context, f.version()),
            )?,
            (37, &[v]) => f.move_by(float(v))?,
            (38, &[p]) => f.remove_child(&self.get(h, p)?)?,
            (39, &[p]) => f.remove_light(&self.get(h, p)?)?,
            (41, &[p]) => f.remove_visual(&self.visual(h, p)?)?,
            (42, _) => return Ok(scene(f).background().into()),
            (48, &[color]) => scene(f).set_background(color as u32),
            (61, &[r, x, y, z]) => {
                let p = frame::point([x, y, z].map(float), self.space(h, f, r)?);
                f.set_position(match f.parent() {
                    Some(parent) => parent.inverse_transform(p)?,
                    None => p,
                })?
            }
            (70 | 75, &[out]) => {
                let b = if slot == 70 {
                    f.explicit_box()?
                } else {
                    f.hierarchy_bounds()?
                };
                return write(
                    h,
                    out,
                    [b.min, b.max]
                        .map(|r| r.map(f32::to_le_bytes))
                        .as_flattened()
                        .as_flattened(),
                );
            }
            (72, &[dir, up]) => {
                let [d, u] = f.axes();
                h.publish(&[
                    Write::Bytes(dir, d.map(f32::to_le_bytes).as_flattened()),
                    Write::Bytes(up, u.map(f32::to_le_bytes).as_flattened()),
                ])?
            }
            (76, &[0]) => f.set_box(None)?,
            (76, &[p]) => {
                let [a, b, c, x, y, z] = floats(h, p)?;
                let (min, max) = ([a, b, c], [x, y, z]);
                f.set_box(Some(Bounds { min, max }))?
            }
            (78, &[x, y, z, a, b, c]) => {
                f.set_axes(Some([[x, y, z].map(float), [a, b, c].map(float)]))?
            }
            (81, &[r, p]) => {
                let [s, x, y, z] = floats(h, p)?;
                let q = Quaternion { s, v: [x, y, z] };
                let mut m = multiply(q.matrix()?, self.space(h, f, r)?);
                if let Some(parent) = f.parent() {
                    m = multiply(m, frame::inverse(parent.world_matrix())?)
                }
                m[3] = f.local_matrix()[3];
                f.set_transform(m, Combine::Replace)?
            }
            (82, &[reference, ray, flags, out]) => {
                let [x, y, z, a, b, c] = floats(h, ray)?;
                let space = self.space(h, f, reference)?;
                let hits = f.ray_pick(
                    frame::point([a, b, c], space),
                    frame::direction([x, y, z], space),
                    flags as u32,
                )?;
                return self.picked(h, out, Class::Picked2Array, f, hits);
            }
            (84 | 85, &[r, n, out, p]) => {
                let mut m = multiply(f.world_matrix(), frame::inverse(self.space(h, f, r)?)?);
                if slot == 85 {
                    m = frame::inverse(m)?
                }
                if n == 0 {
                    return Ok(0);
                }
                if n > 1 << 20 || p == 0 {
                    return Err(Error::BAD_VALUE);
                }
                let mut points = Vec::new();
                points.try_reserve_exact(n as usize)?;
                points.resize(n as usize, [[0u8; 4]; 3]);
                h.read(p, points.as_flattened_mut().as_flattened_mut())?;
                for v in &mut points {
                    *v = frame::point(v.map(f32::from_le_bytes), m).map(f32::to_le_bytes)
                }
                return write(h, out, points.as_flattened().as_flattened());
            }
            (86, &[v]) => f.set_traversal(v as u32)?,
            (87, &[out]) => return write(h, out, &f.traversal().to_le_bytes()),
            _ => return Err(NOT_IMPL),
        }
        Ok(0)
    }
}
