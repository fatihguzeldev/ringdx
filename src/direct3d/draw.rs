use std::ops::Range;

use serde::{Deserialize, Serialize};

use crate::{
    directdraw::{DirectDraw, SurfaceForDraw},
    graphics::{Draw, Rect, Topology, Vertex},
};

use super::{
    Direct3dError, Result,
    state::State,
    vertices::{InputVertex, Light, Processed, Transform, argb, dot, normalize, transform},
};

const MAX_PRIMITIVES: usize = u16::MAX as usize;
const MAX_CLIPPED_VERTICES: usize = 512 * 1024;

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct ClipStatus {
    pub flags: u32,
    pub status: u32,
    pub extents: [f32; 6],
}

impl ClipStatus {
    pub(super) fn validate(self) -> Result<()> {
        if self.flags & !7 != 0 || !self.extents.into_iter().all(f32::is_finite) {
            return Err(Direct3dError::INVALID_PARAMETERS);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
pub struct Statistics {
    pub triangles_drawn: u32,
    pub lines_drawn: u32,
    pub points_drawn: u32,
    pub spans_drawn: u32,
    pub vertices_processed: u32,
}

impl Statistics {
    pub(super) fn add(&mut self, other: Self) {
        self.triangles_drawn = self.triangles_drawn.saturating_add(other.triangles_drawn);
        self.lines_drawn = self.lines_drawn.saturating_add(other.lines_drawn);
        self.points_drawn = self.points_drawn.saturating_add(other.points_drawn);
        self.spans_drawn = self.spans_drawn.saturating_add(other.spans_drawn);
        self.vertices_processed = self
            .vertices_processed
            .saturating_add(other.vertices_processed);
    }
}

pub(super) fn transform_for<'a>(
    state: &'a State,
    lights: &'a [Light],
    width: u32,
    height: u32,
) -> Transform<'a> {
    Transform {
        world: &state.world,
        view: state.view,
        projection: state.projection,
        viewport: state.viewport,
        width,
        height,
        lighting: state.get(137) != 0,
        normalize_normals: state.get(143) != 0,
        local_viewer: state.get(142) != 0,
        color_vertex: state.get(141) != 0,
        material_sources: [145, 146, 147, 148].map(|i| state.get(i)),
        material: state.material,
        lights,
        ambient: argb(state.get(139)),
        fog_mode: if state.get(35) != 0 {
            state.get(35)
        } else {
            state.get(140)
        },
        fog_start: f32::from_bits(state.get(36)),
        fog_end: f32::from_bits(state.get(37)),
        fog_density: f32::from_bits(state.get(38)),
        range_fog: state.get(48) != 0,
        blend_weights: state.get(151) as usize,
        cache: Default::default(),
    }
}

pub(super) fn active_lights(state: &State) -> Vec<Light> {
    state
        .enabled_lights
        .iter()
        .filter_map(|index| state.lights.get(index).copied())
        .collect()
}

pub(super) struct DrawInput<'a> {
    pub primitive: u32,
    pub vertices: &'a [InputVertex],
    pub indices: Option<&'a [u16]>,
}

pub(super) struct PreparedDraw {
    pub command: Option<Draw>,
    pub statistics: Statistics,
    pub clip_status: ClipStatus,
}

pub(super) fn prepare(
    state: &State,
    lights: &[Light],
    target: SurfaceForDraw,
    draw: &DirectDraw,
    input: DrawInput<'_>,
    clip_status: ClipStatus,
) -> Result<PreparedDraw> {
    let target_size = target.texture.desc();
    check_viewport(state, target_size.width, target_size.height)?;
    let (topology, indices) =
        primitive_indices(input.primitive, input.vertices.len(), input.indices)?;
    let statistic = match topology {
        Topology::PointList => Statistics {
            points_drawn: indices.len() as u32,
            ..Statistics::default()
        },
        Topology::LineList => Statistics {
            lines_drawn: (indices.len() / 2) as u32,
            ..Statistics::default()
        },
        Topology::TriangleList => Statistics {
            triangles_drawn: (indices.len() / 3) as u32,
            ..Statistics::default()
        },
    };
    let statistics = Statistics {
        vertices_processed: input.vertices.len() as u32,
        ..statistic
    };
    let raster = state.raster(target.depth.is_some())?;
    if topology == Topology::LineList && (state.get(10) != 0 || state.get(16) == 0) {
        return Err(Direct3dError::CONFLICTING_RENDER_STATE);
    }
    if raster.stencil.is_some()
        && target
            .depth
            .as_ref()
            .is_some_and(|d| d.desc().format != crate::graphics::PixelFormat::Depth24Stencil8)
    {
        return Err(Direct3dError::STENCIL_MISSING);
    }
    let stages = state.stages(draw, target.owner, target.texture.id())?;
    let transform = transform_for(state, lights, target_size.width, target_size.height);
    let mut vertices = input
        .vertices
        .iter()
        .map(|&input| transform.process(input))
        .collect::<Result<Vec<_>>>()?;
    for vertex in &mut vertices {
        texcoords_for(state, stages.len(), vertex)?;
    }
    let clip_status = update_clip_status(state, clip_status, &vertices);
    let user_planes = (0..6)
        .filter(|index| state.get(152) & (1 << index) != 0)
        .map(|index| {
            state
                .clip_planes
                .get(&index)
                .copied()
                .ok_or(Direct3dError::CONFLICTING_RENDER_STATE)
        })
        .collect::<Result<Vec<_>>>()?;
    let (vertices, indices) = clip_geometry(state, topology, vertices, indices, &user_planes)?;
    let command = (!indices.is_empty()).then_some(Draw {
        target: target.texture,
        depth: target.depth,
        vertices,
        indices,
        topology,
        stages,
        state: raster,
    });
    Ok(PreparedDraw {
        command,
        statistics,
        clip_status,
    })
}

