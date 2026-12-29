use super::*;
use crate::direct3d::Material as Value;

fn vectors(h: &impl Host, p: u64, n: u64) -> Result<Vec<Vec3>> {
    if n == 0 {
        return Ok(Vec::new());
    }
    if p == 0 || n > 1 << 20 {
        return Err(Error::BAD_VALUE);
    }
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(n as usize)?;
    bytes.resize(n as usize, [[0u8; 4]; 3]);
    h.read(p, bytes.as_flattened_mut().as_flattened_mut())?;
    Ok(bytes
        .into_iter()
        .map(|v| v.map(f32::from_le_bytes))
        .collect())
}

fn read_batch(h: &impl Host, f: &Factory, a: &[u64]) -> Result<Mesh> {
    let &[nv, v, nn, n, mut p, _] = a else {
        return Err(Error::BAD_VALUE);
    };
    let b = f.create_mesh_builder()?;
    b.add_vertices(&vectors(h, v, nv)?)?;
    let normals = vectors(h, n, nn)?;
    let mut next = || {
        let word = u32::from_le_bytes(read(h, p)?) as usize;
        p = p.checked_add(4).ok_or(POINTER)?;
        Ok::<_, Error>(word)
    };
    // With no normal table the stream has a single index per corner.
    let mut remaining = 1 << 22;
    loop {
        let count = next()?;
        if count == 0 {
            break;
        }
        if !(3..=4096).contains(&count) || count > remaining || count > nv as usize {
            return Err(Error::BAD_VALUE);
        }
        remaining -= count;
        let mut corners = Vec::new();
        corners.try_reserve_exact(count)?;
        for _ in 0..count {
            let mut c = Corner::new(next()?);
            if !normals.is_empty() {
                c.normal = Some(*normals.get(next()?).ok_or(Error::BAD_VALUE)?);
            }
            corners.push(c);
        }
        b.add_face(&corners, Appearance::default())?;
    }
    Ok(b)
}

impl Process {
    fn face_array(&self, h: &mut impl Host, f: &Factory, out: u64, faces: &[Face]) -> Result<u64> {
        self.give(
            h,
            out,
            &f.object(
                Class::FaceArray,
                faces.iter().map(Lease::from).collect::<Vec<_>>(),
            )?,
        )
    }
    pub(super) fn builder(
        &self,
        h: &mut impl Host,
        m: &Mesh,
        slot: usize,
        a: &[u64],
    ) -> Result<u64> {
        let f = m.factory();
        match (slot, a) {
            (16, &[out]) => {
                let b = m.bounds().ok_or(Error::BOX_NOT_SET)?;
                return write(
                    h,
                    out,
                    [b.min, b.max]
                        .map(|v| v.map(f32::to_le_bytes))
                        .as_flattened()
                        .as_flattened(),
                );
            }
            (17, []) => m.generate_normals(0., 0)?,
            (17 | 49, &[crease, flags]) if slot == 17 || m.version() == Version::V2 => {
                m.generate_normals(float(crease), flags as u32)?
            }
            (22, &[p]) => m.attach_face(&self.get(h, p)?)?,
            (23, &[_, _, _, _, _, out]) => {
                let batch = read_batch(h, &f, a)?;
                m.append_batch(batch, |faces| {
                    if out != 0 {
                        self.face_array(h, &f, out, faces)?;
                    }
                    Ok(())
                })?;
            }
            (25..=28, _) => {
                let mut value = Appearance::default();
                match (slot, a) {
                    (27, &[p]) => {
                        if p != 0 {
                            value.texture = Some(self.get(h, p)?)
                        }
                    }
                    (28, &[p]) => {
                        if p != 0 {
                            value.material = Some(self.get(h, p)?)
                        }
                    }
                    (25, &[r, g, b]) => {
                        value.material = Some(f.create_material(Value {
                            diffuse: [float(r), float(g), float(b), 1.],
                            ..Default::default()
                        })?)
                    }
                    (26, &[c]) => {
                        value.material = Some(f.create_material(Value {
                            diffuse: crate::direct3d::transform::argb(c as u32),
                            ..Default::default()
                        })?)
                    }
                    _ => return Err(Error::BAD_VALUE),
                }
                value.validate(&f)?;
                let faces = m.faces();
                // Keep displaced references until the entire change is visible
                // to destruction callbacks.
                let old: Vec<_> = faces.iter().map(Face::appearance).collect();
                for (face, prior) in faces.iter().zip(&old) {
                    let mut next = prior.clone();
                    if slot == 27 {
                        next.texture = value.texture.clone()
                    } else {
                        next.material = value.material.clone()
                    }
                    face.set_appearance(next)?;
                }
            }
            (32, &[i, x, y, z]) if i < m.vertex_count() as u64 => {
                m.set_vertices(i as usize, &[[x, y, z].map(float)])?
            }
            (34, &[i, u, v]) => m.set_uv(i as usize, [float(u), float(v)])?,
            (37, &[out]) => return self.face_array(h, &f, out, &m.data().faces),
            (40, &[x, y, z]) => return Ok(m.add_vertices(&[[x, y, z].map(float)])? as u64),
            (45, []) => return Ok(m.face_count() as u64),
            (46, []) => return Ok(m.vertex_count() as u64),
            (48, &[out]) => return self.give(h, out, &m.create_mesh()?),
            (49 | 50, &[i, out]) if (slot == 49) == (m.version() == Version::V3) => {
                let face = m.face(i as usize)?;
                let v = usize::from(m.version() == Version::V3);
                return self.publish(h, out, (&face).into(), Class::Face.iids()[v]);
            }
            (50, &[i, out]) => {
                let v = *m.data().positions.get(i as usize).ok_or(Error::BAD_VALUE)?;
                return write(h, out, v.map(f32::to_le_bytes).as_flattened());
            }
            (54, &[p]) => {
                let face: Face = self.get(h, p)?;
                let idx = m
                    .data()
                    .faces
                    .iter()
                    .position(|x| *x == face)
                    .ok_or(Error::NOT_FOUND)?;
                m.remove_face(idx)?;
            }
            (65, &[i, n, p]) => {
                if i.checked_add(n)
                    .is_none_or(|end| end > m.vertex_count() as u64)
                {
                    return Err(Error::BAD_VALUE);
                }
                m.set_vertices(i as usize, &vectors(h, p, n)?)?
            }
            (66, &[i, count, p]) => {
                let d = m.data();
                let vs = d.positions.get(i as usize..).ok_or(Error::BAD_VALUE)?;
                if p == 0 {
                    return write(h, count, &(vs.len() as u32).to_le_bytes());
                }
                let n = (u32::from_le_bytes(read(h, count)?) as usize).min(vs.len());
                let out: Vec<_> = vs[..n].iter().map(|v| v.map(f32::to_le_bytes)).collect();
                h.publish(&[
                    Write::Bytes(count, &(n as u32).to_le_bytes()),
                    Write::Bytes(p, out.as_flattened().as_flattened()),
                ])?;
            }
            _ => return Err(NOT_IMPL),
        }
        Ok(0)
    }

