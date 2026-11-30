use std::cell::OnceCell;

use serde::{Deserialize, Serialize};

use crate::graphics::Vertex;

use super::{Direct3dError, Result};

pub type Matrix = [[f32; 4]; 4];
pub const IDENTITY: Matrix = [
    [1.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 0.0, 0.0],
    [0.0, 0.0, 1.0, 0.0],
    [0.0, 0.0, 0.0, 1.0],
];
pub const FVF_VERTEX: u32 = 0x112;
pub const FVF_LVERTEX: u32 = 0x1e2;
pub const FVF_TLVERTEX: u32 = 0x1c4;
const MAX_VERTICES: usize = u16::MAX as usize;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub struct Viewport {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    #[serde(default)]
    pub min_depth: f32,
    #[serde(default = "one")]
    pub max_depth: f32,
    #[serde(default)]
    pub projection: ViewportProjection,
}

const fn one() -> f32 {
    1.0
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ViewportProjection {
    #[default]
    Standard,
    Scale {
        x: f32,
        y: f32,
        max_x: f32,
        max_y: f32,
    },
    Clip {
        left: f32,
        top: f32,
        width: f32,
        height: f32,
    },
}

impl Viewport {
    pub(super) fn full(width: u32, height: u32) -> Self {
        Self {
            x: 0,
            y: 0,
            width,
            height,
            min_depth: 0.0,
            max_depth: 1.0,
            projection: ViewportProjection::Standard,
        }
    }

    pub(super) fn validate(self) -> Result<()> {
        let valid_projection = match self.projection {
            ViewportProjection::Standard => true,
            ViewportProjection::Scale { x, y, max_x, max_y } => {
                [x, y, max_x, max_y].into_iter().all(f32::is_finite) && x > 0.0 && y > 0.0
            }
            ViewportProjection::Clip {
                left,
                top,
                width,
                height,
            } => {
                [left, top, width, height].into_iter().all(f32::is_finite)
                    && width > 0.0
                    && height > 0.0
            }
        };
        if self.width == 0
            || self.height == 0
            || self.x.checked_add(self.width).is_none()
            || self.y.checked_add(self.height).is_none()
            || !(0.0..=1.0).contains(&self.min_depth)
            || !(self.min_depth..=1.0).contains(&self.max_depth)
            || !valid_projection
        {
            return Err(Direct3dError::INVALID_PARAMETERS);
        }
        Ok(())
    }

    fn project_xy(self, x: f32, y: f32, w: f32) -> [f32; 2] {
        let viewport_x = self.x as f32;
        let viewport_y = self.y as f32;
        let viewport_width = self.width as f32;
        let viewport_height = self.height as f32;
        match self.projection {
            ViewportProjection::Standard => [
                viewport_x * w + (x + w) * (0.5 * viewport_width),
                viewport_y * w + (w - y) * (0.5 * viewport_height),
            ],
            ViewportProjection::Scale {
                x: scale_x,
                y: scale_y,
                ..
            } => [
                (viewport_x + viewport_width * 0.5) * w + x * scale_x,
                (viewport_y + viewport_height * 0.5) * w - y * scale_y,
            ],
            ViewportProjection::Clip {
                left,
                top,
                width,
                height,
            } => [
                viewport_x * w + (x - left * w) * (viewport_width / width),
                viewport_y * w + (top * w - y) * (viewport_height / height),
            ],
        }
    }

    pub(super) fn viewport_bounds(self) -> [f32; 4] {
        match self.projection {
            ViewportProjection::Standard => [-1.0, 1.0, -1.0, 1.0],
            ViewportProjection::Scale { x, y, max_x, max_y } => {
                let width = if max_x > 0.0 {
                    max_x
                } else {
                    self.width as f32 * 0.5 / x
                };
                let height = if max_y > 0.0 {
                    max_y
                } else {
                    self.height as f32 * 0.5 / y
                };
                [-width, width, -height, height]
            }
            ViewportProjection::Clip {
                left,
                top,
                width,
                height,
            } => [left, left + width, top - height, top],
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub struct Material {
    pub diffuse: [f32; 4],
    pub ambient: [f32; 4],
    pub specular: [f32; 4],
    pub emissive: [f32; 4],
    pub power: f32,
}

impl Default for Material {
    fn default() -> Self {
        Self {
            diffuse: [1.0; 4],
            ambient: [1.0; 4],
            specular: [0.0; 4],
            emissive: [0.0; 4],
            power: 0.0,
        }
    }
}

impl Material {
    pub(super) fn validate(self) -> Result<()> {
        if self
            .diffuse
            .into_iter()
            .chain(self.ambient)
            .chain(self.specular)
            .chain(self.emissive)
            .all(f32::is_finite)
            && self.power.is_finite()
            && self.power >= 0.0
        {
            Ok(())
        } else {
            Err(Direct3dError::INVALID_PARAMETERS)
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LightType {
    Point,
    Spot,
    Directional,
    ParallelPoint,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub struct Light {
    pub kind: LightType,
    pub diffuse: [f32; 4],
    pub specular: [f32; 4],
    pub ambient: [f32; 4],
    pub position: [f32; 3],
    pub direction: [f32; 3],
    pub range: f32,
    pub falloff: f32,
    pub attenuation: [f32; 3],
    pub theta: f32,
    pub phi: f32,
}

impl Default for Light {
    fn default() -> Self {
        Self {
            kind: LightType::Directional,
            diffuse: [1.0, 1.0, 1.0, 0.0],
            specular: [0.0; 4],
            ambient: [0.0; 4],
            position: [0.0; 3],
            direction: [0.0, 0.0, 1.0],
            range: f32::MAX,
            falloff: 1.0,
            attenuation: [1.0, 0.0, 0.0],
            theta: 0.0,
            phi: std::f32::consts::PI,
        }
    }
}

impl Light {
    pub(super) fn validate(self) -> Result<()> {
        let finite = self
            .diffuse
            .into_iter()
            .chain(self.specular)
            .chain(self.ambient)
            .chain(self.position)
            .chain(self.direction)
            .chain(self.attenuation)
            .chain([self.range, self.falloff, self.theta, self.phi])
            .all(f32::is_finite);
        if !finite
            || self.range < 0.0
            || self.falloff < 0.0
            || self.attenuation.into_iter().any(|v| v < 0.0)
            || !(0.0..=std::f32::consts::PI).contains(&self.phi)
            || !(0.0..=self.phi).contains(&self.theta)
        {
            return Err(Direct3dError::INVALID_PARAMETERS);
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Stream {
    #[serde(with = "serde_bytes")]
    pub bytes: Vec<u8>,
    pub stride: usize,
}

impl Stream {
    fn vertex(&self, index: usize, width: usize) -> Result<&[u8]> {
        if self.stride < width {
            return Err(Direct3dError::INVALID_VERTEX);
        }
        let start = index
            .checked_mul(self.stride)
            .ok_or(Direct3dError::INVALID_VERTEX)?;
        let end = start
            .checked_add(width)
            .ok_or(Direct3dError::INVALID_VERTEX)?;
        self.bytes
            .get(start..end)
            .ok_or(Direct3dError::INVALID_VERTEX)
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct StridedVertices {
    pub position: Option<Stream>,
    pub normal: Option<Stream>,
    pub diffuse: Option<Stream>,
    pub specular: Option<Stream>,
    #[serde(default)]
    pub texture: Vec<Stream>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct VertexFormat {
    position_words: usize,
    transformed: bool,
    normal: bool,
    reserved: bool,
    diffuse: bool,
    specular: bool,
    texture_words: [usize; 8],
}

impl VertexFormat {
    pub fn new(fvf: u32) -> Result<Self> {
        let position_words = match fvf & 0x0e {
            2 => 3,
            4 => 4,
            6 => 4,
            8 => 5,
            10 => 6,
            12 => 7,
            14 => 8,
            _ => return Err(Direct3dError::INVALID_VERTEX),
        };
        let texture_count = ((fvf >> 8) & 0x0f) as usize;
        let transformed = fvf & 0x0e == 4;
        let reserved = fvf & 0x20 != 0;
        let normal = fvf & 0x10 != 0;
        if texture_count > 8
            || fvf & 0xf001 != 0
            || transformed && normal
            || reserved && fvf != FVF_LVERTEX
        {
            return Err(Direct3dError::INVALID_VERTEX);
        }
        let mut texture_words = [0; 8];
        for (index, slot) in texture_words.iter_mut().enumerate() {
            let encoding = (fvf >> (16 + 2 * index)) & 3;
            if index < texture_count {
                *slot = [2, 3, 4, 1][encoding as usize];
            } else if encoding != 0 {
                return Err(Direct3dError::INVALID_VERTEX);
            }
        }
        Ok(Self {
            position_words,
            transformed,
            normal,
            reserved,
            diffuse: fvf & 0x40 != 0,
            specular: fvf & 0x80 != 0,
            texture_words,
        })
    }

    pub const fn legacy(vertex_type: u32) -> Result<u32> {
        match vertex_type {
            1 => Ok(FVF_VERTEX),
            2 => Ok(FVF_LVERTEX),
            3 => Ok(FVF_TLVERTEX),
            _ => Err(Direct3dError::INVALID_VERTEX_TYPE),
        }
    }

    pub fn size(self) -> usize {
        4 * (self.position_words
            + usize::from(self.normal) * 3
            + usize::from(self.reserved)
            + usize::from(self.diffuse)
            + usize::from(self.specular)
            + self.texture_words.iter().sum::<usize>())
    }

    pub fn decode(self, data: &[u8], count: usize, stride: usize) -> Result<Vec<InputVertex>> {
        let size = self.size();
        if count > MAX_VERTICES {
            return Err(Direct3dError::TOO_MANY_VERTICES);
        }
        if stride < size {
            return Err(Direct3dError::INVALID_VERTEX);
        }
        let end = (count.saturating_sub(1))
            .checked_mul(stride)
            .and_then(|at| at.checked_add(size));
        if count != 0 && end.is_none_or(|end| end > data.len()) {
            return Err(Direct3dError::INVALID_VERTEX);
        }
        (0..count)
            .map(|index| self.decode_one(&data[index * stride..][..size]))
            .collect()
    }

    fn decode_one(self, data: &[u8]) -> Result<InputVertex> {
        let mut input = InputVertex::new(self.transformed, self.position_words);
        input.position(&data[..self.position_words * 4])?;
        let mut at = self.position_words * 4 + usize::from(self.reserved) * 4;
        if self.normal {
            input.normal = Some(read_vector(&data[at..at + 12])?);
            at += 12;
        }
        if self.diffuse {
            input.diffuse = Some(argb(read_u32(&data[at..])));
            at += 4;
        }
        if self.specular {
            input.specular = Some(argb(read_u32(&data[at..])));
            at += 4;
        }
        for (slot, words) in self.texture_words.into_iter().enumerate() {
            for coord in input.texcoords[slot].iter_mut().take(words) {
                *coord = read_float(&data[at..])?;
                at += 4;
            }
        }
        Ok(input)
    }

    pub fn decode_strided(
        self,
        streams: &StridedVertices,
        count: usize,
    ) -> Result<Vec<InputVertex>> {
        if count > MAX_VERTICES {
            return Err(Direct3dError::TOO_MANY_VERTICES);
        }
        let position = streams
            .position
            .as_ref()
            .ok_or(Direct3dError::INVALID_VERTEX)?;
        let invalid = Direct3dError::INVALID_VERTEX;
        (0..count)
            .map(|index| {
                let mut input = InputVertex::new(self.transformed, self.position_words);
                input.position(position.vertex(index, self.position_words * 4)?)?;
                if self.normal {
                    input.normal = Some(read_vector(
                        streams.normal.as_ref().ok_or(invalid)?.vertex(index, 12)?,
                    )?);
                }
                if self.diffuse {
                    input.diffuse = Some(argb(read_u32(
                        streams.diffuse.as_ref().ok_or(invalid)?.vertex(index, 4)?,
                    )));
                }
                if self.specular {
                    input.specular = Some(argb(read_u32(
                        streams.specular.as_ref().ok_or(invalid)?.vertex(index, 4)?,
                    )));
                }
                for (slot, words) in self
                    .texture_words
                    .into_iter()
                    .enumerate()
                    .take_while(|(_, words)| *words != 0)
                {
                    let texcoords = streams
                        .texture
                        .get(slot)
                        .ok_or(invalid)?
                        .vertex(index, words * 4)?;
                    for (coord, bytes) in input.texcoords[slot]
                        .iter_mut()
                        .zip(texcoords.chunks_exact(4))
                    {
                        *coord = read_float(bytes)?;
                    }
                }
                Ok(input)
            })
            .collect()
    }

    pub fn encode(self, vertex: &InputVertex, output: &mut Vec<u8>) {
        write_vector(&vertex.position[..3], output);
        if self.transformed {
            write_vector(&vertex.position[3..], output);
        } else {
            write_vector(&vertex.weights[..self.position_words - 3], output);
        }
        if self.reserved {
            output.extend_from_slice(&[0; 4]);
        }
        if self.normal {
            write_vector(&vertex.normal.unwrap_or([0.0; 3]), output);
        }
        if self.diffuse {
            output.extend_from_slice(&pack_argb(vertex.diffuse.unwrap_or([1.0; 4])).to_le_bytes());
        }
        if self.specular {
            output.extend_from_slice(&pack_argb(vertex.specular.unwrap_or([0.0; 4])).to_le_bytes());
        }
        for (coords, count) in vertex.texcoords.iter().zip(self.texture_words) {
            write_vector(&coords[..count], output);
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct InputVertex {
    pub position: [f32; 4],
    pub transformed: bool,
    pub normal: Option<[f32; 3]>,
    pub diffuse: Option<[f32; 4]>,
    pub specular: Option<[f32; 4]>,
    pub texcoords: [[f32; 4]; 8],
    pub weights: [f32; 5],
    pub weight_count: usize,
}

impl InputVertex {
    pub(super) fn new(transformed: bool, position_words: usize) -> Self {
        Self {
            position: [0.0, 0.0, 0.0, 1.0],
            transformed,
            normal: None,
            diffuse: None,
            specular: None,
            texcoords: [[0.0, 0.0, 0.0, 1.0]; 8],
            weights: [0.0; 5],
            weight_count: if transformed { 0 } else { position_words - 3 },
        }
    }

    fn position(&mut self, bytes: &[u8]) -> Result<()> {
        self.position[..3].copy_from_slice(&read_vector::<3>(&bytes[..12])?);
        if self.transformed {
            self.position[3] = read_float(&bytes[12..])?;
            if self.position[3] == 0.0 {
                return Err(Direct3dError::INVALID_VERTEX);
            }
        } else {
            for (slot, word) in self.weights.iter_mut().zip(bytes[12..].chunks_exact(4)) {
                *slot = read_float(word)?;
            }
        }
        Ok(())
    }
}

pub(super) struct Transform<'a> {
    pub world: &'a [Matrix; 6],
    pub view: Matrix,
    pub projection: Matrix,
    pub viewport: Viewport,
    pub width: u32,
    pub height: u32,
    pub lighting: bool,
    pub normalize_normals: bool,
    pub local_viewer: bool,
    pub color_vertex: bool,
    pub material_sources: [u32; 4],
    pub material: Material,
    pub lights: &'a [Light],
    pub ambient: [f32; 4],
    pub fog_mode: u32,
    pub fog_start: f32,
    pub fog_end: f32,
    pub fog_density: f32,
    pub range_fog: bool,
    pub blend_weights: usize,
    pub cache: TransformCache,
}

type NormalMatrix = [[f32; 3]; 3];

#[derive(Default)]
pub(super) struct TransformCache {
    world_normals: [OnceCell<Option<NormalMatrix>>; 6],
    view_normal: OnceCell<Option<NormalMatrix>>,
    eye: OnceCell<Option<[f32; 3]>>,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Processed {
    pub vertex: Vertex,
    pub screen: [f32; 4],
    pub clip: [f32; 4],
    pub view_position: [f32; 3],
    pub view_normal: [f32; 3],
    pub world_position: [f32; 4],
}

impl Transform<'_> {
    pub fn process(&self, input: InputVertex) -> Result<Processed> {
        let mut diffuse = input.diffuse.unwrap_or([1.0; 4]);
        let mut specular = input.specular.unwrap_or([0.0; 4]);
        let mut view_position = [0.0; 3];
        let mut view_normal = [0.0; 3];
        let mut world_position = input.position;
        let (screen, clip, fog) = if input.transformed {
            let [x, y, z, rhw] = input.position;
            let w = rhw.recip();
            let clip = [
                ((x - self.viewport.x as f32) / self.viewport.width as f32 * 2.0 - 1.0) * w,
                (1.0 - (y - self.viewport.y as f32) / self.viewport.height as f32 * 2.0) * w,
                z * w,
                w,
            ];
            (
                [x * w, y * w, z * w, w],
                clip,
                input.specular.map_or(1.0, |rgba| rgba[3]),
            )
        } else {
            if self.blend_weights > input.weight_count {
                return Err(Direct3dError::INVALID_VERTEX);
            }
            let mut world = [0.0; 4];
            let mut world_normal = [0.0; 3];
            let mut remaining = 1.0;
            for index in 0..=self.blend_weights {
                let weight = if index == self.blend_weights {
                    remaining
                } else {
                    input.weights[index]
                };
                remaining -= weight;
                let position = transform(input.position, self.world[index]);
                for axis in 0..4 {
                    world[axis] += weight * position[axis];
                }
                if let Some(normal) = input.normal {
                    let basis = self.cache.world_normals[index]
                        .get_or_init(|| inverse_normal(self.world[index]));
                    let normal = transform_normal(normal, *basis)?;
                    for axis in 0..3 {
                        world_normal[axis] += weight * normal[axis];
                    }
                }
            }
            let camera = transform(world, self.view);
            world_position = world;
            view_position = [camera[0], camera[1], camera[2]];
            if input.normal.is_some() {
                let basis = self
                    .cache
                    .view_normal
                    .get_or_init(|| inverse_normal(self.view));
                view_normal = transform_normal(world_normal, *basis)?;
                if self.normalize_normals {
                    view_normal = normalize(view_normal);
                }
                if self.lighting {
                    let normal = if self.normalize_normals {
                        normalize(world_normal)
                    } else {
                        world_normal
                    };
                    let position = [world[0], world[1], world[2]];
                    let camera_position = if self.local_viewer {
                        *self.cache.eye.get_or_init(|| eye(self.view))
                    } else {
                        None
                    };
                    (diffuse, specular) = self.light(input, position, normal, camera_position);
                }
            }
            let clip = transform(camera, self.projection);
            let [x, y] = self.viewport.project_xy(clip[0], clip[1], clip[3]);
            let depth = self.viewport.min_depth * clip[3]
                + (self.viewport.max_depth - self.viewport.min_depth) * clip[2];
            let fog = if self.fog_mode == 0 {
                1.0
            } else {
                let distance = if self.range_fog {
                    dot(view_position, view_position).sqrt()
                } else {
                    camera[2].abs()
                };
                self.fog(distance)
            };
            ([x, y, depth, clip[3]], clip, fog)
        };
        let w = screen[3];
        let position = [
            (2.0 * screen[0] + w) / self.width as f32 - w,
            w - (2.0 * screen[1] + w) / self.height as f32,
            screen[2],
            w,
        ];
        if !position.into_iter().chain(clip).all(f32::is_finite) {
            return Err(Direct3dError::INVALID_VERTEX);
        }
        Ok(Processed {
            vertex: Vertex {
                position,
                diffuse,
                specular,
                texcoords: input.texcoords,
                fog,
            },
            screen,
            clip,
            view_position,
            view_normal,
            world_position,
        })
    }

    fn fog(&self, distance: f32) -> f32 {
        let attenuation = self.fog_density * distance;
        match self.fog_mode {
            1 => (-attenuation).exp(),
            2 => (-(attenuation * attenuation)).exp(),
            3 if self.fog_start != self.fog_end => {
                (self.fog_end - distance) / (self.fog_end - self.fog_start)
            }
            3 => {
                if distance <= self.fog_end {
                    1.0
                } else {
                    0.0
                }
            }
            _ => 1.0,
        }
        .clamp(0.0, 1.0)
    }

    fn light(
        &self,
        input: InputVertex,
        position: [f32; 3],
        normal: [f32; 3],
        eye: Option<[f32; 3]>,
    ) -> ([f32; 4], [f32; 4]) {
        let mut material = self.material;
        for (slot, color) in [
            &mut material.diffuse,
            &mut material.specular,
            &mut material.ambient,
            &mut material.emissive,
        ]
        .into_iter()
        .enumerate()
        {
            if self.color_vertex {
                *color = match self.material_sources[slot] {
                    1 => input.diffuse.unwrap_or(*color),
                    2 => input.specular.unwrap_or(*color),
                    _ => *color,
                };
            }
        }
        let view_direction = eye.map_or([0.0, 0.0, -1.0], |eye| normalize(subtract(eye, position)));
        let mut diffuse = material.emissive;
        let mut specular = [0.0; 4];
        for (axis, channel) in diffuse.iter_mut().take(3).enumerate() {
            *channel += self.ambient[axis] * material.ambient[axis];
        }
        for light in self.lights {
            let direction = match light.kind {
                LightType::Directional => normalize(light.direction).map(|v| -v),
                LightType::ParallelPoint => normalize(light.position),
                _ => normalize(subtract(light.position, position)),
            };
            let attenuation = match light.kind {
                LightType::Directional | LightType::ParallelPoint => 1.0,
                LightType::Point | LightType::Spot => {
                    let distance = dot(
                        subtract(light.position, position),
                        subtract(light.position, position),
                    )
                    .sqrt();
                    let [constant, linear, quadratic] = light.attenuation;
                    let denominator =
                        constant + linear * distance + quadratic * distance * distance;
                    if distance > light.range || denominator <= 0.0 {
                        continue;
                    }
                    let cone = if light.kind == LightType::Spot {
                        let cos = dot(direction.map(|v| -v), normalize(light.direction));
                        let inside = (light.theta * 0.5).cos();
                        let outside = (light.phi * 0.5).cos();
                        if cos >= inside {
                            1.0
                        } else if cos <= outside {
                            0.0
                        } else {
                            ((cos - outside) / (inside - outside)).powf(light.falloff)
                        }
                    } else {
                        1.0
                    };
                    cone / denominator
                }
            };
            let lambert = dot(normal, direction).max(0.0);
            let half = normalize(std::array::from_fn(|axis| {
                direction[axis] + view_direction[axis]
            }));
            let highlight = if lambert > 0.0 && material.power > 0.0 {
                dot(normal, half).max(0.0).powf(material.power)
            } else {
                0.0
            };
            for axis in 0..3 {
                diffuse[axis] += attenuation
                    * (material.ambient[axis] * light.ambient[axis]
                        + lambert * material.diffuse[axis] * light.diffuse[axis]);
                specular[axis] +=
                    attenuation * highlight * light.specular[axis] * material.specular[axis];
            }
        }
        diffuse[3] = material.diffuse[3];
        (
            diffuse.map(|v| v.clamp(0.0, 1.0)),
            specular.map(|v| v.clamp(0.0, 1.0)),
        )
    }
}

impl Processed {
    pub fn transformed(self) -> Result<InputVertex> {
        let [x, y, z, w] = self.screen;
        if w == 0.0 {
            return Err(Direct3dError::INVALID_VERTEX);
        }
        let rhw = w.recip();
        let mut input = InputVertex::new(true, 4);
        input.position = [x * rhw, y * rhw, z * rhw, rhw];
        input.diffuse = Some(self.vertex.diffuse);
        input.specular = Some([
            self.vertex.specular[0],
            self.vertex.specular[1],
            self.vertex.specular[2],
            self.vertex.fog,
        ]);
        input.texcoords = self.vertex.texcoords;
        Ok(input)
    }
}

pub(super) fn multiply(a: Matrix, b: Matrix) -> Matrix {
    a.map(|row| transform(row, b))
}

pub(super) fn transform(vertex: [f32; 4], matrix: Matrix) -> [f32; 4] {
    std::array::from_fn(|axis| {
        vertex[0] * matrix[0][axis]
            + vertex[1] * matrix[1][axis]
            + vertex[2] * matrix[2][axis]
            + vertex[3] * matrix[3][axis]
    })
}

pub(super) fn inverse_normal(matrix: Matrix) -> Option<NormalMatrix> {
    let [a, b, c, _] = matrix;
    let cofactor = [
        [
            b[1] * c[2] - b[2] * c[1],
            b[2] * c[0] - b[0] * c[2],
            b[0] * c[1] - b[1] * c[0],
        ],
        [
            a[2] * c[1] - a[1] * c[2],
            a[0] * c[2] - a[2] * c[0],
            a[1] * c[0] - a[0] * c[1],
        ],
        [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ],
    ];
    let determinant = dot([a[0], a[1], a[2]], cofactor[0]);
    if determinant == 0.0 {
        return None;
    }
    Some(cofactor.map(|row| row.map(|c| c / determinant)))
}

fn transform_normal(normal: [f32; 3], matrix: Option<NormalMatrix>) -> Result<[f32; 3]> {
    let matrix = matrix.ok_or(Direct3dError::INVALID_MATRIX)?;
    Ok(std::array::from_fn(|axis| {
        normal[0] * matrix[0][axis] + normal[1] * matrix[1][axis] + normal[2] * matrix[2][axis]
    }))
}

pub(super) fn eye(view: Matrix) -> Option<[f32; 3]> {
    let inverse = inverse_normal(view)?;
    Some(inverse.map(|row| -dot([view[3][0], view[3][1], view[3][2]], row)))
}

pub(super) fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

pub(super) fn normalize(value: [f32; 3]) -> [f32; 3] {
    let length = dot(value, value).sqrt();
    if length > 0.0 {
        value.map(|v| v / length)
    } else {
        [0.0; 3]
    }
}

fn subtract(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

pub(super) fn argb(value: u32) -> [f32; 4] {
    [16, 8, 0, 24].map(|shift| ((value >> shift) & 255) as f32 / 255.0)
}

fn pack_argb(value: [f32; 4]) -> u32 {
    let [red, green, blue, alpha] = value.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u32);
    (alpha << 24) | (red << 16) | (green << 8) | blue
}

fn read_u32(bytes: &[u8]) -> u32 {
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

fn read_float(bytes: &[u8]) -> Result<f32> {
    let value = f32::from_bits(read_u32(bytes));
    if value.is_finite() {
        Ok(value)
    } else {
        Err(Direct3dError::INVALID_VERTEX)
    }
}

fn read_vector<const N: usize>(data: &[u8]) -> Result<[f32; N]> {
    let mut value = [0.0; N];
    for (slot, bytes) in value.iter_mut().zip(data.chunks_exact(4)) {
        *slot = read_float(bytes)?;
    }
    Ok(value)
}

fn write_vector(value: &[f32], output: &mut Vec<u8>) {
    for value in value {
        output.extend_from_slice(&value.to_le_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_and_strided_vertex_layouts_preserve_color_and_coordinates() {
        let mut bytes = Vec::new();
        for value in [12.0f32, 6.0, 0.25, 0.5] {
            bytes.extend(value.to_le_bytes());
        }
        bytes.extend(0x80402010u32.to_le_bytes());
        bytes.extend(0xff000000u32.to_le_bytes());
        for value in [0.5f32, 0.25] {
            bytes.extend(value.to_le_bytes());
        }
        let format = VertexFormat::new(FVF_TLVERTEX).unwrap();
        let unpacked = format.decode(&bytes, 1, 32).unwrap()[0];
        assert_eq!(unpacked.position, [12.0, 6.0, 0.25, 0.5]);
        assert_eq!(
            unpacked.diffuse,
            Some([64.0 / 255.0, 32.0 / 255.0, 16.0 / 255.0, 128.0 / 255.0])
        );
        assert_eq!(unpacked.texcoords[0], [0.5, 0.25, 0.0, 1.0]);
        let mut roundtrip = Vec::new();
        format.encode(&unpacked, &mut roundtrip);
        assert_eq!(roundtrip, bytes);
        assert!(format.decode(&bytes, 2, 32).is_err());
    }

    #[test]
    fn world_matrix_translation_uses_direct3d_row_vector_layout() {
        let mut world = IDENTITY;
        world[3] = [10.0, -2.0, 5.0, 1.0];
        let mut scale = IDENTITY;
        scale[0][0] = 2.0;
        assert_eq!(
            transform([2.0, 9.0, 4.0, 1.0], multiply(world, scale)),
            [24.0, 7.0, 9.0, 1.0]
        );
    }
}
