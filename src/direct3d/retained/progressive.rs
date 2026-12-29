use super::*;
#[cfg(test)]
pub(super) mod fixture;
mod native;
mod requests;
pub(super) use requests::Requested;
use std::collections::BTreeSet;
use std::ops::RangeInclusive;

pub type ProgressiveMesh = Object<ProgressiveData>;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoadGeneration(u32);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EventHandle(pub u64);
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LoadStatus {
    pub total_bytes: u32,
    pub base_bytes: u32,
    pub loaded_bytes: u32,
    pub vertices: u32,
    pub faces: u32,
    pub error: Option<Error>,
    pub flags: u32,
}
#[derive(Clone, Copy, Debug)]
pub struct ProgressiveHeader {
    pub total_bytes: u32,
    pub base_bytes: u32,
    pub vertices: u32,
    pub faces: u32,
    pub bounds: Bounds,
}
/// One decoded vertex split. All indices are relative to the immediately preceding detail.
#[derive(Clone, Debug)]
pub struct VertexSplit {
    pub from: usize,
    pub position: Vec3,
    pub redirect: Vec<usize>,
    pub added: Vec<([Corner; 3], Appearance)>,
}
// Native splits can also move the surviving point and change the UV
// and normal on either side of a seam. Preserve the exact inverse values.
pub(super) struct Refinement {
    split: VertexSplit,
    fan: Option<Fan>,
}
struct Fan {
    positions: [Vec3; 2],
    corners: Vec<(usize, [Corner; 2])>,
}

