mod clip;
mod texture_stage;
use clip::clip_indices;
pub(super) use clip::{clip_distances, clip_mask};
pub(super) mod strided;
mod vertex_buffer;
use super::*;
use crate::graphics::{
    AddressMode, Draw, DrawState, DrawVertex, Image, SamplerState, StageProgram, TextureStage,
};
use transform::{Processed, Transform};
use vertex::InputVertex;

#[derive(Default)]
pub(super) struct Stage {
    first: Option<TextureLevel>,
    rest: Vec<TextureLevel>,
    cube_faces: u8,
    border_color: u32,
    blend_key: bool,

    key: Option<Rc<texture::ColorKey>>,
    bump: Option<crate::graphics::BumpMapping>,
    pub program: StageProgram,
    sampler: SamplerState,
    coordinates: u32,
}
struct TextureLevel {
    image: Image,
    palette: Option<Image>,
    range: Option<(u32, u32)>,
}
pub(super) struct Packet {
    pub target: Image,
    pub depth: Option<Image>,
    pub stages: [Stage; 2],
    pub texture_factor: u32,
    pub fog_color: u32,
    pub stencil_reference: u8,
    pub vertices: Vec<DrawVertex>,
    pub indices: Vec<u32>,
    pub state: DrawState,
    pub count: u64,
    pub primitive: Primitive,
    pub clip: Option<ClipStatus>,
}
enum Geometry<'a> {
    Stream(&'a [DrawVertex], &'a [u32]),
    Resident(&'a Rc<[DrawVertex]>, std::ops::Range<usize>),
}

impl Packet {
    fn geometry_layout(
        &self,
        viewport: Viewport,
        fog: bool,
        clipping: bool,
    ) -> buffer::GeometryLayout {
        buffer::GeometryLayout {
            viewport,
            target_size: [self.target.width(), self.target.height()],
            texcoords: self
                .stages
                .each_ref()
                .map(|s| (s.program.rgb != 0).then_some(s.coordinates)),
            fog,
            clipping,
        }
    }

