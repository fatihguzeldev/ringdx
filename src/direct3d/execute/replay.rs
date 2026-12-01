use super::decode::{DrawRun, Operation};
use super::{ExecuteBuffer, ExecuteRuntime, ExecuteStatus};
use crate::direct3d as d3d;
use crate::direct3d::draw::{Packet, transform_for};
use crate::direct3d::vertex::{InputVertex, VertexFormat};
use crate::direct3d::{
    Device, Direct3dError as E, FVF_LVERTEX, FVF_TLVERTEX, FVF_VERTEX, Matrix, Primitive,
    ViewportObject,
};
use crate::graphics::{Cull, Rect, Renderer};
use std::collections::BTreeMap;

// Host-side preparation and CPU-visible picking must remain bounded even when
// small process, point or span records repeatedly reference the complete vertex array.
const MAX_PREPARED_VERTICES: usize = 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PickRecord {
    pub opcode: u8,
    pub instruction_offset: u32,
    pub depth: f32,
}
// Draw packets stay contiguous. A texture load records the number of draws
// that must precede it, including when a blocked load resumes on a later call.
pub(super) struct Execution {
    draws: Vec<Packet>,
    loads: Vec<(usize, d3d::texture::Load)>,
    next_draw: usize,
    next_load: usize,
    writes: std::collections::BTreeSet<d3d::Key>,
    picks: Vec<PickRecord>,
    status: ExecuteStatus,
    processed: u64,
    values: d3d::Values,
    matrices: BTreeMap<u32, Matrix>,
}
impl Device {
    pub fn execute(
        &mut self,
        r: &mut impl Renderer,
        buffer: &mut ExecuteBuffer,
        viewport: &ViewportObject,
    ) -> d3d::Result<()> {
        self.execute_with_flags(r, buffer, viewport, 1)
    }

