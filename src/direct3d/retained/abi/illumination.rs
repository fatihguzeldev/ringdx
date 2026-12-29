use super::*;
use crate::direct3d::{
    Light as Source, LightType,
    transform::{argb, pack_argb},
};
use frames::floats;

fn source(l: &mut Source, kind: u64, c: [f32; 4]) -> Result<()> {
    l.kind = match kind {
        0 | 3 => LightType::Directional,
        1 => LightType::Point,
        2 => LightType::Spot,
        4 => LightType::ParallelPoint,
        _ => return Err(Error::BAD_VALUE),
    };
    if kind == 0 {
        l.ambient = c;
        l.diffuse = [0.; 4];
        l.specular = [0.; 4];
    } else {
        l.ambient = [0.; 4];
        l.diffuse = c;
    }
    Ok(())
}
pub(super) fn light(l: &Light, slot: usize, a: &[u64]) -> Result<u64> {
    let mut v = l.light();
    let mut kind = if l.data().ambient_only {
        0
    } else {
        match v.kind {
            LightType::Point => 1,
            LightType::Spot => 2,
            LightType::Directional => 3,
            LightType::ParallelPoint => 4,
        }
    };
    let c = if kind == 0 { v.ambient } else { v.diffuse };
    match (slot, a) {
        (11, &[k]) => {
            kind = k;
            source(&mut v, kind, c)?;
        }
        (12, &[packed]) => source(&mut v, kind, argb(packed as u32))?,
        (13, &[r, g, b]) => source(&mut v, kind, [float(r), float(g), float(b), 1.])?,
        (14, &[x]) => v.range = float(x),
        (15, &[x]) => v.theta = float(x),
        (16, &[x]) => v.phi = float(x),
        (17..=19, &[x]) => v.attenuation[slot - 17] = float(x),
        (20..=22, []) => return Ok([v.range, v.theta, v.phi][slot - 20].to_bits().into()),
        (23..=25, []) => return Ok(v.attenuation[slot - 23].to_bits().into()),
        (26, []) => return Ok(pack_argb(c).into()),
        (27, []) => return Ok(kind),
        _ => return Err(NOT_IMPL),
    }
    l.set_source(v, kind == 0)?;
    Ok(0)
}

pub(super) fn equation(p: Vec3, n: Vec3) -> Result<[f32; 4]> {
    scene::plane([n[0], n[1], n[2], -dot(n, p)])
}

fn normal(n: Vec3, m: Matrix) -> Result<Vec3> {
    let a = inverse_normal(m).ok_or(Error::BAD_VALUE)?;
    Ok(normalize(std::array::from_fn(|i| {
        dot(n, a.map(|row| row[i]))
    })))
}

impl Process {
    pub(super) fn new_light(&self, h: &mut impl Host, f: &Factory, a: &[u64]) -> Result<u64> {
        let (kind, c, out) = match *a {
            [k, c, out] => (k, argb(c as u32), out),
            [k, r, g, b, out] => (k, [float(r), float(g), float(b), 1.], out),
            _ => return Err(Error::BAD_VALUE),
        };
        let mut v = Source::default();
        source(&mut v, kind, c)?;
        let l = f.create_light(v)?;
        l.edit().ambient_only = kind == 0;
        self.give(h, out, &l)
    }

    pub(super) fn shadow(
        &self,
        h: &mut impl Host,
        s: &Shadow,
        slot: usize,
        a: &[u64],
    ) -> Result<u64> {
        let mut data = s.data().clone();
        let f = s.factory();
        match (slot, a) {
            (12, &[out]) => {
                return self.publish(h, out, (&data.mesh).into(), Class::Visual.iids()[0]);
            }
            (13, &[obj, 0]) => {
                data.mesh = self.get(h, obj)?;
                f.owns(&data.mesh)?;
            }
            (14, &[out]) => return self.give(h, out, &data.light),
            (15, &[obj, 0]) => {
                data.light = self.get(h, obj)?;
                f.owns(&data.light)?;
            }
            (16, outputs) => {
                if outputs.contains(&0) {
                    return Err(POINTER);
                }
                let [x, y, z, d] = data.plane;
                let [u, v, w] = data
                    .local_anchor
                    .unwrap_or_else(|| [x, y, z].map(|q| -q * d));
                let values = [u, v, w, x, y, z].map(f32::to_le_bytes);
                let writes =
                    std::array::from_fn::<_, 6, _>(|i| Write::Bytes(outputs[i], &values[i]));
                h.publish(&writes)?;
                return Ok(0);
            }
            (17, &[x, y, z, a, b, c, 0]) => {
                let p = [x, y, z].map(float);
                data.plane = equation(p, [a, b, c].map(float))?;
                data.local_anchor = Some(p);
            }
            _ => return Err(Error::BAD_VALUE),
        }
        let old = s.0.value.replace(data);
        s.touch();
        drop(old);
        Ok(0)
    }

    pub(super) fn clipped(
        &self,
        h: &mut impl Host,
        c: &ClippedVisual,
        slot: usize,
        a: &[u64],
    ) -> Result<u64> {
        let reference = |p| -> Result<Matrix> {
            if p == 0 {
                return Ok(IDENTITY);
            }
            let f: Frame = self.get(h, p)?;
            c.factory().owns(&f)?;
            Ok(f.world_matrix())
        };
        match (slot, a) {
            (12, &[r, p, n, 0, _]) | (16, &[_, r, p, n, 0]) => {
                let m = reference(r)?;
                let plane = equation(frame::point(floats(h, p)?, m), normal(floats(h, n)?, m)?)?;
                if slot == 12 {
                    let out = a[4];
                    c.add_plane_with(plane, |id| write(h, out, &id.to_le_bytes()).map(drop))?;
                } else {
                    c.replace_plane(a[0] as u32, plane)?;
                }
            }
            (13, &[id, 0]) => c.remove_plane(id as u32)?,
            (14, &[count, ids, 0]) => {
                let planes = c.planes();
                let size = (planes.len() as u32).to_le_bytes();
                if ids == 0 {
                    return write(h, count, &size);
                }
                if count == 0 {
                    return Err(POINTER);
                }
                let keys = planes.keys().map(|i| i.to_le_bytes()).collect::<Vec<_>>();
                h.publish(&[
                    Write::Bytes(count, &size),
                    Write::Bytes(ids, keys.as_flattened()),
                ])?;
            }
            (15, &[id, r, p, n, 0]) => {
                if p == 0 || n == 0 {
                    return Err(POINTER);
                }
                let m = frame::inverse(reference(r)?)?;
                let [x, y, z, d] = *c.planes().get(&(id as u32)).ok_or(Error::NOT_FOUND)?;
                let point = frame::point([x, y, z].map(|q| -q * d), m).map(f32::to_le_bytes);
                let dir = normal([x, y, z], m)?.map(f32::to_le_bytes);
                h.publish(&[
                    Write::Bytes(p, point.as_flattened()),
                    Write::Bytes(n, dir.as_flattened()),
                ])?;
            }
            _ => return Err(Error::BAD_VALUE),
        }
        Ok(0)
    }
}
