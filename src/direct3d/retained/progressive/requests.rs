use super::*;

#[derive(Clone, Copy)]
pub(in crate::direct3d::retained) enum Requested {
    Fraction(f32),
    Faces(usize),
    Vertices(usize),
}

impl Requested {
    pub(super) fn level(self, first: usize, faces: &[usize]) -> usize {
        let last = faces.len() - 1;
        match self {
            Self::Fraction(value) => ((value * last as f32).round() as usize).min(last),
            Self::Faces(n) => faces.partition_point(|&v| v <= n).saturating_sub(1),
            Self::Vertices(n) => n.saturating_sub(first).min(last),
        }
    }
}

impl ProgressiveMesh {
    /// The native Load operation follows the available detail by default. The
    /// explicit begin_load/commit_base/complete API starts at the supplied base.
    pub(in crate::direct3d::retained) fn begin_native_load(
        &self,
        cancel: impl FnOnce() + 'static,
    ) -> Result<LoadGeneration> {
        let generation = self.begin_stream(cancel)?;
        self.edit().pending.as_mut().unwrap().requested = Some(Requested::Fraction(1.));
        Ok(generation)
    }

    pub(in crate::direct3d::retained) fn request(&self, wanted: Requested) -> Result<()> {
        let mut d = self.edit();
        let base = d
            .active
            .as_ref()
            .map(|m| (m.vertex_count(), m.face_count()));
        let loaded = d.source.as_ref();
        let total = loaded
            .map(|s| (s.base_vertices + s.splits.len(), *s.faces.last().unwrap()))
            .or_else(|| {
                d.pending
                    .as_ref()?
                    .header
                    .map(|h| (h.vertices as usize, h.faces as usize))
            });
        let first = loaded.map(|s| (s.base_vertices, s.faces[0])).or(base);
        let check = |value: usize, min: Option<usize>, max: Option<usize>| {
            if value < min.unwrap_or(1) {
                Err(Error::REQUEST_TOO_SMALL)
            } else if max.is_some_and(|n| value > n) {
                Err(Error::REQUEST_TOO_LARGE)
            } else {
                Ok(())
            }
        };
        match wanted {
            Requested::Fraction(value) if !(0. ..=1.).contains(&value) => {
                return Err(Error::BAD_VALUE);
            }
            Requested::Fraction(_) => {}
            Requested::Faces(n) => check(n, first.map(|v| v.1), total.map(|v| v.1))?,
            Requested::Vertices(n) => check(n, first.map(|v| v.0), total.map(|v| v.0))?,
        }
        if let Some(s) = loaded {
            let target = wanted.level(s.base_vertices, &s.faces);
            drop(d);
            return self.apply_detail(target);
        }
        if d.pending.is_none() {
            return Err(d.status.error.unwrap_or(Error::NOT_DONE_YET));
        }
        d.pending.as_mut().unwrap().requested = Some(wanted);
        d.min_render = 0.;
        if base.is_some() {
            d.status.flags |= 16;
        }
        self.touch();
        if base.is_some_and(|(v, f)| match wanted {
            Requested::Fraction(value) => value == 0.,
            Requested::Vertices(n) => n == v,
            Requested::Faces(n) => n == f,
        }) {
            Ok(())
        } else {
            Err(Error::PENDING)
        }
    }
}