    pub(super) fn face(
        &self,
        h: &mut impl Host,
        face: &Face,
        slot: usize,
        a: &[u64],
    ) -> Result<u64> {
        match (slot, a) {
            (15 | 17, &[p]) => {
                let mut v = face.appearance();
                if slot == 15 {
                    v.texture = if p == 0 { None } else { Some(self.get(h, p)?) }
                } else {
                    v.material = if p == 0 { None } else { Some(self.get(h, p)?) }
                }
                face.set_appearance(v)?;
            }
            (21, &[i, u, v]) => {
                let [x, y] = face
                    .data()
                    .corners
                    .get(i as usize)
                    .ok_or(Error::BAD_VALUE)?
                    .uv;
                if u == 0 || v == 0 {
                    return Err(POINTER);
                }
                h.publish(&[
                    Write::Bytes(u, &x.to_le_bytes()),
                    Write::Bytes(v, &y.to_le_bytes()),
                ])?;
            }
            (23, &[out]) => {
                return write(
                    h,
                    out,
                    face.data()
                        .shape
                        .normal
                        .map(f32::to_le_bytes)
                        .as_flattened(),
                );
            }
            (24 | 25, &[out]) => {
                let v = face.appearance();
                let lease = if slot == 24 {
                    v.texture.as_ref().map(Lease::from)
                } else {
                    v.material.as_ref().map(Lease::from)
                };
                let Some(l) = lease else {
                    return write_ptr(h, out, 0);
                };
                let i = if face.version() == Version::V1 {
                    0
                } else {
                    l.class().iids().len() - 1
                };
                let iid = l.class().iids()[i];
                return self.publish(h, out, l, iid);
            }
            (26, []) => return Ok(face.data().corners.len() as u64),
            (27, &[i]) => {
                return Ok(face
                    .data()
                    .corners
                    .get(i as usize)
                    .ok_or(Error::BAD_VALUE)?
                    .vertex as u64);
            }
            _ => return Err(NOT_IMPL),
        }
        Ok(0)
    }
    pub(super) fn material(
        &self,
        h: &mut impl Host,
        m: &Material,
        slot: usize,
        a: &[u64],
    ) -> Result<u64> {
        let mut v = m.material();
        match (slot, a) {
            (11, &[x]) => v.power = float(x),
            (14, []) => return Ok(v.power.to_bits() as u64),
            (12 | 13 | 18, &[r, g, b]) => {
                let dst = match slot {
                    12 => &mut v.specular,
                    13 => &mut v.emissive,
                    _ => &mut v.ambient,
                };
                dst[..3].copy_from_slice(&[r, g, b].map(float));
            }
            (15..=17, &[r, g, b]) => {
                if a.contains(&0) {
                    return Err(POINTER);
                }
                let [x, y, z, _] = [v.specular, v.emissive, v.ambient][slot - 15];
                h.publish(&[
                    Write::Bytes(r, &x.to_le_bytes()),
                    Write::Bytes(g, &y.to_le_bytes()),
                    Write::Bytes(b, &z.to_le_bytes()),
                ])?;
                return Ok(0);
            }
            _ => return Err(NOT_IMPL),
        }
        m.set_material(v)?;
        Ok(0)
    }
}