pub(super) fn check_viewport(state: &State, width: u32, height: u32) -> Result<()> {
    let viewport = state.viewport;
    viewport.validate()?;
    if viewport.x + viewport.width > width || viewport.y + viewport.height > height {
        return Err(Direct3dError::INVALID_PARAMETERS);
    }
    Ok(())
}

fn texcoords_for(state: &State, stages: usize, vertex: &mut Processed) -> Result<()> {
    let original = vertex.vertex.texcoords;
    for stage in 0..stages {
        let (coord, flags, matrix) = state.texture_coordinates(stage);
        let vector = match coord >> 16 {
            1 => [
                vertex.view_normal[0],
                vertex.view_normal[1],
                vertex.view_normal[2],
                1.0,
            ],
            2 => [
                vertex.view_position[0],
                vertex.view_position[1],
                vertex.view_position[2],
                1.0,
            ],
            3 => {
                let normal = normalize(vertex.view_normal);
                let incident = normalize(vertex.view_position);
                let distance = 2.0 * dot(normal, incident);
                [
                    incident[0] - distance * normal[0],
                    incident[1] - distance * normal[1],
                    incident[2] - distance * normal[2],
                    1.0,
                ]
            }
            _ => original[(coord & 0xffff) as usize],
        };
        let value = if flags == 0 {
            vector
        } else {
            let mut value = transform(vector, matrix);
            let components = (flags & 7) as usize;
            if flags & 0x100 != 0 {
                if components < 2 {
                    return Err(Direct3dError::UNSUPPORTED_COLOR_OPERATION);
                }
                let divisor = value[components - 1];
                value[components - 1..].fill(0.0);
                value[3] = divisor;
            } else {
                value[components..].fill(0.0);
            }
            value
        };
        if !value.into_iter().all(f32::is_finite) {
            return Err(Direct3dError::INVALID_VERTEX);
        }
        vertex.vertex.texcoords[stage] = value;
    }
    Ok(())
}

pub(super) fn primitive_indices(
    primitive: u32,
    count: usize,
    indexes: Option<&[u16]>,
) -> Result<(Topology, Vec<u32>)> {
    let index_count = indexes.map_or(count, <[u16]>::len);
    let at = |index: usize| indexes.map_or(index as u32, |indexes| u32::from(indexes[index]));
    let (topology, primitives, width) = match primitive {
        1 => (Topology::PointList, index_count, 1),
        2 => (Topology::LineList, index_count / 2, 2),
        3 => (Topology::LineList, index_count.saturating_sub(1), 2),
        4 => (Topology::TriangleList, index_count / 3, 3),
        5 | 6 => (Topology::TriangleList, index_count.saturating_sub(2), 3),
        _ => return Err(Direct3dError::INVALID_PRIMITIVE),
    };
    if primitives > MAX_PRIMITIVES {
        return Err(Direct3dError::TOO_MANY_PRIMITIVES);
    }
    if matches!(primitive, 2 | 4) && !index_count.is_multiple_of(width) {
        return Err(Direct3dError::INVALID_PARAMETERS);
    }
    if indexes.is_some_and(|indices| indices.iter().any(|&index| index as usize >= count)) {
        return Err(Direct3dError::INVALID_VERTEX);
    }
    let mut result = Vec::with_capacity(primitives * width);
    match primitive {
        3 => {
            for i in 0..primitives {
                result.extend([at(i), at(i + 1)]);
            }
        }
        5 => {
            for i in 0..primitives {
                let odd = i & 1;
                result.extend([at(i + odd), at(i + 1 - odd), at(i + 2)]);
            }
        }
        6 => {
            for i in 0..primitives {
                result.extend([at(0), at(i + 1), at(i + 2)]);
            }
        }
        _ => result.extend((0..index_count).map(at)),
    }
    Ok((topology, result))
}

