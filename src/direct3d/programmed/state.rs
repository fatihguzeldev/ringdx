use super::*;
use crate::shaders::ShaderUniforms;
use crate::{
    direct3d::{Light, LightType, Material},
    graphics::Rect,
};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

const STREAMS: usize = 16;
const SAMPLERS: usize = 20;
#[derive(Clone, Debug)]
pub enum TextureBinding {
    Color(Texture),
    Mono(mono::MonoSurface),
}
impl TextureBinding {
    pub fn kind(&self) -> TextureKind {
        match self {
            Self::Color(t) => t.kind,
            Self::Mono(_) => TextureKind::Texture2D,
        }
    }
    fn reference(&self) -> Self {
        match self {
            Self::Color(t) => Self::Color(t.reference(true)),
            Self::Mono(m) => Self::Mono(m.clone()),
        }
    }
}

#[derive(Clone, Debug)]
pub struct StreamBinding {
    pub buffer: Buffer,
    pub offset: u32,
    pub stride: u32,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StateBlockKind {
    All,
    Vertex,
    Pixel,
}
#[derive(Clone, Copy, Debug, Ord, PartialOrd, Eq, PartialEq)]
pub(super) enum Member {
    Palette,
    Material,
    Light(u32),
    LightEnable(u32),
    Kernel,
    Layout,
    Shader(usize),
    Float(usize, usize),
    Int(usize, usize),
    Bool(usize, usize),
    Viewport,
    Scissor,
    Indices,
    Stream(usize),
    Frequency(usize),
    Texture(usize),
    Render(u32),
    Stage(u32, u32),
    Sampler(usize, u32),
    Transform(u32),
    ClipPlane(u32),
}
#[derive(Clone, Debug)]
pub(super) enum Value {
    Material(Material),
    Light(Option<Light>),
    Layout(Option<Declaration>, u32),
    Shader(Option<Shader>),
    Float([f32; 4]),
    Int([i32; 4]),
    U32(u32),
    Kernel([u8; 2]),
    Viewport([u32; 4], [f32; 2]),
    Scissor(Rect),
    Indices(Option<(Buffer, u32)>),
    Stream(Option<StreamBinding>),
    Texture(Option<TextureBinding>),
    Matrix([[f32; 4]; 4]),
    Plane([f32; 4]),
}
#[derive(Clone)]
pub(super) struct State {
    pub(super) palettes: super::palette::Palettes,
    pub(super) replay: super::replay::Replay,
    pub(super) resolved: super::fixed::Resolved,
    pub(super) material: Material,
    pub(super) lights: BTreeMap<u32, Light>,
    pub(super) enabled_lights: BTreeSet<u32>,
    pub(super) layout: Option<Declaration>,
    pub(super) fvf: u32,
    pub(super) shaders: [Option<Shader>; 2],
    pub(super) banks: [Rc<ShaderUniforms>; 2],
    pub(super) viewport: [u32; 4],
    pub(super) z_range: [f32; 2],
    pub(super) scissor: Rect,
    pub(super) mono_kernel: [u8; 2],
    pub(super) streams: [Option<StreamBinding>; STREAMS],
    pub(super) frequency: [u32; STREAMS],
    pub(super) textures: [Option<TextureBinding>; SAMPLERS],
    pub(super) indices: Option<(Buffer, u32)>,
    scalars: BTreeMap<Member, u32>,
    pub(super) matrices: BTreeMap<u32, [[f32; 4]; 4]>,
    pub(super) planes: [[f32; 4]; 6],
}
impl State {
    pub(super) fn new(_v: Version, p: PresentationParameters) -> Self {
        Self {
            palettes: Default::default(),
            replay: Default::default(),
            resolved: Default::default(),
            material: Material::default(),
            lights: BTreeMap::new(),
            enabled_lights: BTreeSet::new(),
            layout: None,
            fvf: 0,
            shaders: Default::default(),
            banks: Default::default(),
            viewport: [0, 0, p.width, p.height],
            z_range: [0., 1.],
            scissor: Rect {
                left: 0,
                top: 0,
                right: p.width,
                bottom: p.height,
            },
            mono_kernel: [1, 1],
            streams: Default::default(),
            frequency: [1; STREAMS],
            textures: Default::default(),
            indices: None,
            scalars: BTreeMap::from([(Member::Render(7), u32::from(p.auto_depth.is_some()))]),
            matrices: BTreeMap::new(),
            planes: [[0.; 4]; 6],
        }
    }
    fn read(&self, m: Member) -> Value {
        match m {
            Member::Palette => Value::U32(self.palettes.active.into()),
            Member::Material => Value::Material(self.material),
            Member::Light(i) => Value::Light(self.lights.get(&i).copied()),
            Member::LightEnable(i) => Value::U32(u32::from(self.enabled_lights.contains(&i))),
            Member::Layout => Value::Layout(self.layout.clone(), self.fvf),
            Member::Shader(s) => Value::Shader(self.shaders[s].clone()),
            Member::Float(s, r) => Value::Float(self.banks[s].float[r]),
            Member::Int(s, r) => Value::Int(self.banks[s].int[r]),
            Member::Bool(s, r) => Value::U32(self.banks[s].bool_[r][0]),
            Member::Kernel => Value::Kernel(self.mono_kernel),
            Member::Viewport => Value::Viewport(self.viewport, self.z_range),
            Member::Scissor => Value::Scissor(self.scissor),
            Member::Indices => Value::Indices(self.indices.clone()),
            Member::Stream(i) => Value::Stream(self.streams[i].clone()),
            Member::Frequency(i) => Value::U32(self.frequency[i]),
            Member::Texture(i) => Value::Texture(self.textures[i].clone()),
            Member::Transform(i) => {
                Value::Matrix(*self.matrices.get(&i).unwrap_or(&crate::direct3d::IDENTITY))
            }
            Member::ClipPlane(i) => Value::Plane(self.planes[i as usize]),
            _ => Value::U32(self.scalar(m)),
        }
    }
    pub(super) fn scalar(&self, m: Member) -> u32 {
        self.scalars.get(&m).copied().unwrap_or_else(|| match m {
            Member::Render(key) => match key {
                14 | 16 | 53 | 54 | 55 | 136 | 137 | 141 | 142 | 145 | 161 => 1,
                19 | 146 | 207 => 2,
                23 => 4,
                8 | 172 => 3,
                173 | 186..=188 => 1,
                189 => 8,
                193 => u32::MAX,
                9 => 2,
                20 | 208 => 1,
                22 => 3,
                25 | 56 => 8,
                58 | 59 | 60 | 162 => u32::MAX,
                37 | 38 | 154 | 155 | 158 | 164 | 178 => 1.0f32.to_bits(),
                156 => 0,
                166 => 64.0f32.to_bits(),
                168 | 190..=192 => 15,
                171 | 209 => 1,
                _ => 0,
            },
            Member::Stage(stage, key) => match key {
                1 => {
                    if stage == 0 {
                        4
                    } else {
                        1
                    }
                }
                4 => {
                    if stage == 0 {
                        2
                    } else {
                        1
                    }
                }
                2 | 5 => 2,
                3 | 6 | 26..=28 => 1,
                11 => stage,
                _ => 0,
            },
            Member::Sampler(_, 1..=3 | 5 | 6 | 10) => 1,
            _ => 0,
        })
    }
    fn write(&mut self, m: Member, v: Value) {
        if let Value::U32(value) = v
            && matches!(
                m,
                Member::Render(_) | Member::Stage(..) | Member::Sampler(..)
            )
            && self.scalar(m) == value
        {
            return;
        }
        self.resolved.invalidate(m);
        self.replay.invalidate(m);

        match (m, v) {
            (Member::Palette, Value::U32(v)) => self.palettes.select(v as u16),
            (Member::Material, Value::Material(v)) => self.material = v,
            (Member::Light(i), Value::Light(v)) => {
                if let Some(l) = v {
                    self.lights.insert(i, l);
                } else {
                    self.lights.remove(&i);
                }
            }
            (Member::LightEnable(i), Value::U32(v)) => {
                if v != 0 {
                    self.enabled_lights.insert(i);
                } else {
                    self.enabled_lights.remove(&i);
                }
            }
            (Member::Layout, Value::Layout(d, f)) => {
                self.layout = d;
                self.fvf = f;
                self.replay.bind(self.layout.as_ref(), &self.shaders);
            }
            (Member::Shader(s), Value::Shader(v)) => {
                self.shaders[s] = v;
                self.replay.bind(self.layout.as_ref(), &self.shaders);
            }
            (Member::Float(s, r), Value::Float(v)) => Rc::make_mut(&mut self.banks[s]).float[r] = v,
            (Member::Int(s, r), Value::Int(v)) => Rc::make_mut(&mut self.banks[s]).int[r] = v,
            (Member::Bool(s, r), Value::U32(v)) => {
                Rc::make_mut(&mut self.banks[s]).bool_[r] = [v, 0, 0, 0]
            }
            (Member::Kernel, Value::Kernel(k)) => self.mono_kernel = k,
            (Member::Viewport, Value::Viewport(v, z)) => {
                self.viewport = v;
                self.z_range = z
            }
            (Member::Scissor, Value::Scissor(v)) => self.scissor = v,
            (Member::Indices, Value::Indices(v)) => self.indices = v,
            (Member::Stream(i), Value::Stream(v)) => self.streams[i] = v,
            (Member::Frequency(i), Value::U32(v)) => self.frequency[i] = v,
            (Member::Texture(i), Value::Texture(v)) => self.textures[i] = v,
            (Member::Transform(i), Value::Matrix(v)) => {
                self.matrices.insert(i, v);
            }
            (Member::ClipPlane(i), Value::Plane(v)) => self.planes[i as usize] = v,
            (k, Value::U32(v)) => {
                self.scalars.insert(k, v);
            }
            _ => unreachable!("device setter and captured state disagree"),
        }
    }
}
pub(super) struct Capture {
    changes: BTreeMap<Member, Value>,
}
pub struct StateBlock {
    handle: resources::Handle,
    changes: BTreeMap<Member, Value>,
}
fn pixel_render(key: u32) -> bool {
    matches!(key,7..=9|14..=16|19|20|23..=29|36..=38|47|52..=60|128..=135|142|145..=148|168|171|174..=176|185..=195|198..=209)
}
fn vertex_render(key: u32) -> bool {
    matches!(key,22|28|34..=38|48|136|137|139..=143|145..=148|151..=167|170|172|173|178..=184)
}
fn known_render(version: Version, key: u32) -> bool {
    if matches!(key, 47 | 153 | 164) {
        return version == Version::D3d8;
    }
    if version == Version::D3d8 && key >= 174 {
        return false;
    }
    matches!(key,7..=9|14..=16|19|20|22..=29|34..=38|48|52..=60|128..=137|139..=143|145..=148|151|152|154..=163|165..=168|170..=176|178..=185|186..=195|198..=209)
}
fn texture8_sampler(key: u32) -> Option<u32> {
    match key {
        13..=21 => Some(key - 12 + u32::from(key >= 15)),
        25 => Some(3),
        _ => None,
    }
}
fn sampler_slot(slot: u32, version: Version) -> Result<usize> {
    match slot {
        0..=7 => Ok(slot as usize),
        8..=15 if version != Version::D3d8 => Ok(slot as usize),
        257..=260 if version != Version::D3d8 => Ok((slot - 257 + 16) as usize),
        _ => Err(Error::INVALID_CALL),
    }
}
impl Device {
    pub(super) fn assign(&mut self, m: Member, v: Value) {
        if let Some(capture) = &mut self.recording {
            capture.changes.insert(m, v);
        } else {
            self.state.write(m, v)
        }
    }
    pub(super) fn set_mono_kernel(&mut self, k: [u8; 2]) {
        self.assign(Member::Kernel, Value::Kernel(k))
    }
    pub fn set_render_state(&mut self, key: u32, value: u32) -> Result<()> {
        if key == 153 && self.creation.behavior & 0x80 == 0 {
            return Err(Error::INVALID_CALL);
        }
        if !known_render(self.version, key) {
            return Err(Error::INVALID_CALL);
        }
        self.assign(Member::Render(key), Value::U32(value));
        Ok(())
    }
    pub fn render_state(&self, key: u32) -> Result<u32> {
        if !known_render(self.version, key) {
            return Err(Error::INVALID_CALL);
        }
        if key == 153 {
            return Ok(u32::from(self.software_vertex_processing()));
        }
        Ok(self.state.scalar(Member::Render(key)))
    }
    pub fn set_material(&mut self, material: Material) -> Result<()> {
        material.validate().map_err(|_| Error::INVALID_CALL)?;
        self.assign(Member::Material, Value::Material(material));
        Ok(())
    }
    pub fn material(&self) -> Material {
        self.state.material
    }
    pub fn set_light(&mut self, index: u32, light: Light) -> Result<()> {
        if light.kind == LightType::ParallelPoint {
            return Err(Error::INVALID_CALL);
        }
        light.validate().map_err(|_| Error::INVALID_CALL)?;
        self.assign(Member::Light(index), Value::Light(Some(light)));
        Ok(())
    }
    pub fn light(&self, index: u32) -> Result<Light> {
        self.state
            .lights
            .get(&index)
            .copied()
            .ok_or(Error::INVALID_CALL)
    }
    pub fn enable_light(&mut self, index: u32, enable: bool) -> Result<()> {
        if enable
            && !self.state.enabled_lights.contains(&index)
            && self.state.enabled_lights.len() >= 8
        {
            return Err(Error::INVALID_CALL);
        }
        let recorded = self
            .recording
            .as_ref()
            .is_some_and(|r| r.changes.contains_key(&Member::Light(index)));
        if !self.state.lights.contains_key(&index) && !recorded {
            self.assign(Member::Light(index), Value::Light(Some(Light::default())))
        }
        self.assign(Member::LightEnable(index), Value::U32(u32::from(enable)));
        Ok(())
    }
    pub fn light_enabled(&self, index: u32) -> Result<bool> {
        self.light(index)?;
        Ok(self.state.enabled_lights.contains(&index))
    }
    pub fn set_stage_state(&mut self, stage: u32, key: u32, value: u32) -> Result<()> {
        if self.version == Version::D3d8
            && stage < 8
            && let Some(k) = texture8_sampler(key)
        {
            self.assign(Member::Sampler(stage as usize, k), Value::U32(value));
            return Ok(());
        }
        if stage >= 8
            || key == 32 && self.version == Version::D3d8
            || !matches!(key,1..=11|22..=24|26..=28|32)
        {
            return Err(Error::INVALID_CALL);
        }
        self.assign(Member::Stage(stage, key), Value::U32(value));
        Ok(())
    }
    pub fn stage_state(&self, stage: u32, key: u32) -> Result<u32> {
        if self.version == Version::D3d8
            && stage < 8
            && let Some(k) = texture8_sampler(key)
        {
            return Ok(self.state.scalar(Member::Sampler(stage as usize, k)));
        }
        if stage >= 8
            || key == 32 && self.version == Version::D3d8
            || !matches!(key,1..=11|22..=24|26..=28|32)
        {
            return Err(Error::INVALID_CALL);
        }
        Ok(self.state.scalar(Member::Stage(stage, key)))
    }
    pub fn set_sampler_state(&mut self, slot: u32, key: u32, value: u32) -> Result<()> {
        let i = sampler_slot(slot, self.version)?;
        if self.version == Version::D3d8 || !(1..=13).contains(&key) {
            return Err(Error::INVALID_CALL);
        }
        self.assign(Member::Sampler(i, key), Value::U32(value));
        Ok(())
    }
    pub fn sampler_state(&self, slot: u32, key: u32) -> Result<u32> {
        let i = sampler_slot(slot, self.version)?;
        if self.version == Version::D3d8 || !(1..=13).contains(&key) {
            return Err(Error::INVALID_CALL);
        }
        Ok(self.state.scalar(Member::Sampler(i, key)))
    }
    pub fn set_stream(
        &mut self,
        slot: usize,
        buf: Option<&Buffer>,
        offset: u32,
        stride: u32,
    ) -> Result<()> {
        if slot >= self.factory.limits().streams as usize
            || stride > self.factory.limits().stride
            || self.version == Version::D3d8 && offset != 0
        {
            return Err(Error::INVALID_CALL);
        }
        let stream = if let Some(b) = buf {
            self.validate(b.life())?;
            if b.kind() != BufferKind::Vertex
                || b.usage().contains(Usage::TEXT_API)
                || offset as usize > b.len()
            {
                return Err(Error::INVALID_CALL);
            }
            Some(StreamBinding {
                buffer: b.retained(),
                offset,
                stride,
            })
        } else {
            None
        };
        self.assign(Member::Stream(slot), Value::Stream(stream));
        Ok(())
    }
    pub fn stream(&self, slot: usize) -> Result<Option<StreamBinding>> {
        if slot >= self.factory.limits().streams as usize {
            return Err(Error::INVALID_CALL);
        }
        Ok(self
            .state
            .streams
            .get(slot)
            .ok_or(Error::INVALID_CALL)?
            .as_ref()
            .map(|s| StreamBinding {
                buffer: s.buffer.exposed(),
                offset: s.offset,
                stride: s.stride,
            }))
    }
    pub fn set_stream_frequency(&mut self, slot: usize, frequency: u32) -> Result<()> {
        let flags = frequency >> 30;
        if slot >= self.factory.limits().streams as usize
            || self.version == Version::D3d8
            || frequency & 0x3fff_ffff == 0
            || flags == 3
            || flags == 1 && slot != 0
            || flags == 2 && slot == 0
            || flags == 0 && slot == 0 && frequency != 1
        {
            return Err(Error::INVALID_CALL);
        }
        self.assign(Member::Frequency(slot), Value::U32(frequency));
        Ok(())
    }
    pub fn stream_frequency(&self, slot: usize) -> Result<u32> {
        if slot >= self.factory.limits().streams as usize || self.version == Version::D3d8 {
            return Err(Error::INVALID_CALL);
        }
        self.state
            .frequency
            .get(slot)
            .copied()
            .ok_or(Error::INVALID_CALL)
    }
    pub fn set_indices(&mut self, buf: Option<&Buffer>, base: u32) -> Result<()> {
        if self.version != Version::D3d8 && base != 0 {
            return Err(Error::INVALID_CALL);
        }
        let value = if let Some(b) = buf {
            self.validate(b.life())?;
            if b.kind() == BufferKind::Vertex {
                return Err(Error::INVALID_CALL);
            }
            Some((b.retained(), base))
        } else {
            None
        };
        self.assign(Member::Indices, Value::Indices(value));
        Ok(())
    }
    pub fn indices(&self) -> Option<(Buffer, u32)> {
        self.state.indices.as_ref().map(|(b, n)| (b.exposed(), *n))
    }
    pub fn set_texture(&mut self, slot: u32, texture: Option<&Texture>) -> Result<()> {
        let i = sampler_slot(slot, self.version)?;
        if let Some(t) = texture {
            self.validate(t.life())?;
            if matches!(t.pool(), Pool::Scratch | Pool::SystemMemory) {
                return Err(Error::INVALID_CALL);
            }
        }
        self.assign(
            Member::Texture(i),
            Value::Texture(texture.map(|t| TextureBinding::Color(t.reference(false)))),
        );
        Ok(())
    }
    pub fn set_mono_texture(
        &mut self,
        slot: u32,
        texture: Option<&mono::MonoSurface>,
    ) -> Result<()> {
        let i = sampler_slot(slot, self.version)?;
        if self.version != Version::D3d9Ex || i >= 16 {
            return Err(Error::INVALID_CALL);
        }
        if let Some(t) = texture {
            self.validate(t.backing.life())?;
            if !t.is_texture() || t.backing.pool() != Pool::Default {
                return Err(Error::INVALID_CALL);
            }
        }
        self.assign(
            Member::Texture(i),
            Value::Texture(texture.cloned().map(TextureBinding::Mono)),
        );
        Ok(())
    }
    pub fn texture(&self, slot: u32) -> Result<Option<TextureBinding>> {
        Ok(self.state.textures[sampler_slot(slot, self.version)?]
            .as_ref()
            .map(TextureBinding::reference))
    }
    pub fn set_viewport(&mut self, xywh: [u32; 4], z: [f32; 2]) -> Result<()> {
        let t = self.render_target(0)?.ok_or(Error::INVALID_CALL)?;
        if xywh[2] == 0
            || xywh[3] == 0
            || xywh[0]
                .checked_add(xywh[2])
                .is_none_or(|v| v > t.image.width())
            || xywh[1]
                .checked_add(xywh[3])
                .is_none_or(|v| v > t.image.height())
            || !z.iter().all(|v| v.is_finite())
        {
            return Err(Error::INVALID_CALL);
        }
        self.assign(Member::Viewport, Value::Viewport(xywh, z));
        Ok(())
    }
    pub fn viewport(&self) -> ([u32; 4], [f32; 2]) {
        (self.state.viewport, self.state.z_range)
    }
    pub fn set_scissor(&mut self, rect: Rect) -> Result<()> {
        if rect.left > rect.right || rect.top > rect.bottom {
            return Err(Error::INVALID_CALL);
        }
        self.assign(Member::Scissor, Value::Scissor(rect));
        Ok(())
    }
    pub fn scissor(&self) -> Rect {
        self.state.scissor
    }
    pub fn set_transform(&mut self, key: u32, matrix: [[f32; 4]; 4]) -> Result<()> {
        if !matches!(key,2|3|16..=23|256..=511) {
            return Err(Error::INVALID_CALL);
        }
        self.assign(Member::Transform(key), Value::Matrix(matrix));
        Ok(())
    }
    pub fn multiply_transform(&mut self, key: u32, matrix: [[f32; 4]; 4]) -> Result<()> {
        let prior = self.transform(key)?;
        self.set_transform(key, crate::direct3d::transform::multiply(matrix, prior))
    }
    pub fn clip_plane(&self, index: u32) -> Result<[f32; 4]> {
        self.state
            .planes
            .get(index as usize)
            .copied()
            .ok_or(Error::INVALID_CALL)
    }
    pub fn transform(&self, key: u32) -> Result<[[f32; 4]; 4]> {
        if !matches!(key,2|3|16..=23|256..=511) {
            return Err(Error::INVALID_CALL);
        }
        Ok(*self
            .state
            .matrices
            .get(&key)
            .unwrap_or(&crate::direct3d::IDENTITY))
    }
    pub fn set_clip_plane(&mut self, index: u32, plane: [f32; 4]) -> Result<()> {
        if index >= 6 {
            return Err(Error::INVALID_CALL);
        }
        self.assign(Member::ClipPlane(index), Value::Plane(plane));
        Ok(())
    }
    pub fn begin_state_block(&mut self) -> Result<()> {
        if self.recording.is_some() {
            return Err(Error::INVALID_CALL);
        }
        self.recording = Some(Capture {
            changes: BTreeMap::new(),
        });
        Ok(())
    }
    pub fn end_state_block(&mut self) -> Result<StateBlock> {
        if self.recording.is_none() {
            return Err(Error::INVALID_CALL);
        }
        let h = self.new_handle(Pool::Default)?;
        Ok(StateBlock {
            handle: h.reference(true),
            changes: self.recording.take().unwrap().changes,
        })
    }
    pub fn create_state_block(&mut self, kind: StateBlockKind) -> Result<StateBlock> {
        if self.recording.is_some() {
            return Err(Error::INVALID_CALL);
        }
        let mut members = BTreeSet::new();
        if kind != StateBlockKind::Vertex {
            members.insert(Member::Kernel);
            for i in 0..16 {
                for k in 1..=12 {
                    members.insert(Member::Sampler(i, k));
                }
            }
            for stage in 0..8 {
                for key in [
                    1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 22, 23, 24, 26, 27, 28, 32,
                ] {
                    members.insert(Member::Stage(stage, key));
                }
            }
        }
        if kind != StateBlockKind::Pixel {
            for slot in 0..STREAMS {
                members.insert(Member::Frequency(slot));
            }
            for i in 0..SAMPLERS {
                members.insert(Member::Sampler(i, 13));
            }
            for i in 0..8 {
                members.extend([Member::Stage(i, 11), Member::Stage(i, 24)]);
            }
            for &i in self.state.lights.keys() {
                members.extend([Member::Light(i), Member::LightEnable(i)]);
            }
        }
        if kind == StateBlockKind::All {
            members.extend([
                Member::Material,
                Member::Palette,
                Member::Viewport,
                Member::Indices,
                Member::Scissor,
            ]);
            for i in 0..SAMPLERS {
                members.insert(Member::Texture(i));
                for key in 1..=13 {
                    members.insert(Member::Sampler(i, key));
                }
            }
            for slot in 0..STREAMS {
                members.insert(Member::Stream(slot));
                members.insert(Member::Frequency(slot));
            }
            for key in [2, 3].into_iter().chain(16..=23).chain(256..=511) {
                members.insert(Member::Transform(key));
            }
            for i in 0..6 {
                members.insert(Member::ClipPlane(i));
            }
        }
        for key in (0..=209).filter(|k| known_render(self.version, *k)) {
            if kind == StateBlockKind::All
                || kind == StateBlockKind::Pixel && pixel_render(key)
                || kind == StateBlockKind::Vertex && vertex_render(key)
            {
                members.insert(Member::Render(key));
            }
        }
        for stage in 0..2 {
            if kind == StateBlockKind::All || (kind == StateBlockKind::Vertex) == (stage == 0) {
                if stage == 0 {
                    members.insert(Member::Layout);
                }
                members.insert(Member::Shader(stage));
                for i in 0..if stage == 0 { 256 } else { 224 } {
                    members.insert(Member::Float(stage, i));
                }
                for i in 0..16 {
                    members.insert(Member::Int(stage, i));
                    members.insert(Member::Bool(stage, i));
                }
            }
        }
        let h = self.new_handle(Pool::Default)?;
        Ok(StateBlock {
            handle: h.reference(true),
            changes: members
                .into_iter()
                .map(|m| (m, self.state.read(m)))
                .collect(),
        })
    }
    fn reserve_block_token(&mut self) -> Result<u32> {
        if self.version != Version::D3d8 {
            return Err(Error::INVALID_CALL);
        }
        self.block_tokens
            .try_reserve(1)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        new_token8()
    }
    pub fn create_state_block8(&mut self, kind: StateBlockKind) -> Result<u32> {
        let token = self.reserve_block_token()?;
        let block = self.create_state_block(kind)?;
        self.block_tokens.insert(token, block);
        Ok(token)
    }
    pub fn end_state_block8(&mut self) -> Result<u32> {
        let token = self.reserve_block_token()?;
        let block = self.end_state_block()?;
        self.block_tokens.insert(token, block);
        Ok(token)
    }
    pub fn capture_state_block8(&mut self, token: u32) -> Result<()> {
        let mut block = self
            .block_tokens
            .remove(&token)
            .ok_or(Error::INVALID_CALL)?;
        let result = self.capture_state_block(&mut block);
        self.block_tokens.insert(token, block);
        result
    }
    pub fn apply_state_block8(&mut self, token: u32) -> Result<()> {
        let block = self
            .block_tokens
            .remove(&token)
            .ok_or(Error::INVALID_CALL)?;
        let result = self.apply_state_block(&block);
        self.block_tokens.insert(token, block);
        result
    }
    pub fn delete_state_block8(&mut self, token: u32) -> Result<()> {
        self.block_tokens
            .remove(&token)
            .map(drop)
            .ok_or(Error::INVALID_CALL)
    }
    pub fn capture_state_block(&self, block: &mut StateBlock) -> Result<()> {
        self.validate(&block.handle.life)?;
        if self.recording.is_some() {
            return Err(Error::INVALID_CALL);
        }
        for (m, v) in &mut block.changes {
            *v = self.state.read(*m)
        }
        Ok(())
    }
    pub fn apply_state_block(&mut self, block: &StateBlock) -> Result<()> {
        self.validate(&block.handle.life)?;
        if self.recording.is_some() {
            return Err(Error::INVALID_CALL);
        }
        for (m, v) in &block.changes {
            self.state.write(*m, v.clone())
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graphics::PixelFormat;
    #[test]
    fn d3d8_state_tokens_are_device_local_and_never_reused_after_deletion() {
        let params = PresentationParameters::windowed(8, 8, PixelFormat::Argb8888);
        let factory = Factory::new(Version::D3d8);
        let mut a = factory.create_device(1, 1, params).unwrap();
        let mut b = factory.create_device(1, 1, params).unwrap();
        a.begin_state_block().unwrap();
        a.set_render_state(7, 0).unwrap();
        let t = a.end_state_block8().unwrap();
        a.set_render_state(7, 1).unwrap();
        assert_eq!(b.apply_state_block8(t), Err(Error::INVALID_CALL));
        a.apply_state_block8(t).unwrap();
        assert_eq!(a.render_state(7), Ok(0));
        a.set_render_state(7, 1).unwrap();
        a.capture_state_block8(t).unwrap();
        a.set_render_state(7, 0).unwrap();
        a.apply_state_block8(t).unwrap();
        assert_eq!(a.render_state(7), Ok(1));
        a.delete_state_block8(t).unwrap();
        assert_ne!(t, a.create_state_block8(StateBlockKind::Pixel).unwrap());
        assert_eq!(a.capture_state_block8(t), Err(Error::INVALID_CALL));
    }
    #[test]
    fn recorded_bindings_are_independent_of_live_state_and_a_failed_foreign_setter() {
        let p = PresentationParameters::windowed(8, 8, PixelFormat::Argb8888);
        let make = || Factory::new(Version::D3d9).create_device(1, 1, p).unwrap();
        let mut a = make();
        let mut b = make();
        let buffer = a
            .create_buffer(BufferKind::Vertex, 32, Usage(0), Pool::Managed)
            .unwrap();
        let foreign = b
            .create_buffer(BufferKind::Vertex, 32, Usage(0), Pool::Managed)
            .unwrap();
        a.begin_state_block().unwrap();
        a.set_stream(0, Some(&buffer), 8, 12).unwrap();
        a.set_render_state(27, 1).unwrap();
        assert_eq!(
            a.set_stream(0, Some(&foreign), 0, 4),
            Err(Error::INVALID_CALL)
        );
        let block = a.end_state_block().unwrap();
        assert!(a.stream(0).unwrap().is_none());
        assert_eq!(a.render_state(27), Ok(0));
        assert_eq!(b.apply_state_block(&block), Err(Error::INVALID_CALL));
        a.apply_state_block(&block).unwrap();
        let bound = a.stream(0).unwrap().unwrap();
        assert_eq!(bound.buffer.id(), buffer.id());
        assert_eq!(bound.offset, 8);
        assert_eq!(a.render_state(27), Ok(1));
        drop(block);
        drop(bound);
        drop(buffer);
        a.reset(1, p).unwrap();
    }
}
