use super::*;

struct Pick {
    visual: Lease,
    frames: Vec<Lease>,
    desc: [u32; 11],
}
impl From<&Visual> for Lease {
    fn from(v: &Visual) -> Self {
        match v {
            Visual::Mesh(v) => v.into(),
            Visual::Progressive(v) => v.into(),
            Visual::Clipped(v) => v.into(),
            Visual::Shadow(v) => v.into(),
            Visual::User(v) => v.into(),
        }
    }
}

impl Process {
    // GetPick and Frame3::GetVisuals return multiple independent interfaces.
    // Retain none until the host has committed all nested output ranges.
    fn batch(
        &self,
        h: &mut impl Host,
        mut writes: Vec<Write<'_>>,
        items: impl IntoIterator<Item = (u64, Lease, u128)>,
    ) -> Result<u64> {
        let mut refs = BTreeMap::new();
        let mut live = self.live.borrow_mut();
        for (p, entry, iid) in items {
            if p == 0 {
                return Err(POINTER);
            }
            let view = entry.view(iid)?;
            let count = live.get(&view.object).map_or(0, |e| e.1);
            let (_, n) = refs.entry(view.object).or_insert((entry, count));
            *n = n.checked_add(1).ok_or(Error::BAD_ALLOC)?;
            writes.push(Write::Interface(p, view));
        }
        h.publish(&writes)?;
        live.extend(refs);
        Ok(0)
    }
    pub(super) fn visuals(
        &self,
        h: &mut impl Host,
        f: &Frame,
        count: u64,
        out: u64,
    ) -> Result<u64> {
        let visuals = f.visuals();
        let len = visuals.len() as u32;
        if out == 0 {
            return write(h, count, &len.to_le_bytes());
        }
        if u32::from_le_bytes(read(h, count)?) < len {
            return Err(Error::BAD_VALUE);
        }
        let step = match h.pointer_width() {
            PointerWidth::Bits32 => 4,
            PointerWidth::Bits64 => 8,
        };
        out.checked_add(u64::from(len) * step).ok_or(POINTER)?;
        self.batch(
            h,
            vec![Write::Bytes(count, &len.to_le_bytes())],
            visuals
                .iter()
                .enumerate()
                .map(|(i, v)| (out + i as u64 * step, v.into(), IUNKNOWN)),
        )
    }
    pub(super) fn picked(
        &self,
        h: &mut impl Host,
        out: u64,
        class: Class,
        root: &Frame,
        hits: Vec<Hit>,
    ) -> Result<u64> {
        let mut picks = Vec::new();
        picks.try_reserve_exact(hits.len())?;
        for hit in hits {
            let mut frames = vec![];
            let mut node = hit.frame;
            loop {
                frames.push(Lease::from(&node));
                if node == *root {
                    break;
                }
                node = node.parent().ok_or(Error::BAD_OBJECT)?;
            }
            frames.reverse();
            let mut desc = [0; 11];
            desc[0] = u32::MAX;
            desc[1] = u32::MAX;
            if let Some(face) = hit.face {
                // Snapshot the public group number. The renderer splits a
                // group into blocks of 256 faces for local updates.
                let mut last = None;
                let mut group = 0;
                for (i, current) in hit.mesh.faces().into_iter().enumerate() {
                    let appearance = current.appearance();
                    if last.is_some_and(|a| a != appearance) {
                        group += 1
                    }
                    if current == face {
                        desc[0] = i as u32;
                        if hit.mesh.class() == Class::Mesh {
                            desc[1] = group
                        }
                        break;
                    }
                    last = Some(appearance);
                }
            }
            desc[2..5].copy_from_slice(&hit.point.map(f32::to_bits));
            desc[5..7].copy_from_slice(&hit.uv.unwrap_or_default().map(f32::to_bits));
            desc[7..10].copy_from_slice(&hit.normal.unwrap_or_default().map(f32::to_bits));
            if let Some(color) = hit.color {
                let [r, g, b, a] = color.map(|v| (255. * v.clamp(0., 1.)).round() as u8);
                desc[10] = u32::from_be_bytes([a, r, g, b]);
            }
            picks.push(Pick {
                visual: Lease::from(&hit.mesh),
                frames,
                desc,
            });
        }
        self.give(h, out, &root.factory().object(class, picks)?)
    }
    pub(super) fn pick_result(
        &self,
        h: &mut impl Host,
        lease: &Lease,
        slot: usize,
        args: &[u64],
    ) -> Result<u64> {
        let list = lease.typed::<Vec<Pick>>()?;
        let data = list.data();
        if slot == 3 {
            return Ok(data.len() as u64);
        }
        let &[index, visual, path, desc] = args else {
            return Err(Error::BAD_VALUE);
        };
        let pick = data.get(index as usize).ok_or(Error::BAD_VALUE)?;
        let array = list
            .factory()
            .object(Class::FrameArray, pick.frames.clone())?;
        let bytes = pick.desc.map(u32::to_le_bytes);
        let n = if lease.class() == Class::Picked2Array {
            44
        } else {
            20
        };
        self.batch(
            h,
            vec![Write::Bytes(desc, &bytes.as_flattened()[..n])],
            [
                (visual, pick.visual.clone(), Class::Visual.iids()[0]),
                (path, Lease::from(&array), IUNKNOWN),
            ],
        )
    }
}