    pub fn execute_with_flags(
        &mut self,
        r: &mut impl Renderer,
        buffer: &mut ExecuteBuffer,
        viewport: &ViewportObject,
        flags: u32,
    ) -> d3d::Result<()> {
        let clipped = match flags {
            1 => true,
            2 => false,
            _ => return Err(E::INVALID_PARAMETERS),
        };
        if !self.scene {
            return Err(E::NOT_IN_SCENE);
        }
        let mut run = match buffer.pending.take() {
            Some((dev, vp, mode, run)) if (dev, vp, mode) == (self.id, viewport.id, flags) => run,
            Some(other) => {
                buffer.pending = Some(other);
                return Err(E::INVALID_PARAMETERS);
            }
            None => self.plan_execute(buffer, viewport, clipped, None)?,
        };
        loop {
            let result = if let Some((at, load)) = run.loads.get_mut(run.next_load)
                && *at == run.next_draw
            {
                load.issue(r).map(|()| run.next_load += 1)
            } else if let Some(packet) = run.draws.get(run.next_draw) {
                self.finish_packet(r, packet, None)
                    .map(|()| run.next_draw += 1)
            } else {
                break;
            };
            if let Err(e) = result {
                if e == E::from(crate::graphics::RenderError::WouldBlock) {
                    buffer.pending = Some((self.id, viewport.id, flags, run));
                }
                return Err(e);
            }
        }
        for k in run.writes {
            self.state.copy_key(&run.values, k);
        }
        self.prune_color_keys();
        for (key, m) in run.matrices {
            if let Some(slot) = self.matrices.get_mut(&key) {
                *slot = m;
            }
        }
        // A suspended execute may resume after a bound handle was changed or
        // deleted. The already accepted draw packets keep their own matrices.
        for (slot, handle) in self.state.matrix_handles.into_iter().enumerate() {
            if let Some(handle) = handle {
                match self.matrices.get(&handle) {
                    Some(&m) => *self.state.matrix(slot as u32 + 1)? = m,
                    None => self.state.matrix_handles[slot] = None,
                }
            }
        }
        self.stats.processed_vertices += run.processed;
        buffer.data.status = run.status;
        Ok(())
    }
    pub fn pick(
        &mut self,
        buffer: &ExecuteBuffer,
        viewport: &ViewportObject,
        rect: Rect,
    ) -> d3d::Result<Vec<PickRecord>> {
        self.picks = self.plan_execute(buffer, viewport, true, Some(rect))?.picks;
        Ok(self.picks.clone())
    }
    pub fn pick_record_count(&self) -> usize {
        self.picks.len()
    }
    pub fn get_pick_records(&self, records: &mut [PickRecord]) -> d3d::Result<usize> {
        let n = self.picks.len();
        if records.len() < n {
            return Err(E::INVALID_PARAMETERS);
        }
        records[..n].copy_from_slice(&self.picks);
        Ok(n)
    }
    fn plan_execute(
        &mut self,
        buffer: &ExecuteBuffer,
        vp: &ViewportObject,
        clipped: bool,
        pick: Option<Rect>,
    ) -> d3d::Result<Execution> {
        if self.version == d3d::Version::V7 {
            return Err(E::NO_INTERFACE);
        }
        if buffer.owner.is_some_and(|id| id != self.id) {
            return Err(E::INVALID_PARAMETERS);
        }
        if buffer.locked {
            return Err(E::EXECUTE_LOCKED);
        }
        if vp.data.borrow().owner != Some(self.id) {
            return Err(E::INVALID_VIEWPORT);
        }
        if self.recording.is_some() || self.pending.is_some() {
            return Err(E::IN_BEGIN);
        }
        let viewport = vp.configured()?;
        let plan = buffer.decoded().map_err(|_| E::EXECUTE_FAILED)?;
        let original = self.state.clone();
        let original_matrices = self.matrices.clone();
        let mut status = buffer.data.status;
        let mut output = vec![None; buffer.data.vertex_count as usize];
        let bytes = &buffer.bytes[plan.vertices.clone()];
        let offset = buffer.data.homogeneous_vertex_offset as usize;
        let homogeneous =
            (clipped && offset != 0).then(|| &buffer.bytes[offset..offset + output.len() * 16]);
        let tl = VertexFormat::new(FVF_TLVERTEX)?;
        let screen_vertex = |n: usize| -> d3d::Result<InputVertex> {
            let native = &bytes[n * 32..n * 32 + 32];
            let Some(h) = homogeneous.map(|h| &h[n * 16..n * 16 + 16]) else {
                return tl.decode_one(native);
            };
            let [flags, hx, hy, hz] = std::array::from_fn(|i| {
                u32::from_le_bytes(h[i * 4..i * 4 + 4].try_into().unwrap())
            });
            // On an inside vertex only the screen entry is significant. A
            // clipped vertex supplies homogeneous xyz; its TL entry supplies RHW.
            if flags == 0 {
                return tl.decode_one(native);
            }
            if flags & !0xfff != 0 {
                return Err(E::INVALID_VERTEX);
            }
            let [hx, hy, hz] = [hx, hy, hz].map(f32::from_bits);
            let rhw = f32::from_le_bytes(native[12..16].try_into().unwrap());
            if rhw == 0. || !rhw.is_finite() {
                return Err(E::INVALID_VERTEX);
            }
            let w = rhw.recip();
            let [x, y] = viewport.project_xy(hx, hy, w);
            let z = viewport.min_depth + (viewport.max_depth - viewport.min_depth) * hz * rhw;
            let mut v: [u8; 32] = native.try_into().unwrap();
            for (dst, value) in v[..12].chunks_exact_mut(4).zip([x * rhw, y * rhw, z]) {
                dst.copy_from_slice(&value.to_le_bytes());
            }
            tl.decode_one(&v)
        };
        let target = self.target.render_image()?;
        let mut draws = Vec::new();
        let mut loads = Vec::new();
        let mut picks = Vec::new();
        let mut processed = 0;
        let mut prepared = 0usize;
        // Validate and plan state changes and work before issuing any GPU commands.
        self.execute_edits = Some(Default::default());
        let outcome = (|| -> d3d::Result<()> {
            let mut pc = 0;
            'stream: while let Some(instruction) = plan.instructions.get(pc) {
                pc += 1;
                for op in &instruction.operations {
                    let count = match op {
                        Operation::ProcessVertices { count, .. } => *count as usize,
                        Operation::Point { count, .. } => usize::from(*count),
                        Operation::Span { count, .. }
                            if self.execute_runtime != ExecuteRuntime::DirectX7 =>
                        {
                            usize::from(*count)
                        }
                        Operation::Line(_) => 2,
                        Operation::Triangle { .. } => 3,
                        _ => 0,
                    };
                    prepared = prepared
                        .checked_add(count)
                        .filter(|&n| n <= MAX_PREPARED_VERTICES)
                        .ok_or(E::OUT_OF_MEMORY)?;
                }
                // Point ranges expand only on a reached instruction, after the
                // prepared-vertex limit has been checked. Lines and triangles
                // reuse the compact mapping retained by the decoded plan.
                let point_run = if pick.is_none()
                    && instruction.operations.len() > 1
                    && matches!(instruction.operations[0], Operation::Point { .. })
                {
                    DrawRun::new(&instruction.operations, &mut vec![u16::MAX; output.len()])
                } else {
                    None
                };
                if pick.is_none()
                    && let Some(run) = instruction.draw_run.as_ref().or(point_run.as_ref())
                {
                    let vertices = run.sources.iter().map(|&id| {
                        let n = usize::from(id);
                        match output[n] {
                            Some(v) => Ok(v),
                            None => screen_vertex(n),
                        }
                    });
                    draws.push(self.prepare_execute(
                        vp,
                        clipped,
                        run.primitive,
                        vertices,
                        Some(&run.indices),
                    )?);
                    continue;
                }
                let mut flat_group: Option<(u16, bool)> = None;
                for (i, op) in instruction.operations.iter().enumerate() {
                    match *op {
                        Operation::Exit => break 'stream,
                        Operation::Branch {
                            mask,
                            value,
                            negate,
                            target,
                        } if (status.status & mask == value) != negate => {
                            if let Some(next) = target {
                                pc = next;
                                continue 'stream;
                            }
                            break 'stream;
                        }
                        Operation::Branch { .. } => {}
                        Operation::SetStatus(s) => {
                            status.flags |= s.flags;
                            if s.flags & 1 != 0 {
                                status.status = s.status
                            }
                            if s.flags & 2 != 0 {
                                status.extent = s.extent
                            }
                        }
                        Operation::MatrixLoad {
                            destination,
                            source,
                        } => self.update_matrix(destination, self.matrix_value(source)?)?,
                        Operation::MatrixMultiply {
                            destination,
                            left,
                            right,
                        } => self.update_matrix(
                            destination,
                            d3d::transform::multiply(
                                self.matrix_value(left)?,
                                self.matrix_value(right)?,
                            ),
                        )?,
                        Operation::SetTransform { state, matrix } => {
                            self.set_transform(state, self.matrix_value(matrix)?)?;
                            self.state.matrix_handles[state as usize - 1] = Some(matrix);
                        }
                        Operation::SetRender { state, value } => {
                            self.set_render_state(state, value)?
                        }
                        Operation::SetLight { state, value } => {
                            self.set_light_state(state, value)?
                        }
                        Operation::LoadTexture {
                            destination,
                            source,
                        } => {
                            let d = self
                                .textures
                                .get(&destination)
                                .ok_or(E::INVALID_PARAMETERS)?;
                            let s = self.textures.get(&source).ok_or(E::INVALID_PARAMETERS)?;
                            let (di, si) = (d.texture_image()?, s.texture_image()?);
                            if di.width() != si.width()
                                || di.height() != si.height()
                                || di.format() != si.format()
                            {
                                return Err(E::INVALID_PARAMETERS);
                            }
                            let mut load = d3d::texture::Load::plan(d, s, None, [0, 0])?;
                            load.plan_keys(&mut self.execute_edits.as_mut().unwrap().texture_keys);
                            loads.push((draws.len(), load));
                        }
                        Operation::ProcessVertices {
                            flags,
                            first,
                            destination,
                            count,
                        } => {
                            let kind = match flags & 7 {
                                0 => FVF_VERTEX,
                                1 => FVF_LVERTEX,
                                _ => FVF_TLVERTEX,
                            };
                            let fmt = VertexFormat::new(kind)?;
                            let lights = self.lights_for(&self.state, Some(vp));
                            let mut transform =
                                transform_for(&self.state, viewport, &lights, &target);
                            transform.lighting = flags & 7 == 0;
                            let mut extent: Option<[i32; 4]> = None;
                            let mut union = 0;
                            let mut intersection = 0xfff;
                            for n in 0..count as usize {
                                let idx = usize::from(destination) + n;
                                let at = (usize::from(first) + n) * 32;
                                let input = if kind == FVF_TLVERTEX {
                                    screen_vertex(at / 32)?
                                } else {
                                    fmt.decode_one(&bytes[at..at + 32])?
                                };
                                let p = transform.process(input)?;
                                let mut v = p.transformed()?;
                                if flags & 0x10 != 0
                                    && let Some(old) = output[idx]
                                {
                                    let old: InputVertex = old;
                                    v.diffuse = old.diffuse;
                                    v.specular = old.specular;
                                }
                                if flags & 8 != 0 {
                                    let d = d3d::draw::clip_distances(
                                        &self.state,
                                        &p,
                                        viewport,
                                        kind == FVF_TLVERTEX,
                                    );
                                    let mask = d3d::draw::clip_mask(&d);
                                    union |= mask;
                                    intersection &= mask;
                                    let [x, y, ..] = v.position;
                                    let val = [
                                        x.floor() as i32,
                                        y.floor() as i32,
                                        x.ceil() as i32,
                                        y.ceil() as i32,
                                    ];
                                    extent = Some(extent.map_or(val, |e| {
                                        [
                                            e[0].min(val[0]),
                                            e[1].min(val[1]),
                                            e[2].max(val[2]),
                                            e[3].max(val[3]),
                                        ]
                                    }));
                                }
                                output[idx] = Some(v);
                            }
                            if let Some(e) = extent {
                                status.flags |= 3;
                                status.status =
                                    (status.status & !0x00ff_ffff) | union | intersection << 12;
                                status.extent = e
                            }
                            processed += u64::from(count);
                        }
                        Operation::Span { first, count } => {
                            // The opcode was retired in DirectX 6. Earlier runtimes join points on each scanline.
                            if self.execute_runtime == ExecuteRuntime::DirectX7 {
                                continue;
                            }
                            let mut input = Vec::with_capacity(usize::from(count));
                            for (n, vertex) in output
                                .iter()
                                .enumerate()
                                .skip(usize::from(first))
                                .take(usize::from(count))
                            {
                                input.push(match vertex {
                                    Some(v) => *v,
                                    None => screen_vertex(n)?,
                                });
                            }
                            let pixels =
                                span_pixels(&input, viewport, MAX_PREPARED_VERTICES - prepared)?;
                            prepared += pixels.len();
                            for chunk in pixels.chunks(u16::MAX as usize) {
                                let packet = self.prepare_execute(
                                    vp,
                                    clipped,
                                    Primitive::Points,
                                    chunk.iter().copied().map(Ok),
                                    None,
                                )?;
                                if let Some(rect) = pick {
                                    if let Some(depth) = pick_depth(&packet, rect) {
                                        picks.push(PickRecord {
                                            opcode: 13,
                                            instruction_offset: instruction.offset
                                                + 4
                                                + i as u32 * 4,
                                            depth,
                                        });
                                    }
                                } else {
                                    draws.push(packet);
                                }
                            }
                        }
                        Operation::Point { .. }
                        | Operation::Line(_)
                        | Operation::Triangle { .. } => {
                            let (primitive, ids, opcode, stride) = match *op {
                                Operation::Point { first, count } => (
                                    Primitive::Points,
                                    (u32::from(first)..u32::from(first) + u32::from(count))
                                        .map(|v| v as u16)
                                        .collect::<Vec<_>>(),
                                    1,
                                    4,
                                ),
                                Operation::Line(v) => (Primitive::Lines, v.to_vec(), 2, 4),
                                Operation::Triangle { indices, .. } => {
                                    (Primitive::Triangles, indices.to_vec(), 3, 8)
                                }
                                _ => unreachable!(),
                            };
                            let verts = ids
                                .iter()
                                .map(|&idx| {
                                    let n = usize::from(idx);
                                    if let Some(v) = output[n] {
                                        Ok(v)
                                    } else {
                                        screen_vertex(n)
                                    }
                                })
                                .collect::<d3d::Result<Vec<_>>>()?;
                            let mut packet = self.prepare_execute(
                                vp,
                                clipped,
                                primitive,
                                verts.iter().copied().map(Ok),
                                None,
                            )?;
                            if let Operation::Triangle { flags, .. } = *op {
                                let flag = flags & 31;
                                if (1..30).contains(&flag) {
                                    let visible = triangle_visible(&packet);
                                    flat_group = Some((flag, visible));
                                } else if let Some((remaining, show)) = flat_group {
                                    if show {
                                        packet.settings.state.cull = Cull::None;
                                    } else {
                                        packet.indices.clear();
                                    }
                                    flat_group = (remaining > 1).then_some((remaining - 1, show));
                                }
                            }
                            if let Some(rect) = pick {
                                if let Some(depth) = pick_depth(&packet, rect) {
                                    picks.push(PickRecord {
                                        opcode,
                                        instruction_offset: instruction.offset
                                            + 4
                                            + i as u32 * stride,
                                        depth,
                                    });
                                }
                            } else {
                                draws.push(packet)
                            }
                        }
                    }
                }
            }
            Ok(())
        })();
        let values = std::mem::replace(&mut self.state, original);
        let mut matrices = std::mem::replace(&mut self.matrices, original_matrices);
        matrices.retain(|k, m| self.matrices.get(k) != Some(m));
        let writes = self.execute_edits.take().unwrap().state;
        self.prune_color_keys();
        outcome?;
        Ok(Execution {
            draws,
            loads,
            next_draw: 0,
            next_load: 0,
            writes,
            picks,
            status,
            processed,
            values,
            matrices,
        })
    }
}
// IDirect3DDevice::Pick uses only the upper-left point of its rectangle.
fn pick_depth(p: &Packet, rect: Rect) -> Option<f32> {
    let screen = |i: u32| {
        let [x, y, z, w] = p.vertices[i as usize].clip_position;
        [
            ((x / w + 1.) * p.target.width() as f32 - 1.) * 0.5,
            ((1. - y / w) * p.target.height() as f32 - 1.) * 0.5,
            z / w,
        ]
    };
    let arity = match p.primitive {
        Primitive::Points => 1,
        Primitive::Lines => 2,
        _ => 3,
    };
    let mut closest: Option<f32> = None;
    for ids in p.indices.chunks_exact(arity) {
        let mut v: Vec<_> = ids.iter().map(|&i| screen(i)).collect();
        if arity == 3 {
            let [a, b, c] = [v[0], v[1], v[2]];
            let winding = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
            if winding == 0.
                || matches!(
                    (p.settings.state.cull, winding > 0.),
                    (Cull::Clockwise, true) | (Cull::CounterClockwise, false)
                )
            {
                continue;
            }
        }
        for (axis, limit, sign) in [
            (0, rect.left as f32, 1.),
            (1, rect.top as f32, 1.),
            (0, rect.left as f32, -1.),
            (1, rect.top as f32, -1.),
        ] {
            let input = std::mem::take(&mut v);
            let Some(&last) = input.last() else { break };
            let mut a = last;
            for b in input {
                let (x, y) = ((a[axis] - limit) * sign, (b[axis] - limit) * sign);
                if (x < 0.) != (y < 0.) {
                    let t = x / (x - y);
                    v.push(std::array::from_fn(|i| a[i] + t * (b[i] - a[i])))
                }
                if y >= 0. {
                    v.push(b)
                }
                a = b;
            }
        }
        if let Some(z) = v.iter().map(|v| v[2]).reduce(f32::min) {
            closest = Some(closest.map_or(z, |x| x.min(z)))
        }
    }
    closest
}