fn clip_geometry(
    state: &State,
    topology: Topology,
    vertices: Vec<Processed>,
    indices: Vec<u32>,
    user_planes: &[[f32; 4]],
) -> Result<(Vec<Vertex>, Vec<u32>)> {
    let vertex_width = match topology {
        Topology::PointList => 1,
        Topology::LineList => 2,
        Topology::TriangleList => 3,
    };
    let flat = state.get(9) == 1 && vertex_width > 1;
    let built_in = state.get(136) != 0;
    let plane_count = usize::from(built_in) * 6 + user_planes.len();
    if !flat
        && (plane_count == 0
            || vertices.iter().all(|vertex| {
                (0..plane_count)
                    .all(|plane| distance(state, vertex, plane, built_in, user_planes) >= 0.0)
            }))
    {
        return Ok((vertices.into_iter().map(|x| x.vertex).collect(), indices));
    }
    let mut out_vertices = Vec::with_capacity(indices.len());
    let mut polygon = Vec::with_capacity(16);
    let mut scratch = Vec::with_capacity(16);
    for primitive in indices.chunks_exact(vertex_width) {
        polygon.clear();
        polygon.extend(primitive.iter().map(|&index| vertices[index as usize]));
        if flat {
            let color = polygon[0].vertex.diffuse;
            let specular = polygon[0].vertex.specular;
            for vertex in &mut polygon {
                vertex.vertex.diffuse = color;
                vertex.vertex.specular = specular;
            }
        }
        for plane in 0..plane_count {
            if polygon.is_empty() {
                break;
            }
            let dist = |v: &Processed| distance(state, v, plane, built_in, user_planes);
            if vertex_width <= 2 {
                let a = dist(&polygon[0]);
                let b = dist(polygon.last().expect("nonempty polygon"));
                if a < 0.0 && b < 0.0 {
                    polygon.clear();
                } else if a < 0.0 {
                    polygon[0] = interpolate(polygon[0], polygon[1], a / (a - b));
                } else if b < 0.0 {
                    polygon[1] = interpolate(polygon[0], polygon[1], a / (a - b));
                }
                continue;
            }
            scratch.clear();
            let mut prev = *polygon.last().expect("nonempty polygon");
            let mut old = dist(&prev);
            for &new in &polygon {
                let new_distance = dist(&new);
                if (old < 0.0) != (new_distance < 0.0) {
                    scratch.push(interpolate(prev, new, old / (old - new_distance)));
                }
                if new_distance >= 0.0 {
                    scratch.push(new);
                }
                prev = new;
                old = new_distance;
            }
            std::mem::swap(&mut polygon, &mut scratch);
        }
        let additional = if vertex_width == 3 {
            polygon.len().saturating_sub(2) * 3
        } else {
            polygon.len()
        };
        if out_vertices.len() + additional > MAX_CLIPPED_VERTICES {
            return Err(Direct3dError::OUT_OF_MEMORY);
        }
        if vertex_width == 3 {
            for index in 2..polygon.len() {
                out_vertices.extend([
                    polygon[0].vertex,
                    polygon[index - 1].vertex,
                    polygon[index].vertex,
                ]);
            }
        } else {
            out_vertices.extend(polygon.iter().map(|entry| entry.vertex));
        }
    }
    let indices = (0..out_vertices.len() as u32).collect();
    Ok((out_vertices, indices))
}

fn distance(
    state: &State,
    vertex: &Processed,
    plane: usize,
    built_in: bool,
    user_planes: &[[f32; 4]],
) -> f32 {
    if built_in && plane < 6 {
        let [x, y, z, w] = vertex.clip;
        let [left, right, bottom, top] = state.viewport.viewport_bounds();
        [
            x - left * w,
            right * w - x,
            top * w - y,
            y - bottom * w,
            z,
            w - z,
        ][plane]
    } else {
        vertex
            .world_position
            .into_iter()
            .zip(user_planes[plane - usize::from(built_in) * 6])
            .map(|(v, p)| v * p)
            .sum()
    }
}