struct DetailSource {
    splits: Vec<Refinement>,
    faces: Vec<usize>,
    base_vertices: usize,
}
struct Registration {
    event: EventHandle,
    flags: u32,
    signal: Rc<dyn Fn(EventHandle)>,
}
struct Pending {
    generation: LoadGeneration,
    header: Option<ProgressiveHeader>,
    requested: Option<Requested>,
    events: Vec<Registration>,
    cancel: Option<Box<dyn FnOnce()>>,
}
impl Drop for Pending {
    fn drop(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            cancel()
        }
    }
}
#[derive(Default)]
pub struct ProgressiveData {
    pending: Option<Pending>,
    interrupted: Option<LoadGeneration>,
    armed: Vec<Registration>,
    quality: Option<u32>,
    status: LoadStatus,
    source: Option<Rc<DetailSource>>,
    active: Option<Mesh>,
    detail: usize,
    min_render: f32,
}
impl Factory {
    pub fn create_progressive_mesh(&self) -> Result<ProgressiveMesh> {
        if self.version < Version::V2 {
            return Err(Error::NO_INTERFACE);
        }
        self.object(Class::ProgressiveMesh, ProgressiveData::default())
    }
}
impl ProgressiveHeader {
    fn contains(&self, p: Vec3) -> bool {
        (0..3).all(|i| (self.bounds.min[i]..=self.bounds.max[i]).contains(&p[i]))
    }
    fn validate(&self) -> Result<()> {
        if self.base_bytes == 0
            || self.base_bytes > self.total_bytes
            || self.vertices < 3
            || self.faces == 0
            || !self
                .bounds
                .min
                .into_iter()
                .chain(self.bounds.max)
                .all(f32::is_finite)
            || !self.contains(self.bounds.min)
        {
            return Err(Error::BAD_PM_DATA);
        }
        Ok(())
    }
}
fn pm_error(e: Error) -> Error {
    if e == Error::BAD_ALLOC || e == Error::LOAD_ABORTED {
        e
    } else {
        Error::BAD_PM_DATA
    }
}
impl Refinement {
    fn rewire(&self, m: &Mesh, last: usize, reverse: bool) -> Result<()> {
        let s = &self.split;
        if let Some(fan) = &self.fan {
            return m.update_fan(
                s.from,
                fan.positions[usize::from(!reverse)],
                &fan.corners,
                reverse,
            );
        }
        if reverse {
            m.redirect(&s.redirect, last, s.from)
        } else {
            m.redirect(&s.redirect, s.from, last)
        }
    }
    fn apply(&self, m: &Mesh) -> Result<()> {
        let to = m.vertex_count();
        if self.split.from >= to
            || self.split.added.is_empty()
            || self.split.added.len() > 2
            || self.split.redirect.iter().collect::<BTreeSet<_>>().len()
                != self.split.redirect.len()
        {
            return Err(Error::BAD_PM_DATA);
        }
        for (corners, _) in &self.split.added {
            if !corners.iter().any(|v| v.vertex == to)
                || !corners.iter().any(|v| v.vertex == self.split.from)
            {
                return Err(Error::BAD_PM_DATA);
            }
        }
        let old = m.face_count();
        m.add_vertices(&[self.split.position])?;
        if let Err(e) = self.rewire(m, to, false) {
            m.truncate_vertices(to)?;
            return Err(e);
        }
        for (corners, app) in &self.split.added {
            if let Err(e) = m.add_face(corners, app.clone()) {
                while m.face_count() > old {
                    m.remove_face(m.face_count() - 1)?;
                }
                self.rewire(m, to, true)?;
                m.truncate_vertices(to)?;
                return Err(e);
            }
        }
        Ok(())
    }
    fn revert(&self, m: &Mesh) -> Result<()> {
        let last = m.vertex_count().checked_sub(1).ok_or(Error::BAD_PM_DATA)?;
        self.rewire(m, last, true)?;
        for _ in &self.split.added {
            m.remove_face(m.face_count().checked_sub(1).ok_or(Error::BAD_PM_DATA)?)?;
        }
        m.truncate_vertices(last)
    }
}
impl ProgressiveMesh {
    pub fn load_status(&self) -> LoadStatus {
        self.data().status
    }
    pub fn begin_load(
        &self,
        header: ProgressiveHeader,
        cancel: impl FnOnce() + 'static,
    ) -> Result<LoadGeneration> {
        header.validate()?;
        let generation = self.begin_stream(cancel)?;
        self.describe(generation, header)?;
        Ok(generation)
    }
    pub(super) fn begin_stream(&self, cancel: impl FnOnce() + 'static) -> Result<LoadGeneration> {
        let generation = LoadGeneration(token()?);
        let mut d = self.edit();
        let events = std::mem::take(&mut d.armed);
        let next = ProgressiveData {
            pending: Some(Pending {
                generation,
                header: None,
                requested: None,
                events,
                cancel: Some(Box::new(cancel)),
            }),
            quality: d.quality,
            min_render: d.min_render,
            ..Default::default()
        };
        let old = std::mem::replace(&mut *d, next);
        self.touch();
        drop(d);
        drop(old);
        self.check_generation(generation)?;
        Ok(generation)
    }
    pub(super) fn check_generation(&self, generation: LoadGeneration) -> Result<()> {
        if self
            .data()
            .pending
            .as_ref()
            .is_some_and(|p| p.generation == generation)
        {
            Ok(())
        } else {
            Err(Error::LOAD_ABORTED)
        }
    }
    fn describe(&self, generation: LoadGeneration, header: ProgressiveHeader) -> Result<()> {
        self.check_generation(generation)?;
        let mut d = self.edit();
        d.pending.as_mut().unwrap().header = Some(header);
        d.status = LoadStatus {
            total_bytes: header.total_bytes,
            base_bytes: header.base_bytes,
            flags: 1,
            ..Default::default()
        };
        self.touch();
        Ok(())
    }
    fn header(&self, generation: LoadGeneration) -> Result<ProgressiveHeader> {
        self.check_generation(generation)?;
        self.data()
            .pending
            .as_ref()
            .and_then(|p| p.header)
            .ok_or(Error::NOT_DONE_YET)
    }
    pub(super) fn fail_load(&self, generation: LoadGeneration, error: Error) {
        if self.check_generation(generation).is_err() {
            return;
        }
        let mut state = self.edit();
        let mut pending = state.pending.take().unwrap();
        state.interrupted = Some(generation);
        state.status.error = Some(error);
        state.status.flags |= 2;
        // An interrupted base is a complete, renderable mesh with no splits.
        let outstanding = if let Some(base) = &state.active {
            state.source = Some(Rc::new(DetailSource {
                splits: vec![],
                faces: vec![base.face_count()],
                base_vertices: base.vertex_count(),
            }));
            state.min_render = 0.;
            state.status.flags |= 16;
            2
        } else {
            3
        };
        self.touch();
        let events = std::mem::take(&mut pending.events);
        drop(state);
        drop(pending);
        // Cancellation and each signal may start a newer generation.
        for event in events {
            if self.data().interrupted != Some(generation) {
                break;
            }
            if event.flags & outstanding != 0 {
                (event.signal)(event.event);
            }
        }
    }
    pub(super) fn subscribe(
        &self,
        event: EventHandle,
        flags: u32,
        signal: Rc<dyn Fn(EventHandle)>,
    ) -> Result<()> {
        if flags == 0 || flags & !3 != 0 || event.0 == 0 {
            return Err(Error::BAD_VALUE);
        }
        let generation = self.data().pending.as_ref().map(|p| p.generation);
        if let Some(generation) = generation {
            self.register_events(generation, event, flags, 0, move |e| signal(e))
        } else {
            self.edit().armed.push(Registration {
                event,
                flags,
                signal,
            });
            Ok(())
        }
    }
    pub fn register_events(
        &self,
        generation: LoadGeneration,
        event: EventHandle,
        flags: u32,
        reserved: u32,
        signal: impl Fn(EventHandle) + 'static,
    ) -> Result<()> {
        self.check_generation(generation)?;
        if reserved != 0 || flags == 0 || flags & !3 != 0 || event.0 == 0 {
            return Err(Error::BAD_VALUE);
        }
        let ready = self.load_status().flags & 4 != 0 && flags & 1 != 0;
        let signal: Rc<dyn Fn(EventHandle)> = Rc::new(signal);
        self.edit()
            .pending
            .as_mut()
            .unwrap()
            .events
            .push(Registration {
                event,
                flags,
                signal: signal.clone(),
            });
        if ready {
            signal(event)
        }
        Ok(())
    }
    fn signal(&self, generation: LoadGeneration, flags: u32) {
        let signals: Vec<_> = self
            .data()
            .pending
            .iter()
            .flat_map(|p| &p.events)
            .filter(|e| e.flags & flags != 0)
            .map(|e| (e.event, e.signal.clone()))
            .collect();
        for (event, signal) in signals {
            if self.header(generation).is_err() {
                break;
            }
            signal(event)
        }
    }
    pub fn load_base_x(
        &self,
        generation: LoadGeneration,
        bytes: &[u8],
        files: &mut impl xfile::Files,
    ) -> Result<()> {
        let header = self.header(generation)?;
        if bytes.len() != header.base_bytes as usize {
            return Err(Error::BAD_PM_DATA);
        }
        let file = self
            .factory()
            .load(
                xfile::Source::Memory(bytes),
                xfile::Selection::All,
                2,
                files,
            )
            .map_err(pm_error)?;
        self.header(generation)?;
        let scene = file.root.scene(1)?;
        let [g] = scene.geometry.as_slice() else {
            return Err(Error::BAD_PM_DATA);
        };
        if !scene.callbacks.is_empty() || g.world != IDENTITY {
            return Err(Error::BAD_PM_DATA);
        }
        self.commit_base(generation, &g.mesh)
    }
    pub fn commit_base(&self, generation: LoadGeneration, base: &Mesh) -> Result<()> {
        let h = self.header(generation)?;
        self.factory().owns(base)?;
        if self.data().active.is_some()
            || base.vertex_count() > h.vertices as usize
            || base.face_count() > h.faces as usize
            || base.face_count() == 0
            || !base.submeshes().is_empty()
            || base
                .data()
                .faces
                .iter()
                .any(|f| f.data().corners.len() != 3)
            || base.data().positions.iter().any(|&p| !h.contains(p))
        {
            return Err(Error::BAD_PM_DATA);
        }
        let m = base.create_mesh()?;
        m.edit().quality = self.data().quality;
        m.take_changes();
        let mut d = self.edit();
        d.status.flags |= 4;
        if d.min_render == 0. {
            d.status.flags |= 16;
        }
        d.status.vertices = m.vertex_count() as u32;
        d.status.faces = m.face_count() as u32;
        d.status.loaded_bytes = h.base_bytes;
        d.active = Some(m);
        self.touch();
        drop(d);
        self.signal(generation, 1);
        Ok(())
    }
    pub fn complete(&self, generation: LoadGeneration, splits: Vec<VertexSplit>) -> Result<()> {
        self.finish(
            generation,
            splits
                .into_iter()
                .map(|split| Refinement { split, fan: None })
                .collect(),
        )
    }
    pub(super) fn finish(&self, generation: LoadGeneration, splits: Vec<Refinement>) -> Result<()> {
        let h = self.header(generation)?;
        let base = self.data().active.clone().ok_or(Error::NOT_DONE_YET)?;
        if self.data().source.is_some() || splits.len() != h.vertices as usize - base.vertex_count()
        {
            return Err(Error::BAD_PM_DATA);
        }
        let staging = base.create_mesh()?;
        let mut faces = vec![base.face_count()];
        for split in &splits {
            if !h.contains(split.split.position) {
                return Err(Error::BAD_PM_DATA);
            }
            split.apply(&staging).map_err(pm_error)?;
            faces.push(staging.face_count());
        }
        if staging.face_count() != h.faces as usize {
            return Err(Error::BAD_PM_DATA);
        }
        let requested = self.data().pending.as_ref().unwrap().requested;
        let level = requested.map_or(0, |r| r.level(base.vertex_count(), &faces));
        if level != 0 {
            for split in splits[level..].iter().rev() {
                split.revert(&staging)?;
            }
        }
        let mut d = self.edit();
        if level != 0 {
            d.active = Some(staging);
            d.detail = level;
        }
        d.source = Some(Rc::new(DetailSource {
            splits,
            faces,
            base_vertices: base.vertex_count(),
        }));
        d.status.loaded_bytes = h.total_bytes;
        d.status.vertices = h.vertices;
        d.status.faces = h.faces;
        d.status.flags |= 8 | 16;
        let cancel = d.pending.as_mut().unwrap().cancel.take();
        self.touch();
        drop(d);
        drop(cancel);
        self.signal(generation, 2);
        if self.header(generation).is_ok() {
            let finished = self.edit().pending.take();
            drop(finished)
        }
        Ok(())
    }
    pub fn abort(&self, flags: u32) -> Result<()> {
        if flags != 0 {
            return Err(Error::BAD_VALUE);
        }
        let d = self.data();
        if d.status.flags & 8 != 0 {
            return Err(Error::BAD_OBJECT);
        }
        let generation = d.pending.as_ref().ok_or(Error::NOT_DONE_YET)?.generation;
        drop(d);
        self.fail_load(generation, Error::LOAD_ABORTED);
        Ok(())
    }
    pub(super) fn active_mesh(&self) -> Result<Mesh> {
        let d = self.data();
        d.active
            .clone()
            .ok_or(d.status.error.unwrap_or(Error::NOT_DONE_YET))
    }
    fn source(&self) -> Result<Rc<DetailSource>> {
        let d = self.data();
        d.source
            .clone()
            .ok_or(d.status.error.unwrap_or(Error::NOT_DONE_YET))
    }
    pub fn create_mesh(&self) -> Result<Mesh> {
        self.active_mesh()?.create_mesh()
    }
    pub fn duplicate(&self) -> Result<Self> {
        let source = self.source()?;
        self.factory().object(
            Class::ProgressiveMesh,
            ProgressiveData {
                pending: None,
                interrupted: None,
                armed: vec![],
                quality: self.data().quality,
                status: self.load_status(),
                source: Some(source),
                active: Some(self.create_mesh()?),
                detail: self.data().detail,
                min_render: self.data().min_render,
            },
        )
    }
    pub fn vertex_range(&self) -> Result<RangeInclusive<usize>> {
        let d = self.data();
        if d.source.is_none()
            && let Some(h) = d.pending.as_ref().and_then(|p| p.header)
        {
            return Ok(self.active_mesh()?.vertex_count()..=h.vertices as usize);
        }
        let s = self.source()?;
        Ok(s.base_vertices..=s.base_vertices + s.splits.len())
    }
    pub fn face_range(&self) -> Result<RangeInclusive<usize>> {
        let d = self.data();
        if d.source.is_none()
            && let Some(h) = d.pending.as_ref().and_then(|p| p.header)
        {
            return Ok(self.active_mesh()?.face_count()..=h.faces as usize);
        }
        let s = self.source()?;
        Ok(s.faces[0]..=*s.faces.last().unwrap())
    }
    pub fn counts(&self) -> Result<(usize, usize)> {
        let m = self.active_mesh()?;
        Ok((m.vertex_count(), m.face_count()))
    }
    pub fn bounds(&self) -> Result<Bounds> {
        self.active_mesh()?.bounds().ok_or(Error::BOX_NOT_SET)
    }
    pub fn take_changes(&self) -> Result<Changes> {
        Ok(self.active_mesh()?.take_changes())
    }
    pub fn detail(&self) -> Result<f32> {
        if self.data().active.is_some() && self.data().source.is_none() {
            return Ok(0.);
        }
        let s = self.source()?;
        Ok(if s.splits.is_empty() {
            1.
        } else {
            self.data().detail as f32 / s.splits.len() as f32
        })
    }
    pub fn quality(&self) -> u32 {
        self.data().quality.unwrap_or(0x89)
    }
    pub fn set_quality(&self, value: u32) -> Result<()> {
        if value & 7 > 2 || (value >> 3) & 7 > 1 || value >> 6 > 2 {
            return Err(Error::BAD_VALUE);
        }
        let mut state = self.edit();
        state.quality = Some(value);
        if let Some(mesh) = &state.active {
            mesh.edit().quality = Some(value);
        }
        self.touch();
        Ok(())
    }
    pub fn set_min_render_detail(&self, value: f32) -> Result<()> {
        if !(0. ..=1.).contains(&value) {
            return Err(Error::BAD_VALUE);
        }
        let mut d = self.edit();
        d.min_render = value;
        if d.active.is_some() && d.pending.is_some() && d.source.is_none() {
            if value == 0. {
                d.status.flags |= 16;
            } else {
                d.status.flags &= !16;
            }
        }
        self.touch();
        Ok(())
    }
    pub fn set_detail(&self, value: f32) -> Result<()> {
        if !(0. ..=1.).contains(&value) {
            return Err(Error::BAD_VALUE);
        }
        let source = self.source()?;
        self.apply_detail((value * source.splits.len() as f32).round() as usize)
    }
    pub fn set_vertex_detail(&self, value: usize) -> Result<()> {
        let range = self.vertex_range()?;
        if !range.contains(&value) {
            return Err(Error::BAD_VALUE);
        }
        self.apply_detail(value - range.start())
    }
    pub fn set_face_detail(&self, value: usize) -> Result<()> {
        if !self.face_range()?.contains(&value) {
            return Err(Error::BAD_VALUE);
        }
        self.apply_detail(self.source()?.faces.partition_point(|&v| v <= value) - 1)
    }
    fn apply_detail(&self, level: usize) -> Result<()> {
        let source = self.source()?;
        let m = self.active_mesh()?;
        let from = self.data().detail;
        if from == level {
            return Ok(());
        }
        if level > source.splits.len() {
            return Err(Error::BAD_VALUE);
        }
        if level > from {
            for i in from..level {
                if let Err(e) = source.splits[i].apply(&m) {
                    for j in (from..i).rev() {
                        source.splits[j].revert(&m)?
                    }
                    return Err(e);
                }
            }
        } else {
            for i in (level..from).rev() {
                source.splits[i].revert(&m)?
            }
        }
        self.edit().detail = level;
        self.touch();
        Ok(())
    }
}
