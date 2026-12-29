//! D3DRMProgressiveMesh calls. The host schedules work but cannot retain
//! guest pointers to a filename, selector or memory descriptor between turns.
use super::super::progressive::Refinement;
use super::*;
use std::io::Read;

struct Source {
    reader: Box<dyn Read>,
    selection: load::Selector,
    texture: load::Callback,
    bytes: Vec<u8>,
}
enum Stage {
    Reading(Source),
    Finish(Vec<Refinement>),
}
/// A single-use host continuation. Aborting or replacing a load drops its
/// stream and staged splits immediately, including work the host still holds.
pub struct ProgressiveLoad {
    target: Weak<Entry<ProgressiveData>>,
    generation: LoadGeneration,
    stage: Rc<RefCell<Option<Stage>>>,
}

impl Source {
    fn base(
        self,
        p: &Process,
        h: &mut impl Host,
        mesh: &ProgressiveMesh,
        generation: LoadGeneration,
    ) -> Result<Vec<Refinement>> {
        let selection = self.selection.selection();
        let bytes = if self.bytes.starts_with(b"xof ") {
            xfile::pm_payload(&self.bytes, selection)?
        } else if matches!(
            selection,
            xfile::Selection::All | xfile::Selection::First | xfile::Selection::Position(0)
        ) {
            self.bytes
        } else {
            return Err(Error::NOT_FOUND);
        };
        let factory = mesh.factory();
        mesh.stream_base(generation, &bytes, &mut self.texture.files(p, h, &factory))
    }
    fn start(
        mut self,
        p: &Process,
        h: &mut impl Host,
        mesh: &ProgressiveMesh,
        deferred: bool,
    ) -> Result<()> {
        if !deferred {
            let generation = mesh.begin_native_load(|| {})?;
            let result = (|| {
                self.bytes = xfile::read(self.reader.as_mut()).map_err(|_| Error::BAD_PM_DATA)?;
                mesh.check_generation(generation)?;
                let splits = self.base(p, h, mesh, generation)?;
                mesh.finish(generation, splits)
            })();
            if let Err(e) = result {
                mesh.fail_load(generation, e);
            }
            return result;
        }
        let stage = Rc::new(RefCell::new(Some(Stage::Reading(self))));
        let lease = stage.clone();
        let generation = mesh.begin_native_load(move || {
            lease.borrow_mut().take();
        })?;
        let request = ProgressiveLoad {
            target: Rc::downgrade(&mesh.0),
            generation,
            stage,
        };
        let result = h.schedule_progressive(request);
        if let Err(e) = result {
            mesh.fail_load(generation, e);
        }
        result
    }
}
impl Process {
    /// Process at most one stream read, publish the base, or finish the load.
    /// No RefCell guard crosses a stream read, callback, host queue or signal.
    pub fn resume_progressive(&self, h: &mut impl Host, load: ProgressiveLoad) -> Result<()> {
        let mesh = Object(
            load.target.upgrade().ok_or(Error::LOAD_ABORTED)?,
            Version::V1,
        );
        let generation = load.generation;
        mesh.check_generation(generation)?;
        let stage = load.stage.borrow_mut().take().ok_or(Error::LOAD_ABORTED)?;
        let result = (|| {
            let next = match stage {
                Stage::Reading(mut source) => {
                    let start = source.bytes.len();
                    let size = (xfile::MAX_BYTES + 1 - start).min(64 * 1024);
                    source.bytes.try_reserve(size)?;
                    source.bytes.resize(start + size, 0);
                    let n = source
                        .reader
                        .read(&mut source.bytes[start..])
                        .map_err(|_| Error::BAD_PM_DATA)?;
                    mesh.check_generation(generation)?;
                    if n > size || start + n > xfile::MAX_BYTES {
                        return Err(Error::BAD_PM_DATA);
                    }
                    source.bytes.truncate(start + n);
                    if n == 0 {
                        Stage::Finish(source.base(self, h, &mesh, generation)?)
                    } else {
                        Stage::Reading(source)
                    }
                }
                Stage::Finish(splits) => return mesh.finish(generation, splits),
            };
            mesh.check_generation(generation)?;
            *load.stage.borrow_mut() = Some(next);
            h.schedule_progressive(load)
        })();
        if let Err(e) = result {
            mesh.fail_load(generation, e);
        }
        result
    }