fn triangle_visible(p: &Packet) -> bool {
    p.indices.chunks_exact(3).any(|idx| {
        let [a, b, c] = [idx[0], idx[1], idx[2]].map(|i| {
            let [x, y, _, w] = p.vertices[i as usize].clip_position;
            [x / w, -y / w]
        });
        let area = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
        area != 0.
            && !matches!(
                (p.settings.state.cull, area > 0.),
                (Cull::Clockwise, true) | (Cull::CounterClockwise, false)
            )
    })
}

fn span_pixels(
    input: &[InputVertex],
    vp: d3d::Viewport,
    budget: usize,
) -> d3d::Result<Vec<InputVertex>> {
    let mut out = Vec::new();
    let mut previous: Option<InputVertex> = None;
    for &b in input {
        let [x, y, ..] = b.position;
        if x.fract() != 0. || y.fract() != 0. {
            return Err(E::UNSUPPORTED);
        }
        if y < vp.y as f32 || y >= (vp.y + vp.height) as f32 {
            previous = Some(b);
            continue;
        }
        let a = previous.filter(|a| a.position[1] == y);
        previous = Some(b);
        let begin = vp.x as i64;
        let end = (vp.x + vp.width - 1) as i64;
        let to = x as i64;
        let Some(a) = a else {
            if (begin..=end).contains(&to) {
                if out.len() == budget {
                    return Err(E::OUT_OF_MEMORY);
                }
                out.push(b);
            }
            continue;
        };
        let from = a.position[0] as i64;
        if from == to {
            continue;
        }
        let dir = if from < to { 1 } else { -1 };
        let start = from.saturating_add(dir);
        let (left, right) = (start.min(to).max(begin), start.max(to).min(end));
        if left > right {
            continue;
        }
        let count = (right - left + 1) as usize;
        if count > budget - out.len() {
            return Err(E::OUT_OF_MEMORY);
        }
        out.try_reserve(count).map_err(|_| E::OUT_OF_MEMORY)?;
        for i in 0..count {
            let x = if dir > 0 {
                left + i as i64
            } else {
                right - i as i64
            };
            let t = (x as f32 - a.position[0]) / (b.position[0] - a.position[0]);
            let interpolate = |x: f32, y: f32, t: f32| x + (y - x) * t;
            let rhw = interpolate(a.position[3], b.position[3], t);
            if rhw == 0. {
                return Err(E::INVALID_VERTEX);
            }
            let q = t * b.position[3] / rhw;
            let mix =
                |a: [f32; 4], b: [f32; 4]| std::array::from_fn(|i| interpolate(a[i], b[i], q));
            let mut v = b;
            v.position = [
                x as f32,
                y,
                interpolate(a.position[2], b.position[2], t),
                rhw,
            ];
            v.diffuse = Some(mix(
                a.diffuse.unwrap_or([1.; 4]),
                b.diffuse.unwrap_or([1.; 4]),
            ));
            v.specular = Some(mix(
                a.specular.unwrap_or([0.; 4]),
                b.specular.unwrap_or([0.; 4]),
            ));
            v.texcoords = std::array::from_fn(|i| mix(a.texcoords[i], b.texcoords[i]));
            out.push(v);
        }
    }
    Ok(out)
}