fn interpolate(a: Processed, b: Processed, amount: f32) -> Processed {
    fn lerp<const N: usize>(a: [f32; N], b: [f32; N], t: f32) -> [f32; N] {
        std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
    }
    Processed {
        vertex: Vertex {
            position: lerp(a.vertex.position, b.vertex.position, amount),
            diffuse: lerp(a.vertex.diffuse, b.vertex.diffuse, amount),
            specular: lerp(a.vertex.specular, b.vertex.specular, amount),
            texcoords: std::array::from_fn(|i| {
                lerp(a.vertex.texcoords[i], b.vertex.texcoords[i], amount)
            }),
            fog: a.vertex.fog + (b.vertex.fog - a.vertex.fog) * amount,
        },
        screen: lerp(a.screen, b.screen, amount),
        clip: lerp(a.clip, b.clip, amount),
        view_position: lerp(a.view_position, b.view_position, amount),
        view_normal: lerp(a.view_normal, b.view_normal, amount),
        world_position: lerp(a.world_position, b.world_position, amount),
    }
}

pub(super) fn update_clip_status(
    state: &State,
    mut status: ClipStatus,
    vertices: &[Processed],
) -> ClipStatus {
    if vertices.is_empty() || status.flags == 0 {
        return status;
    }
    let mut union = 0;
    let mut intersection = 0x3f;
    let mut extent = [f32::MAX, f32::MIN, f32::MAX, f32::MIN, f32::MAX, f32::MIN];
    for vertex in vertices {
        let mut mask = 0;
        for plane in 0..6 {
            if distance(state, vertex, plane, true, &[]) < 0.0 {
                mask |= 1 << plane;
            }
        }
        union |= mask;
        intersection &= mask;
        let [x, y, z, w] = vertex.screen;
        if w != 0.0 {
            for (axis, value) in [x / w, y / w, z / w].into_iter().enumerate() {
                extent[axis * 2] = extent[axis * 2].min(value);
                extent[axis * 2 + 1] = extent[axis * 2 + 1].max(value);
            }
        }
    }
    if status.flags & 1 != 0 {
        status.status = union | (intersection << 12);
    }
    let elements = if status.flags & 4 != 0 {
        6
    } else if status.flags & 2 != 0 {
        4
    } else {
        0
    };
    if extent[0] <= extent[1] {
        status.extents[..elements].copy_from_slice(&extent[..elements]);
    }
    status
}

pub(super) fn sphere_visibility(state: &State, center: [f32; 3], radius: f32) -> Result<u32> {
    if !center.into_iter().all(f32::is_finite) || !radius.is_finite() || radius < 0.0 {
        return Err(Direct3dError::INVALID_PARAMETERS);
    }
    let matrix = super::vertices::multiply(
        super::vertices::multiply(state.world[0], state.view),
        state.projection,
    );
    let [left, right, bottom, top] = state.viewport.viewport_bounds();
    let column = |column: usize| matrix.map(|row| row[column]);
    let combine =
        |a: [f32; 4], b: [f32; 4], scale: f32| std::array::from_fn(|i| a[i] + b[i] * scale);
    let x = column(0);
    let y = column(1);
    let near = column(2);
    let w = column(3);
    let planes = [
        combine(x, w, -left),
        combine(w.map(|v| v * right), x, -1.0),
        combine(w.map(|v| v * top), y, -1.0),
        combine(y, w, -bottom),
        near,
        combine(w, near, -1.0),
    ];
    let mut visibility = 0;
    let mut classification = 0;
    for (index, [x, y, z, w]) in planes.into_iter().enumerate() {
        let normal = [x, y, z];
        let distance = dot(normal, center) + w;
        let projected = radius * dot(normal, normal).sqrt();
        let plane = if distance < -projected {
            2
        } else if distance < projected {
            1
        } else {
            0
        };
        classification = classification.max(plane);
        visibility |= plane << (2 * (index + 1));
    }
    Ok(visibility | classification)
}

pub(super) fn viewport_rect(state: &State) -> Rect {
    let viewport = state.viewport;
    Rect {
        left: viewport.x as i32,
        top: viewport.y as i32,
        right: (viewport.x + viewport.width) as i32,
        bottom: (viewport.y + viewport.height) as i32,
    }
}

pub(super) fn span(first: u16, count: u32) -> Range<usize> {
    usize::from(first)..usize::from(first) + count as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_strips_with_alternating_winding() {
        assert_eq!(
            primitive_indices(5, 5, None).unwrap().1,
            [0, 1, 2, 2, 1, 3, 2, 3, 4]
        );
        assert_eq!(primitive_indices(6, 4, None).unwrap().1, [0, 1, 2, 0, 2, 3]);
        assert!(primitive_indices(4, 3, Some(&[0, 1, 9])).is_err());
    }
}