    fn submit_geometry(
        &self,
        r: &mut impl Renderer,
        geometry: Geometry<'_>,
        readback: &mut Option<Image>,
    ) -> Result<()> {
        *readback = None;
        let (vertices, indices) = match &geometry {
            Geometry::Stream(_, []) => return Ok(()),
            Geometry::Stream(vertices, indices) => (*vertices, *indices),
            Geometry::Resident(storage, range) => (&storage[range.clone()], &[][..]),
        };
        let mut resolved: [Option<Image>; 2] = Default::default();
        let mut coverage: [Option<Image>; 2] = Default::default();
        let mut mips: [Vec<Image>; 2] = Default::default();
        let mut mask_mips: [Vec<Image>; 2] = Default::default();
        for (i, stage) in self.stages.iter().enumerate() {
            for (level, input) in stage.first.iter().chain(&stage.rest).enumerate() {
                let image = &input.image;
                let keyed = stage
                    .key
                    .as_ref()
                    .filter(|_| !stage.blend_key || input.range.is_some())
                    .map(|key| {
                        key.resolve(
                            image,
                            input.palette.as_ref(),
                            input.range,
                            stage.blend_key,
                            readback,
                        )
                    })
                    .transpose()?;
                let color = if let Some(filtered) = keyed.as_ref().filter(|_| stage.blend_key) {
                    filtered.clone()
                } else if let Some(palette) = &input.palette {
                    r.resolve_indexed(image, palette)?
                } else {
                    image.clone()
                };
                let mask = keyed.filter(|_| !stage.blend_key);
                if level == 0 {
                    resolved[i] = Some(color);
                    coverage[i] = mask;
                } else {
                    mips[i].push(color);
                    if let Some(mask) = mask {
                        mask_mips[i].push(mask);
                    }
                }
            }
        }
        let stages = std::array::from_fn(|i| TextureStage {
            image: resolved[i].as_ref(),
            coverage: coverage[i].as_ref(),
            mips: &mips[i],
            coverage_mips: &mask_mips[i],
            cube_faces: self.stages[i].cube_faces,
            border_color: self.stages[i].border_color,
            bump: self.stages[i].bump,
            program: self.stages[i].program,
            sampler: self.stages[i].sampler,
        });
        let draw = Draw {
            target: &self.target,
            depth: self.depth.as_ref(),
            stages,
            texture_factor: self.texture_factor,
            fog_color: self.fog_color,
            stencil_reference: self.stencil_reference,
            vertices,
            indices,
            state: self.state,
        };
        if let Geometry::Resident(data, range) = geometry {
            r.draw_static(draw, data, range.start as u32)?;
        } else {
            r.draw(draw)?;
        }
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
        if key == 144 && self.version != Version::V7 {
            return Err(Direct3dError::UNSUPPORTED);
        }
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
            self.prune_color_keys();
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
            7..=10 | 19 | 22 | 23 => f32::from_bits(v).is_finite(),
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
    fn texture_stages(&self, state: &Values, target: &Image) -> Result<[Stage; 2]> {
        let mut result: [Stage; 2] = Default::default();
        for (i, stage) in state.stages.iter().enumerate() {
            if stage[1] == 1 {
                break;
            }
            let rgb = stage_channel(stage[1], stage[2], stage[3])?;
            if matches!(stage[4], 18..=23) {
                return Err(Direct3dError::UNSUPPORTED);
            }
            let alpha = stage_channel(stage[4], stage[5], stage[6])?;
            let bound = state.textures[i].as_ref();
            let bump = matches!(stage[1], 22 | 23);
            if bump
                && (i != 0
                    || bound.is_none()
                    || state.stages[1][1] == 1
                    || state.textures[1].is_none())
            {
                return Err(Direct3dError::UNSUPPORTED);
            }
            let premodulated =
                i > 0 && (state.stages[i - 1][1] == 17 || state.stages[i - 1][4] == 17);
            let needs_texture = uses_texture(rgb)
                || uses_texture(alpha)
                || (premodulated && bound.is_some())
                || (i == 1 && matches!(state.stages[0][1], 22 | 23));
            if needs_texture && bound.is_none() {
                break;
            }
            if i >= result.len()
                || state.render[4] == 0
                || state.render[128 + i] != 0
                || state.render[5] != 0
                || state.render[6] != 0
                || !matches!(stage[24], 0 | 2 | 3)
                || !matches!(stage[16], 1 | 2)
                || !matches!(stage[17], 1 | 2)
                || !(1..=3).contains(&stage[18])
            {
                return Err(Direct3dError::UNSUPPORTED);
            }
            if let Some(texture) = bound.filter(|_| needs_texture) {
                let format = texture.descriptor().format;
                if bump != format.is_bump()
                    || (stage[1] == 23 && format != PixelFormat::L6V5U5)
                    || (bump
                        && (texture.cube_face_kind().is_some()
                            || state.render[41] != 0 && texture.color_key(true).is_ok()))
                {
                    return Err(Direct3dError::UNSUPPORTED);
                }
            }
            let sampler = SamplerState {
                address_u: address_mode(stage[13])?,
                address_v: address_mode(stage[14])?,
                linear_min: stage[17] == 2,
                linear_mag: stage[16] == 2,
                linear_mip: stage[18] == 3,
            };
            let mut active = Stage {
                bump: bump.then(|| crate::graphics::BumpMapping {
                    matrix: [stage[7], stage[8], stage[9], stage[10]].map(f32::from_bits),
                    luminance_scale: f32::from_bits(stage[22]),
                    luminance_offset: f32::from_bits(stage[23]),
                }),
                sampler,
                border_color: if sampler.border_filter() != 0 {
                    stage[15]
                } else {
                    0
                },
                coordinates: stage[11],
                blend_key: state.render[144] != 0,
                program: StageProgram {
                    rgb,
                    alpha,
                    border_filter: sampler.border_filter(),
                    ..Default::default()
                },
                ..Default::default()
            };
            if let Some(texture) = bound.filter(|_| needs_texture) {
                self.capture_texture(&mut active, texture, target, state, i)?;
            }
            result[i] = active;
        }
        Ok(result)
    }
    pub fn validate_device(&self) -> Result<u32> {
        self.state.pipeline(DrawTopology::TriangleList)?;
        let target = self.target.render_image()?;
        if self.state.render[7] != 0 && self.target.depth_image()?.is_none() {
            return Err(Direct3dError::DEPTH_MISSING);
        }
        if self.state.render[52] != 0
            && self
                .target
                .depth_image()?
                .is_none_or(|z| z.format() != PixelFormat::Z24S8)
        {
            return Err(Direct3dError::STENCIL_MISSING);
        }
        self.texture_stages(&self.state, &target)?;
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
    fn resolve_packet(
        &self,
        state: &Values,
        viewport: Viewport,
        primitive: Primitive,
    ) -> Result<Packet> {
        let target = self.target.render_image()?;
        let depth = self.target.depth_image()?;
        if viewport.width == 0
            || viewport.height == 0
            || viewport.x + viewport.width > target.width()
            || viewport.y + viewport.height > target.height()
        {
            return Err(Direct3dError::INVALID_VIEWPORT);
        }
        let draw_state = state.pipeline(primitive.topology())?;
        if state.render[7] != 0 && depth.is_none() {
            return Err(Direct3dError::DEPTH_MISSING);
        }
        if draw_state.stencil.is_some()
            && depth
                .as_ref()
                .is_none_or(|z| z.format() != PixelFormat::Z24S8)
        {
            return Err(Direct3dError::STENCIL_MISSING);
        }
        let stages = self.texture_stages(state, &target)?;
        Ok(Packet {
            target,
            depth,
            stages,
            texture_factor: state.render[60],
            fog_color: state.render[34],
            stencil_reference: state.render[57] as u8,
            vertices: Vec::new(),
            indices: Vec::new(),
            state: draw_state,
            count: 0,
            primitive,
            clip: None,
        })
    }
    pub(super) fn prepare(
        &self,
        state: &Values,
        viewport: Viewport,
        object: Option<&ViewportObject>,
        primitive: Primitive,
        inputs: impl ExactSizeIterator<Item = Result<InputVertex>>,
        indices: Option<&[u16]>,
    ) -> Result<Packet> {
        let mut packet = self.resolve_packet(state, viewport, primitive)?;
        self.prepare_geometry(&mut packet, state, viewport, object, inputs, indices)?;
        Ok(packet)
    }

    fn clipping_enabled(&self, state: &Values) -> bool {
        self.version != Version::V7 || state.render[136] != 0
    }

    fn prepare_geometry(
        &self,
        packet: &mut Packet,
        state: &Values,
        viewport: Viewport,
        object: Option<&ViewportObject>,
        inputs: impl ExactSizeIterator<Item = Result<InputVertex>>,
        indices: Option<&[u16]>,
    ) -> Result<()> {
        let primitive = packet.primitive;
        let target = &packet.target;
        let stages = &packet.stages;
        let mut indices = primitive_indices(primitive, inputs.len(), indices)?;
        let per = match primitive.topology() {
            DrawTopology::PointList => 1,
            DrawTopology::LineList => 2,
            DrawTopology::TriangleList => 3,
        };
        let count = (indices.len() / per) as u64;
        let lights = self.lights_for(state, object);
        let transform = transform_for(state, viewport, &lights, target);
        let mut vertices = Vec::with_capacity(inputs.len());
        let clipping = self.clipping_enabled(state);
        let mut distances = Vec::with_capacity(if clipping { inputs.len() } else { 0 });
        let update_status = clipping && self.clip.flags & 1 != 0;
        let update_extents =
            self.clip.flags & 6 != 0 && (self.version != Version::V7 || state.render[138] != 0);
        let mut clip =
            ((update_status || update_extents) && !indices.is_empty()).then_some(self.clip);
        for input in inputs {
            let input = input?;
            let p = transform.process(input)?;
            let mut vert = p.vertex.draw(0);
            for (i, stage) in stages
                .iter()
                .enumerate()
                .take_while(|(_, s)| s.program.rgb != 0)
            {
                let coord = stage.coordinates;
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
                        let eye = transform::normalize(p.view_position).map(|x| -x);
                        let n = transform::normalize(p.view_normal);
                        let d = 2. * transform::dot(n, eye);
                        [d * n[0] - eye[0], d * n[1] - eye[1], d * n[2] - eye[2], 1.]
                    }
                    _ => return Err(Direct3dError::UNSUPPORTED),
                };
                if !input.transformed && matches!(state.stages[i][24], 2 | 3) {
                    if coord >> 16 == 0 {
                        // The texture matrix uses the first missing component as homogeneous 1.
                        let n = input.texcoord_sizes[(coord & 0xffff) as usize];
                        if n < 4 {
                            uv[3] = 0.;
                            uv[usize::from(n)] = 1.;
                        }
                    }
                    uv = transform::transform(uv, state.texture_transform[i]);
                }
                vert.texcoord_z[i] = uv[2];
                if i == 0 {
                    vert.texcoord = [uv[0], uv[1]];
                } else {
                    vert.texcoord1 = [uv[0], uv[1]];
                }
            }
            vert.specular_fog[..3].copy_from_slice(&p.vertex.specular[..3]);
            vert.specular_fog[3] = if state.render[28] != 0 {
                p.vertex.fog
            } else {
                1.
            };
            vertices.push(vert);
            if clipping {
                distances.push(clip_distances(state, &p, viewport, input.transformed));
            }
        }
        if update_status && let Some(c) = &mut clip {
            let mut union = 0;
            let mut intersection = 0xfff;
            for &index in &indices {
                let mask = clip_mask(&distances[index as usize]);
                union |= mask;
                intersection &= mask;
            }
            c.status = (c.status & !0x00ff_ffff) | union | (intersection << 12);
        }
        if state.render[9] == 1 && per > 1 {
            for primitive in indices.chunks_exact_mut(per) {
                let first = vertices[primitive[0] as usize];
                for idx in primitive {
                    let mut v = vertices[*idx as usize];
                    v.color = first.color;
                    v.specular_fog[..3].copy_from_slice(&first.specular_fog[..3]);
                    if clipping {
                        distances.push(distances[*idx as usize]);
                    }
                    *idx = vertices.len() as u32;
                    vertices.push(v);
                }
            }
        }
        if clipping {
            indices = clip_indices(&mut vertices, &distances, indices, per);
        }
        if update_extents && let Some(c) = &mut clip {
            // Undo the renderer's half-pixel offset to return legacy screen coordinates.
            let axes = if c.flags & 4 != 0 { 3 } else { 2 };
            for &index in &indices {
                let [x, y, z, w] = vertices[index as usize].clip_position;
                if w != 0. {
                    let screen = [
                        (x / w + 1.) * (target.width() as f32 * 0.5) - 0.5,
                        (1. - y / w) * (target.height() as f32 * 0.5) - 0.5,
                        z / w,
                    ];
                    for (i, &value) in screen[..axes].iter().enumerate() {
                        c.extent[2 * i] = c.extent[2 * i].min(value);
                        c.extent[2 * i + 1] = c.extent[2 * i + 1].max(value);
                    }
                }
            }
        }
        packet.vertices = vertices;
        packet.indices = indices;
        packet.count = count;
        packet.clip = clip;
        Ok(())
    }
    pub(super) fn finish_packet(&mut self, r: &mut impl Renderer, p: &Packet) -> Result<()> {
        p.submit_geometry(
            r,
            Geometry::Stream(&p.vertices, &p.indices),
            &mut self.texture_readback,
        )?;
        self.record_packet(p);
        Ok(())
    }
    fn record_packet(&mut self, p: &Packet) {
        if let Some(clip) = p.clip {
            self.clip = clip;
        }
        self.stats.draws += 1;
        match p.primitive.topology() {
            DrawTopology::PointList => self.stats.points += p.count,
            DrawTopology::LineList => self.stats.lines += p.count,
            DrawTopology::TriangleList => self.stats.triangles += p.count,
        }
    }
    fn input_draw(
        &mut self,
        r: &mut impl Renderer,
        primitive: Primitive,
        vertices: impl ExactSizeIterator<Item = Result<InputVertex>>,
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
        self.draw_format(
            r,
            p,
            VertexFormat::for_version(fvf, self.version)?,
            data,
            count,
            indices,
        )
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
        let vertices = fmt.vertices(data, count, fmt.size())?;
        self.input_draw(r, p, vertices, indices)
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
        self.begin_indexed_format(p, VertexFormat::new(kind.fvf())?, data, count)
    }
    pub(super) fn begin_fvf(&mut self, p: Primitive, fvf: u32) -> Result<()> {
        self.begin_stream(
            p,
            VertexFormat::for_version(fvf, Version::V3)?,
            Vec::new(),
            None,
        )
    }
    pub(super) fn begin_indexed_fvf(
        &mut self,
        p: Primitive,
        fvf: u32,
        data: &[u8],
        count: usize,
    ) -> Result<()> {
        self.begin_indexed_format(p, VertexFormat::for_version(fvf, Version::V3)?, data, count)
    }
    fn begin_indexed_format(
        &mut self,
        p: Primitive,
        fmt: VertexFormat,
        data: &[u8],
        count: usize,
    ) -> Result<()> {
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
        let result = self.draw_format(
            r,
            d.primitive,
            d.format,
            &d.data,
            d.data.len() / d.format.size(),
            d.indices.as_deref(),
        );
        if result == Err(RenderError::WouldBlock.into()) {
            self.pending = Some(d);
        }
        result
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
        ambient: transform::argb(r[139]),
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
            .flat_map(|w| [w[0], w[1], ids[0]])
            .collect(),
        Primitive::TriangleStrip => ids
            .windows(3)
            .enumerate()
            .flat_map(|(i, w)| {
                if i % 2 == 0 {
                    [w[0], w[1], w[2]]
                } else {
                    [w[0], w[2], w[1]]
                }
            })
            .collect(),
        _ => return Err(Direct3dError::INVALID_PRIMITIVE),
    })
}
fn stage_channel(op: u32, a: u32, b: u32) -> Result<u32> {
    if op == 1 {
        return Ok(0);
    }
    if matches!(op, 22 | 23) {
        return Ok(op);
    }
    if !matches!(op, 2..=21 | 24) || [a, b].into_iter().any(|arg| arg & 15 > 4) {
        return Err(Direct3dError::UNSUPPORTED);
    }
    Ok(op | a << 8 | b << 16)
}
fn uses_texture(program: u32) -> bool {
    let op = program & 255;
    (op != 0
        && ((op != 3 && program >> 8 & 15 == 2)
            || (!matches!(op, 2 | 17) && program >> 16 & 15 == 2)))
        || op == 13
        || matches!(op, 15 | 22 | 23)
}
fn address_mode(value: u32) -> Result<AddressMode> {
    match value {
        1 => Ok(AddressMode::Wrap),
        2 => Ok(AddressMode::Mirror),
        3 => Ok(AddressMode::Clamp),
        4 => Ok(AddressMode::Border),
        _ => Err(Direct3dError::UNSUPPORTED),
    }
}