    pub(super) fn progressive(
        &self,
        h: &mut impl Host,
        mesh: &ProgressiveMesh,
        slot: usize,
        args: &[u64],
    ) -> Result<u64> {
        if matches!(slot, 24 | 25) {
            let status = mesh.load_status();
            if status.error == Some(Error::LOAD_ABORTED) && status.flags & 4 == 0 {
                return Err(Error::NOT_ENOUGH_DATA);
            }
        }
        match (slot, args) {
            (11, &[src, object, flags, callback, ctx]) => {
                let flags = flags as u32;
                let source = Source {
                    selection: load::Selector::read(h, object, flags & !0x400)?,
                    reader: load::reader(h, src, flags)?,
                    texture: load::Callback::new(callback, ctx, Version::V1),
                    bytes: vec![],
                };
                source.start(self, h, mesh, flags & 0x400 != 0)?;
            }
            (12, &[out]) => {
                if u32::from_le_bytes(read(h, out)?) != 32 {
                    return Err(Error::BAD_VALUE);
                }
                let status = mesh.load_status();
                let result = status.error.map_or(0, |e| e.0);
                let words = [
                    32,
                    status.total_bytes,
                    status.base_bytes,
                    status.loaded_bytes,
                    status.vertices,
                    status.faces,
                    result,
                    status.flags,
                ];
                return write(h, out, words.map(u32::to_le_bytes).as_flattened());
            }
            (13, &[value]) => mesh.set_min_render_detail(float(value))?,
            (14, &[flags]) => mesh.abort(flags as u32)?,
            (15 | 16, &[out]) => {
                let (vertices, faces) = mesh.counts()?;
                let value = if slot == 15 { faces } else { vertices };
                return write(h, out, &(value as u32).to_le_bytes());
            }
            (17, &[count]) => mesh.request(Requested::Faces(count as u32 as usize))?,
            (18, &[count]) => mesh.request(Requested::Vertices(count as u32 as usize))?,
            (19 | 20, &[lo, hi]) => {
                if lo == 0 || hi == 0 {
                    return Err(POINTER);
                }
                let range = if slot == 19 {
                    mesh.face_range()?
                } else {
                    mesh.vertex_range()?
                };
                let (a, b) = range.into_inner();
                h.publish(&[
                    Write::Bytes(lo, &(a as u32).to_le_bytes()),
                    Write::Bytes(hi, &(b as u32).to_le_bytes()),
                ])?;
            }
            (21, &[out]) => return write(h, out, &mesh.detail()?.to_le_bytes()),
            (22, &[value]) => mesh.request(Requested::Fraction(float(value)))?,
            (23, &[handle, flags, reserved]) => {
                if reserved != 0
                    || flags == 0
                    || flags & !3 != 0
                    || handle == 0
                    || h.pointer_width() == PointerWidth::Bits32 && handle > u32::MAX as u64
                {
                    return Err(Error::BAD_VALUE);
                }
                let event = EventHandle(handle);
                mesh.subscribe(event, flags as u32, h.progressive_event(event)?)?;
            }
            (24, &[out]) => return self.give(h, out, &mesh.create_mesh()?),
            (25, &[out]) => return self.give(h, out, &mesh.duplicate()?),
            (26, &[out]) => {
                let b = mesh.bounds()?;
                let values = [b.min, b.max].map(|v| v.map(f32::to_le_bytes));
                return write(h, out, values.as_flattened().as_flattened());
            }
            (27, &[q]) => mesh.set_quality(q as u32)?,
            (28, &[out]) => return write(h, out, &mesh.quality().to_le_bytes()),
            _ => return Err(NOT_IMPL),
        }
        Ok(0)
    }
}
