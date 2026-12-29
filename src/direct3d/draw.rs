mod clip;
mod texture_stage;
use clip::clip_indices;
pub(super) use clip::{clip_distances, clip_mask};
pub(super) mod strided;
mod vertex_buffer;
use super::*;
use crate::graphics::{
    AddressMode, Draw, DrawState, DrawVertex, Image, PreparedDraw, PreparedGeometryId,
    SamplerState, StageProgram, TextureStage,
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
#[derive(Clone, Copy, PartialEq)]
pub(super) struct GeometryLayout {
    pub viewport: Viewport,
    pub target_size: [u32; 2],
    pub texcoords: [Option<u32>; 2],
    pub fog: bool,
    pub clipping: bool,
}

pub(super) struct Packet {
    clipping: bool,
    pub target: Image,
    pub depth: Option<Image>,
    pub stages: [Stage; 2],
    pub settings: DrawSettings,
    pub vertices: Vec<DrawVertex>,
    pub indices: Indices,
    pub count: u64,
    pub primitive: Primitive,
    pub clip: Option<ClipStatus>,
}
enum Geometry<'a> {
    Stream(&'a [DrawVertex], &'a [u32], Option<PreparedGeometryId>),
    Resident(&'a Rc<[DrawVertex]>, std::ops::Range<usize>),
}

impl Packet {
    fn geometry_layout(&self, viewport: Viewport, fog: bool, clipping: bool) -> GeometryLayout {
        GeometryLayout {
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
        if matches!(geometry, Geometry::Stream(_, [], _)) {
            return Ok(());
        }
        if self.stages[0].program.rgb == 0 {
            return self.settings.issue(
                r,
                &self.target,
                self.depth.as_ref(),
                geometry,
                Default::default(),
            );
        }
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
        self.settings
            .issue(r, &self.target, self.depth.as_ref(), geometry, stages)
    }
}

#[derive(Clone, Copy)]
pub(super) struct DrawSettings {
    pub state: DrawState,
    texture_factor: u32,
    fog_color: u32,
    stencil_reference: u8,
}
impl DrawSettings {
    fn from_state(values: &Values, state: DrawState) -> Self {
        Self {
            state,
            texture_factor: values.render[60],
            fog_color: values.render[34],
            stencil_reference: values.render[57] as u8,
        }
    }

    // The untextured caller can eliminate the empty texture stages at this boundary.
    #[cfg_attr(target_arch = "wasm32", inline(always))]
    fn issue(
        &self,
        r: &mut impl Renderer,
        target: &Image,
        depth: Option<&Image>,
        geometry: Geometry<'_>,
        stages: [TextureStage<'_>; 2],
    ) -> Result<()> {
        let (vertices, indices) = match &geometry {
            Geometry::Stream(vertices, indices, _) => (*vertices, *indices),
            Geometry::Resident(storage, range) => (&storage[range.clone()], &[][..]),
        };
        // Construct in the selected call's argument slot to avoid copying Draw into PreparedDraw.
        let draw = || Draw {
            target,
            depth,
            stages,
            texture_factor: self.texture_factor,
            fog_color: self.fog_color,
            stencil_reference: self.stencil_reference,
            vertices,
            indices,
            state: self.state,
        };
        match geometry {
            Geometry::Resident(data, range) => r.draw_static(draw(), data, range.start as u32),
            Geometry::Stream(_, _, Some(id)) => r.draw_prepared(PreparedDraw::new(draw(), id)),
            Geometry::Stream(_, _, None) => r.draw(draw()),
        }?;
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
    fn draw_attachments(&self, viewport: Viewport) -> Result<(Image, Option<Image>)> {
        let target = self.target.render_image()?;
        let depth = self.target.depth_image()?;
        if viewport.width == 0
            || viewport.height == 0
            || viewport.x + viewport.width > target.width()
            || viewport.y + viewport.height > target.height()
        {
            return Err(Direct3dError::INVALID_VIEWPORT);
        }
        Ok((target, depth))
    }

    fn check_depth(state: &Values, draw_state: DrawState, depth: Option<&Image>) -> Result<()> {
        if state.render[7] != 0 && depth.is_none() {
            return Err(Direct3dError::DEPTH_MISSING);
        }
        if draw_state.stencil.is_some() && depth.is_none_or(|z| z.format() != PixelFormat::Z24S8) {
            return Err(Direct3dError::STENCIL_MISSING);
        }
        Ok(())
    }

    pub(super) fn resolve_packet(
        &self,
        state: &Values,
        viewport: Viewport,
        primitive: Primitive,
    ) -> Result<Packet> {
        let (target, depth) = self.draw_attachments(viewport)?;
        let draw_state = state.pipeline(primitive.topology())?;
        Self::check_depth(state, draw_state, depth.as_ref())?;
        let stages = self.texture_stages(state, &target)?;
        if stages[0].program.rgb == 0 {
            state.untextured.set(Some(draw_state));
        }
        Ok(Packet {
            clipping: self.clipping_enabled(state),
            target,
            depth,
            stages,
            settings: DrawSettings::from_state(state, draw_state),
            vertices: Vec::new(),
            indices: Indices::Owned(Vec::new()),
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

    pub(super) fn prepare_execute(
        &self,
        viewport: &ViewportObject,
        clipped: bool,
        primitive: Primitive,
        inputs: impl ExactSizeIterator<Item = Result<InputVertex>>,
        indices: Option<&[u16]>,
    ) -> Result<Packet> {
        let v = viewport.configured()?;
        let mut packet = self.resolve_packet(&self.state, v, primitive)?;
        packet.clipping = clipped;
        self.prepare_geometry(&mut packet, &self.state, v, Some(viewport), inputs, indices)?;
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
        let mut indices = if primitive == Primitive::TriangleFan {
            Indices::Fan(self.fan.borrow_mut().indices(inputs.len(), indices)?)
        } else {
            Indices::Owned(primitive_indices(primitive, inputs.len(), indices)?)
        };
        let per = match primitive.topology() {
            DrawTopology::PointList => 1,
            DrawTopology::LineList => 2,
            DrawTopology::TriangleList => 3,
        };
        let count = (indices.len() / per) as u64;
        let lights = self.lights_for(state, object);
        let transform = transform_for(state, viewport, &lights, target);
        let mut vertices = Vec::with_capacity(inputs.len());
        let clipping = packet.clipping;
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
            for &index in indices.iter() {
                let mask = clip_mask(&distances[index as usize]);
                union |= mask;
                intersection &= mask;
            }
            c.status = (c.status & !0x00ff_ffff) | union | (intersection << 12);
        }
        if state.render[9] == 1 && per > 1 {
            let first_new = vertices.len() as u32;
            for primitive in indices.chunks_exact(per) {
                let first = vertices[primitive[0] as usize];
                for &idx in primitive {
                    let mut v = vertices[idx as usize];
                    v.color = first.color;
                    v.specular_fog[..3].copy_from_slice(&first.specular_fog[..3]);
                    if clipping {
                        distances.push(distances[idx as usize]);
                    }
                    vertices.push(v);
                }
            }
            indices = match indices {
                Indices::Owned(mut ids) => {
                    for (i, v) in ids.iter_mut().enumerate() {
                        *v = first_new + i as u32;
                    }
                    Indices::Owned(ids)
                }
                Indices::Fan(_) => {
                    Indices::Fan(self.fan.borrow_mut().flat(first_new, vertices.len() as u32))
                }
            };
        }
        if clipping && let Some(clipped) = clip_indices(&mut vertices, &distances, &indices, per) {
            indices = Indices::Owned(clipped);
        }
        if update_extents && let Some(c) = &mut clip {
            // Undo the renderer's half-pixel offset to return legacy screen coordinates.
            let axes = if c.flags & 4 != 0 { 3 } else { 2 };
            for &index in indices.iter() {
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
    pub(super) fn finish_packet(
        &mut self,
        r: &mut impl Renderer,
        p: &Packet,
        id: Option<PreparedGeometryId>,
    ) -> Result<()> {
        p.submit_geometry(
            r,
            Geometry::Stream(&p.vertices, &p.indices, id),
            &mut self.texture_readback,
        )?;
        self.record_packet(p);
        Ok(())
    }
    fn record_packet(&mut self, p: &Packet) {
        if p.count != 0 && self.version == Version::V7 && self.target.texture_stats().is_some() {
            for (stage, bound) in p.stages.iter().zip(&self.state.textures) {
                if stage.first.is_some()
                    && let Some(texture) = bound
                {
                    texture.record_texture_use();
                }
            }
        }
        if let Some(clip) = p.clip {
            self.clip = clip;
        }
        self.record_primitives(p.primitive, p.count);
    }
    fn record_primitives(&mut self, primitive: Primitive, count: u64) {
        self.stats.draws += 1;
        match primitive.topology() {
            DrawTopology::PointList => self.stats.points += count,
            DrawTopology::LineList => self.stats.lines += count,
            DrawTopology::TriangleList => self.stats.triangles += count,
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
        self.finish_packet(r, &p, None)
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
pub(super) enum Indices {
    Owned(Vec<u32>),
    Fan(Rc<Vec<u32>>),
}
impl Default for Indices {
    fn default() -> Self {
        Self::Owned(Vec::new())
    }
}
impl std::ops::Deref for Indices {
    type Target = Vec<u32>;
    fn deref(&self) -> &Self::Target {
        match self {
            Self::Owned(ids) => ids,
            Self::Fan(ids) => ids,
        }
    }
}
impl Indices {
    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }
}

// A prepared draw may outlive the next call, so replace a live generation
// instead of recycling its allocation. Only the current fan is cached.
#[derive(Default)]
pub(super) struct FanCache {
    indexed: Option<Vec<u16>>,
    triangles: Rc<Vec<u32>>,
    flat: Rc<Vec<u32>>,
}
impl FanCache {
    pub(super) fn indices(&mut self, count: usize, input: Option<&[u16]>) -> Result<Rc<Vec<u32>>> {
        let n = input.map_or(count, <[u16]>::len);
        if let Some(order) = input
            && order.iter().any(|&v| usize::from(v) >= count)
        {
            return Err(Direct3dError::INVALID_VERTEX);
        }
        let len = n
            .saturating_sub(2)
            .checked_mul(3)
            .ok_or(Direct3dError::OUT_OF_MEMORY)?;
        if self.triangles.len() != len || self.indexed.as_deref() != input {
            if Rc::strong_count(&self.triangles) != 1 {
                self.triangles = Rc::default();
            }
            let ids = Rc::get_mut(&mut self.triangles).unwrap();
            ids.try_reserve(len.saturating_sub(ids.len()))
                .map_err(|_| Direct3dError::OUT_OF_MEMORY)?;
            ids.clear();
            let at = |i: usize| input.map_or(i as u32, |o| u32::from(o[i]));
            // Rotate rather than reverse so the radial vertex supplies flat color.
            for i in 2..n {
                ids.extend([at(i - 1), at(i), at(0)]);
            }
            match input {
                Some(order) => {
                    let old = self.indexed.get_or_insert_default();
                    old.clear();
                    old.extend_from_slice(order);
                }
                None => self.indexed = None,
            }
        }
        Ok(self.triangles.clone())
    }
    fn flat(&mut self, start: u32, end: u32) -> Rc<Vec<u32>> {
        if self.flat.first() != Some(&start) || self.flat.len() != (end - start) as usize {
            if Rc::strong_count(&self.flat) != 1 {
                self.flat = Rc::default();
            }
            let indices = Rc::get_mut(&mut self.flat).unwrap();
            indices.clear();
            indices.extend(start..end);
        }
        self.flat.clone()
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
