use super::*;

impl Process {
    pub(super) fn device(
        &self,
        h: &mut impl Host,
        d: &Device,
        slot: usize,
        a: &[u64],
    ) -> Result<u64> {
        match (slot, a) {
            (14, _) => d.update()?,
            (23, &[out]) => {
                let factory = d.factory();
                let list = factory
                    .objects::<ViewportData>()
                    .iter()
                    .filter(|v| v.device() == *d)
                    .map(Lease::from)
                    .collect::<Vec<_>>();
                return self.give(h, out, &factory.object(Class::ViewportArray, list)?);
            }
            (26, _) => return Ok(d.surface()?.descriptor().height.into()),
            (27, _) => return Ok(d.surface()?.descriptor().width.into()),
            (33, &[out]) => h.publish_immediate(out, d.immediate(), false)?,
            (36, &[mode]) => d.set_render_mode(mode as u32)?,
            (37, _) => return Ok(d.render_mode().into()),
            (38, &[out]) => h.publish_immediate(out, d.immediate2()?, true)?,
            (39, &[bits, flags, out]) => {
                return write(h, out, &d.preferred_dd_format(bits as u32, flags as u32)?);
            }
            (40 | 41, &[index, value, flags]) => {
                d.notify_state(slot == 41, index as u32, value as u32, flags as u32)?
            }
            (42, &[kind @ (32 | 64), index, out]) => {
                let flags = d
                    .state_options(kind == 64, index as u32)
                    .ok_or(Error::BAD_VALUE)?;
                return write(h, out, &flags.to_le_bytes());
            }
            (43, &[kind, index, options]) => {
                d.state_change(kind as u32, index as u32, options as u32)?
            }
            _ => return Err(NOT_IMPL),
        }
        Ok(0)
    }
    pub(super) fn viewport(
        &self,
        h: &mut impl Host,
        r: &mut impl Renderer,
        v: &Viewport,
        slot: usize,
        a: &[u64],
    ) -> Result<u64> {
        match (slot, a) {
            (12, []) => v.clear(r, &frames::scene(&v.camera()), 7)?,
            (12, &[flags]) => v.clear(r, &frames::scene(&v.camera()), flags as u32)?,
            (13, &[frame]) => {
                v.render(r, &self.get(h, frame)?)?;
            }
            (14..=16, &[value]) => {
                let mut p = v.projection();
                match slot {
                    14 => p.near = float(value),
                    15 => p.far = float(value),
                    _ => p.field = float(value),
                }
                v.set_projection(p)?
            }
            (19, &[kind @ 0..=3]) => {
                let mut p = v.projection();
                p.orthographic = kind & 1 != 0;
                p.right_handed = kind & 2 != 0;
                v.set_projection(p)?
            }
            (37, []) => {
                let p = v.projection();
                return Ok(u64::from(p.orthographic) | u64::from(p.right_handed) << 1);
            }
            (20 | 21, &[out, p]) => return transform_batch(h, v, 1, out, p, slot == 21),
            (39 | 40, &[n, out, p]) => return transform_batch(h, v, n, out, p, slot == 40),
            (25 | 26, &[out]) => {
                let i = if v.version() == Version::V2 { 2 } else { 0 };
                let lease = if slot == 25 {
                    Lease::from(&v.camera())
                } else {
                    Lease::from(&v.device())
                };
                let iid = lease.class().iids()[i];
                return self.publish(h, out, lease, iid);
            }
            (28, &[x, y, out]) => {
                let root = frames::scene(&v.camera());
                let hits = v.pick(&root, x as i32 as f32, y as i32 as f32, 0)?;
                return self.picked(h, out, Class::PickedArray, &root, hits);
            }
            (30..=33, _) => {
                let rect = v.rect();
                return Ok([rect.x, rect.y, rect.width, rect.height][slot - 30].into());
            }
            (34..=36, _) => {
                let p = v.projection();
                return Ok([p.field, p.far, p.near][slot - 34].to_bits().into());
            }
            _ => return Err(NOT_IMPL),
        }
        Ok(0)
    }
}

fn transform_batch(
    h: &mut impl Host,
    v: &Viewport,
    n: u64,
    out: u64,
    p: u64,
    reverse: bool,
) -> Result<u64> {
    if n == 0 {
        return Ok(0);
    }
    if p == 0 || out == 0 {
        return Err(POINTER);
    }
    if n > 1 << 20 {
        return Err(Error::BAD_VALUE);
    }
    let m = v.screen_matrix(reverse)?;
    let (src, dst) = if reverse { (16, 12) } else { (12, 16) };
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(n as usize * 16)?;
    bytes.resize(n as usize * 16, 0u8);
    h.read(p, &mut bytes[..n as usize * src])?;
    // Expanding a vector must not destroy the input for the next element.
    for i in 0..n as usize {
        let index = if reverse { i } else { n as usize - 1 - i };
        let input = &bytes[index * src..][..src];
        let mut a = [1.; 4];
        for (value, b) in a.iter_mut().zip(input.chunks_exact(4)) {
            *value = f32::from_le_bytes(b.try_into().unwrap());
        }
        let mut b = transform(a, m);
        if reverse {
            let w = b[3];
            if w == 0. || !w.is_finite() {
                return Err(Error::BAD_VALUE);
            }
            for x in &mut b[..3] {
                *x /= w
            }
        }
        if !b.iter().all(|x| x.is_finite()) {
            return Err(Error::BAD_VALUE);
        }
        bytes[index * dst..][..dst].copy_from_slice(&b.map(f32::to_le_bytes).as_flattened()[..dst]);
    }
    write(h, out, &bytes[..n as usize * dst])
}
