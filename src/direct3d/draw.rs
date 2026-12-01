use super::*;
use crate::graphics::{Draw, DrawState, DrawVertex, Image};
use vertex::{InputVertex, Processed, Transform};

pub(super) struct Texture {
    image: Image,
    palette: Option<Image>,
    coordinates: u32,
    replace_rgb: bool,
    replace_alpha: bool,
}

pub(super) struct Packet {
    pub target: Image,
    pub depth: Option<Image>,
    pub texture: Option<Texture>,
    pub vertices: Vec<DrawVertex>,
    pub indices: Vec<u32>,
    pub state: DrawState,
    pub count: u64,
    pub primitive: Primitive,
}
impl Packet {
    pub fn submit(&self, r: &mut impl Renderer) -> Result<()> {
        if self.indices.is_empty() {
            return Ok(());
        }
        let texture = self
            .texture
            .as_ref()
            .map(|texture| match &texture.palette {
                Some(palette) => r.resolve_indexed(&texture.image, palette),
                None => Ok(texture.image.clone()),
            })
            .transpose()?;
        r.draw(Draw {
            target: &self.target,
            depth: self.depth.as_ref(),
            texture: texture.as_ref(),
            vertices: &self.vertices,
            indices: &self.indices,
            state: self.state,
        })?;
        Ok(())
    }
}
impl Device {
    pub fn render_state(&self, key: u32) -> Result<u32> {
        if !matches!(key,1..=41|43..=60|64..=95|128..=148|151..=152) {
            return Err(Direct3dError::INVALID_PARAMETERS);
        }
        Ok(self.state.render[key as usize])
    }
    pub fn set_render_state(&mut self, key: u32, v: u32) -> Result<()> {
        self.render_state(key)?;
        let valid = match key {
            3 | 44 | 45 => (1..=5).contains(&v),
            7 => v <= 1,
            8 | 9 | 22 => (1..=3).contains(&v),
            17 => (1..=2).contains(&v),
            18 => (1..=6).contains(&v),
            19 => (1..=13).contains(&v),
            20 => (1..=11).contains(&v),
            21 => matches!(v, 1..=4 | 7 | 8),
            23 | 25 | 53..=56 => (1..=8).contains(&v),
            35 | 140 => v <= 3,
            36..=38 | 46 => f32::from_bits(v).is_finite(),
            145..=148 => v <= 2,
            151 => v <= 3,
            152 => v < 64,
            _ => true,
        };
        if !valid {
            return Err(Direct3dError::INVALID_PARAMETERS);
        }
        if key == 1 {
            let texture = if v == 0 {
                None
            } else {
                Some(
                    self.textures
                        .get(&v)
                        .ok_or(Direct3dError::INVALID_PARAMETERS)?
                        .clone(),
                )
            };
            self.write(Key::Texture(0)).textures[0] = texture;
        }
        self.write(Key::Render(key)).render[key as usize] = v;
        let mut stage = |k: usize, x| {
            self.write(Key::Stage(0, k as u32)).stages[0][k] = x;
        };
        match key {
            3 => {
                stage(12, v);
                stage(13, v);
                stage(14, v)
            }
            17 => stage(16, v),
            18 => {
                let (min, mip) = [(1, 1), (2, 1), (1, 2), (1, 3), (2, 2), (2, 3)][v as usize - 1];
                stage(17, min);
                stage(18, mip)
            }
            21 => {
                let (rgb, alpha, arg) = match v {
                    1 | 7 => (2, 2, 2),
                    2 => (4, 2, 2),
                    3 => (13, 2, 1),
                    4 => (4, 4, 2),
                    8 => (7, 2, 1),
                    _ => unreachable!(),
                };
                stage(1, rgb);
                stage(4, alpha);
                stage(5, arg)
            }
            43 => stage(15, v),
            44 => stage(13, v),
            45 => stage(14, v),
            46 => stage(19, v),
            49 => stage(21, v),
            _ => {}
        }
        Ok(())
    }
    pub fn stage_state(&self, n: usize, k: u32) -> Result<u32> {
        self.at_least(Version::V3)?;
        if n >= 8 || !(1..=24).contains(&k) {
            return Err(Direct3dError::INVALID_PARAMETERS);
        }
        Ok(self.state.stages[n][k as usize])
    }
    pub fn set_stage_state(&mut self, n: usize, k: u32, v: u32) -> Result<()> {
        self.stage_state(n, k)?;
        let valid = match k {
            1 | 4 => (1..=24).contains(&v),
            2 | 3 | 5 | 6 => v & !0x3f == 0 && (v & 15) <= 5,
            11 => (v & 0xffff) < 8 && v >> 16 <= 3,
            12..=14 => (1..=5).contains(&v),
            16..=18 => v <= 5,
            19 => f32::from_bits(v).is_finite(),
            24 => v & !0x1ff == 0 && (v & 255) <= 4,
            _ => true,
        };
        if !valid {
            return Err(Direct3dError::INVALID_PARAMETERS);
        }
        self.write(Key::Stage(n, k)).stages[n][k as usize] = v;
        if k == 12 {
            for i in [13, 14] {
                self.write(Key::Stage(n, i)).stages[n][i as usize] = v;
            }
        }
        Ok(())
    }
    fn texture_mode(&self, state: &Values) -> Result<Option<Texture>> {
        let stage = &state.stages[0];
        if stage[1] == 1 {
            return Ok(None);
        }
        let Some(t) = state.textures[0].as_ref() else {
            return Ok(None);
        };
        if state.stages[1][1] != 1
            || state.render[41] != 0
            || !matches!(stage[1], 2 | 4)
            || !matches!(stage[4], 2 | 4)
            || stage[2] != 2
            || stage[3] != 1
            || stage[5] != 2
            || stage[6] != 1
            || stage[13] != 1
            || stage[14] != 1
            || stage[16] != 1
            || stage[17] != 1
            || stage[18] != 1
            || !matches!(stage[24], 0 | 2)
        {
            return Err(Direct3dError::UNSUPPORTED);
        }
        let image = t.texture_image()?;
        let palette = if image.format() == PixelFormat::Index8 {
            Some(t.palette()?.image().clone())
        } else {
            None
        };
        Ok(Some(Texture {
            image,
            palette,
            coordinates: stage[11],
            replace_rgb: stage[1] == 2,
            replace_alpha: stage[4] == 2,
        }))
    }
    pub fn validate_device(&self) -> Result<u32> {
        self.state.pipeline(DrawTopology::TriangleList)?;
        let target = self.target.render_image()?;
        if self.state.render[7] != 0 && self.target.depth_image()?.is_none() {
            return Err(Direct3dError::DEPTH_MISSING);
        }
        if self
            .texture_mode(&self.state)?
            .is_some_and(|t| t.image.id() == target.id())
        {
            return Err(Direct3dError::CONFLICTING_RENDER_STATE);
        }
        Ok(1)
    }
    pub(super) fn lights_for(&self, state: &Values, object: Option<&ViewportObject>) -> Vec<Light> {
        if let Some(v) = object {
            return v.data.borrow().lights.iter().map(|x| x.1).collect();
        }
        state
            .enabled
            .iter()
            .filter_map(|n| state.lights.get(n).copied())
            .collect()
    }
    pub(super) fn prepare(
        &self,
        state: &Values,
        viewport: Viewport,
        object: Option<&ViewportObject>,
        primitive: Primitive,
        inputs: &[InputVertex],
        indices: Option<&[u16]>,
    ) -> Result<Packet> {
        let target = self.target.render_image()?;
        let depth = self.target.depth_image()?;
        if viewport.x + viewport.width > target.width()
            || viewport.y + viewport.height > target.height()
        {
            return Err(Direct3dError::INVALID_VIEWPORT);
        }
        let draw_state = state.pipeline(primitive.topology())?;
        if state.render[7] != 0 && depth.is_none() {
            return Err(Direct3dError::DEPTH_MISSING);
        }
        let texture = self.texture_mode(state)?;
        if texture
            .as_ref()
            .is_some_and(|v| v.image.id() == target.id())
        {
            return Err(Direct3dError::CONFLICTING_RENDER_STATE);
        }
        let (coord, replace_rgb, replace_alpha) = texture
            .as_ref()
            .map(|t| (t.coordinates, t.replace_rgb, t.replace_alpha))
            .unwrap_or((0, false, false));
        let indices = primitive_indices(primitive, inputs.len(), indices)?;
        let per = match primitive.topology() {
            DrawTopology::PointList => 1,
            DrawTopology::LineList => 2,
            DrawTopology::TriangleList => 3,
        };
        let count = (indices.len() / per) as u64;
        let lights = self.lights_for(state, object);
        let transform = transform_for(state, viewport, &lights, &target);
        let mut vertices = Vec::with_capacity(inputs.len());
        let mut distances = Vec::with_capacity(inputs.len());
        for &input in inputs {
            let p = transform.process(input)?;
            let mut vert = p.vertex.draw((coord & 0xffff) as usize);
            if let Some(t) = &texture {
                let mut uv = match coord >> 16 {
                    0 => p.vertex.texcoords[(coord & 0xffff) as usize],
                    _ if input.transformed => return Err(Direct3dError::UNSUPPORTED),
                    1 => [p.view_normal[0], p.view_normal[1], p.view_normal[2], 1.],
                    2 => [
                        p.view_position[0],
                        p.view_position[1],
                        p.view_position[2],
                        1.,
                    ],
                    3 => {
                        let eye = vertex::normalize(p.view_position).map(|x| -x);
                        let n = vertex::normalize(p.view_normal);
                        let d = 2. * vertex::dot(n, eye);
                        [d * n[0] - eye[0], d * n[1] - eye[1], d * n[2] - eye[2], 1.]
                    }
                    _ => return Err(Direct3dError::UNSUPPORTED),
                };
                if !input.transformed && state.stages[0][24] == 2 {
                    if t.coordinates >> 16 == 0 {
                        // The texture matrix uses the first missing component as homogeneous 1.
                        let n = input.texcoord_sizes[(coord & 0xffff) as usize];
                        if n < 4 {
                            uv[3] = 0.;
                            uv[usize::from(n)] = 1.;
                        }
                    }
                    uv = vertex::transform(uv, state.texture_transform[0]);
                }
                vert.texcoord = [uv[0], uv[1]];
            }
            if state.render[28] != 0 {
                let fog = vertex::argb(state.render[34]);
                for (out, &f) in vert.color[..3].iter_mut().zip(fog.iter()) {
                    *out = f + (*out - f) * p.vertex.fog
                }
            }
            if replace_rgb {
                vert.color[..3].fill(1.)
            }
            if replace_alpha {
                vert.color[3] = 1.
            }
            if state.render[29] != 0 && p.vertex.specular[..3].iter().any(|&x| x != 0.) {
                if texture.is_some() {
                    return Err(Direct3dError::UNSUPPORTED);
                }
                for (ch, add) in vert.color[..3].iter_mut().zip(p.vertex.specular) {
                    *ch = (*ch + add).min(1.)
                }
            }
            vertices.push(vert);
            distances.push(clip_distances(state, &p, viewport, input.transformed));
        }
        let indices = clip_indices(&mut vertices, &distances, indices, per);
        Ok(Packet {
            target,
            depth,
            texture,
            vertices,
            indices,
            state: draw_state,
            count,
            primitive,
        })
    }
    pub(super) fn finish_packet(&mut self, r: &mut impl Renderer, p: &Packet) -> Result<()> {
        p.submit(r)?;
        self.stats.draws += 1;
        match p.primitive.topology() {
            DrawTopology::PointList => self.stats.points += p.count,
            DrawTopology::LineList => self.stats.lines += p.count,
            DrawTopology::TriangleList => self.stats.triangles += p.count,
        }
        Ok(())
    }
    fn input_draw(
        &mut self,
        r: &mut impl Renderer,
        primitive: Primitive,
        vertices: &[InputVertex],
        indices: Option<&[u16]>,
    ) -> Result<()> {
        if !self.scene {
            return Err(Direct3dError::NOT_IN_SCENE);
        }
        if self.pending.is_some() {
            return Err(Direct3dError::IN_BEGIN);
        }
        let p = self.prepare(
            &self.state,
            self.viewport(),
            self.current.as_ref(),
            primitive,
            vertices,
            indices,
        )?;
        self.finish_packet(r, &p)
    }
    pub fn draw_legacy(
        &mut self,
        r: &mut impl Renderer,
        p: Primitive,
        kind: VertexType,
        data: &[u8],
        count: usize,
        indices: Option<&[u16]>,
    ) -> Result<()> {
        self.at_least(Version::V2)?;
        self.draw_format(r, p, VertexFormat::new(kind.fvf())?, data, count, indices)
    }
    pub fn draw_primitive(
        &mut self,
        r: &mut impl Renderer,
        p: Primitive,
        fvf: u32,
        data: &[u8],
        count: usize,
        indices: Option<&[u16]>,
    ) -> Result<()> {
        self.at_least(Version::V3)?;
        self.draw_format(r, p, VertexFormat::new(fvf)?, data, count, indices)
    }
    fn draw_format(
        &mut self,
        r: &mut impl Renderer,
        p: Primitive,
        fmt: VertexFormat,
        data: &[u8],
        count: usize,
        indices: Option<&[u16]>,
    ) -> Result<()> {
        let vertices = fmt.decode(data, count, fmt.size())?;
        self.input_draw(r, p, &vertices, indices)
    }
    pub fn draw_strided(
        &mut self,
        r: &mut impl Renderer,
        p: Primitive,
        fvf: u32,
        streams: &StridedVertices,
        count: usize,
        indices: Option<&[u16]>,
    ) -> Result<()> {
        self.at_least(Version::V3)?;
        let vertices = VertexFormat::new(fvf)?.decode_strided(streams, count)?;
        self.input_draw(r, p, &vertices, indices)
    }
    pub fn draw_vertex_buffer(
        &mut self,
        r: &mut impl Renderer,
        p: Primitive,
        buffer: &VertexBuffer,
        first: usize,
        count: usize,
        indices: Option<&[u16]>,
    ) -> Result<()> {
        self.at_least(Version::V3)?;
        let vertices = buffer.decoded()?;
        let end = first
            .checked_add(count)
            .ok_or(Direct3dError::INVALID_VERTEX)?;
        self.input_draw(
            r,
            p,
            vertices
                .get(first..end)
                .ok_or(Direct3dError::INVALID_VERTEX)?,
            indices,
        )
    }
    pub fn begin(&mut self, p: Primitive, kind: VertexType) -> Result<()> {
        self.begin_stream(p, VertexFormat::new(kind.fvf())?, Vec::new(), None)
    }
    pub fn begin_indexed(
        &mut self,
        p: Primitive,
        kind: VertexType,
        data: &[u8],
        count: usize,
    ) -> Result<()> {
        let fmt = VertexFormat::new(kind.fvf())?;
        let len = count
            .checked_mul(fmt.size())
            .ok_or(Direct3dError::INVALID_VERTEX)?;
        let bytes = data.get(..len).ok_or(Direct3dError::INVALID_VERTEX)?;
        fmt.decode(bytes, count, fmt.size())?;
        self.begin_stream(p, fmt, bytes.to_vec(), Some(Vec::new()))
    }
    fn begin_stream(
        &mut self,
        p: Primitive,
        format: VertexFormat,
        data: Vec<u8>,
        indices: Option<Vec<u16>>,
    ) -> Result<()> {
        self.at_least(Version::V2)?;
        if !self.scene {
            return Err(Direct3dError::NOT_IN_SCENE);
        }
        if self.pending.is_some() {
            return Err(Direct3dError::IN_BEGIN);
        }
        self.pending = Some(StreamDraw {
            primitive: p,
            format,
            data,
            indices,
        });
        Ok(())
    }
    pub fn vertex(&mut self, bytes: &[u8]) -> Result<()> {
        let d = self.pending.as_mut().ok_or(Direct3dError::NOT_IN_BEGIN)?;
        if d.indices.is_some()
            || bytes.len() != d.format.size()
            || d.data.len() / d.format.size() >= u16::MAX as usize
        {
            return Err(Direct3dError::INVALID_VERTEX);
        }
        d.format.decode_one(bytes)?;
        d.data.extend_from_slice(bytes);
        Ok(())
    }
    pub fn index(&mut self, n: u16) -> Result<()> {
        let d = self.pending.as_mut().ok_or(Direct3dError::NOT_IN_BEGIN)?;
        if n as usize >= d.data.len() / d.format.size() {
            return Err(Direct3dError::INVALID_VERTEX);
        }
        d.indices
            .as_mut()
            .ok_or(Direct3dError::INVALID_PARAMETERS)?
            .push(n);
        Ok(())
    }
    pub fn end(&mut self, r: &mut impl Renderer) -> Result<()> {
        let d = self.pending.take().ok_or(Direct3dError::NOT_IN_BEGIN)?;
        self.draw_format(
            r,
            d.primitive,
            d.format,
            &d.data,
            d.data.len() / d.format.size(),
            d.indices.as_deref(),
        )
    }
}
pub(super) fn transform_for<'a>(
    s: &'a Values,
    viewport: Viewport,
    lights: &'a [Light],
    target: &Image,
) -> Transform<'a> {
    let r = &s.render;
    Transform {
        world: &s.world,
        view: s.view,
        projection: s.projection,
        viewport,
        width: target.width(),
        height: target.height(),
        lighting: r[137] != 0,
        normalize_normals: r[143] != 0,
        local_viewer: r[142] != 0,
        color_vertex: r[141] != 0,
        material_sources: [145, 146, 147, 148].map(|i| r[i]),
        material: s.material,
        lights,
        ambient: vertex::argb(r[139]),
        fog_mode: r[140],
        fog_start: f32::from_bits(r[36]),
        fog_end: f32::from_bits(r[37]),
        fog_density: f32::from_bits(r[38]),
        range_fog: r[48] != 0,
        blend_weights: r[151] as usize,
        cache: Default::default(),
    }
}
fn primitive_indices(p: Primitive, count: usize, input: Option<&[u16]>) -> Result<Vec<u32>> {
    let ids = match input {
        Some(src) => {
            if src.iter().any(|&n| usize::from(n) >= count) {
                return Err(Direct3dError::INVALID_VERTEX);
            }
            src.iter().copied().map(u32::from).collect()
        }
        None => (0..count as u32).collect::<Vec<_>>(),
    };
    Ok(match p {
        Primitive::Points => ids,
        Primitive::Lines if ids.len() % 2 == 0 => ids,
        Primitive::Triangles if ids.len() % 3 == 0 => ids,
        Primitive::LineStrip => ids.windows(2).flatten().copied().collect(),
        Primitive::TriangleFan => ids
            .get(1..)
            .unwrap_or_default()
            .windows(2)
            .flat_map(|w| [ids[0], w[0], w[1]])
            .collect(),
        Primitive::TriangleStrip => ids
            .windows(3)
            .enumerate()
            .flat_map(|(i, w)| {
                if i % 2 == 0 {
                    [w[0], w[1], w[2]]
                } else {
                    [w[1], w[0], w[2]]
                }
            })
            .collect(),
        _ => return Err(Direct3dError::INVALID_PRIMITIVE),
    })
}
pub(super) fn clip_distances(
    s: &Values,
    p: &Processed,
    v: Viewport,
    transformed: bool,
) -> [f32; 12] {
    let [x, y, z, w] = p.clip;
    let [l, r, b, t] = if transformed {
        [-1., 1., -1., 1.]
    } else {
        v.viewport_bounds()
    };
    let mut d = [1.; 12];
    d[..6].copy_from_slice(&[x - l * w, r * w - x, y - b * w, t * w - y, z, w - z]);
    if !transformed {
        for (i, plane) in s.planes.iter().enumerate() {
            if s.render[152] & (1 << i) != 0 {
                d[6 + i] = plane.iter().zip(p.world_position).map(|(n, x)| n * x).sum();
            }
        }
    }
    d
}
fn clip_indices(
    verts: &mut Vec<DrawVertex>,
    dist: &[[f32; 12]],
    ids: Vec<u32>,
    arity: usize,
) -> Vec<u32> {
    if ids
        .iter()
        .all(|&i| dist[i as usize].iter().all(|&d| d >= 0.))
    {
        return ids;
    }
    let mut out = Vec::new();
    for primitive in ids.chunks_exact(arity) {
        if primitive
            .iter()
            .all(|&i| dist[i as usize].iter().all(|&d| d >= 0.))
        {
            out.extend_from_slice(primitive);
            continue;
        }
        if arity == 1 {
            continue;
        }
        let mut poly: Vec<_> = primitive
            .iter()
            .map(|&id| (verts[id as usize], dist[id as usize]))
            .collect();
        for axis in 0..12 {
            if poly.is_empty() {
                break;
            }
            if arity == 2 {
                let (a, b) = (poly[0], poly[1]);
                let (na, nb) = (a.1[axis] < 0., b.1[axis] < 0.);
                if na && nb {
                    poly.clear()
                } else if na != nb {
                    poly[if na { 0 } else { 1 }] = intersection(a, b, axis)
                }
                continue;
            }
            let input = std::mem::take(&mut poly);
            let mut prev = *input.last().unwrap();
            for curr in input {
                if (prev.1[axis] < 0.) != (curr.1[axis] < 0.) {
                    poly.push(intersection(prev, curr, axis))
                }
                if curr.1[axis] >= 0. {
                    poly.push(curr)
                }
                prev = curr;
            }
        }
        if poly.len() < arity {
            continue;
        }
        let first = verts.len() as u32;
        verts.extend(poly.iter().map(|p| p.0));
        if arity == 2 {
            out.extend([first, first + 1]);
        } else {
            for i in 1..poly.len() as u32 - 1 {
                out.extend([first, first + i, first + i + 1]);
            }
        }
    }
    out
}
fn intersection(
    a: (DrawVertex, [f32; 12]),
    b: (DrawVertex, [f32; 12]),
    axis: usize,
) -> (DrawVertex, [f32; 12]) {
    let t = a.1[axis] / (a.1[axis] - b.1[axis]);
    fn lerp<const N: usize>(a: [f32; N], b: [f32; N], t: f32) -> [f32; N] {
        std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
    }
    (
        DrawVertex {
            clip_position: lerp(a.0.clip_position, b.0.clip_position, t),
            color: lerp(a.0.color, b.0.color, t),
            texcoord: lerp(a.0.texcoord, b.0.texcoord, t),
        },
        lerp(a.1, b.1, t),
    )
}
