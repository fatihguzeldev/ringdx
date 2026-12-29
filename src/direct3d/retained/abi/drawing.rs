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
            (42, &[kind @ (32 | 64), index, out]) => {
                let flags = d.state_options(kind == 64, index as u32).unwrap_or(0);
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
