use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::{
    directdraw::{DirectDraw, Handle as SurfaceHandle},
    graphics::{
        AlphaTest, BlendState, RasterState, StencilState, TextureStage, Viewport as RasterViewport,
    },
};

use super::{
    Direct3dError, Result,
    vertices::{IDENTITY, Light, Material, Matrix, Viewport, multiply},
};

const COLOR_OP: usize = 1;
const ALPHA_OP: usize = 4;
pub(super) const STAGES: usize = 8;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StateBlockKind {
    All,
    Pixel,
    Vertex,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum StateKey {
    Render(u32),
    Stage(usize, u32),
    Texture(usize),
    Transform(u32),
    Viewport,
    Material,
    Light(u32),
    LightEnable(u32),
    ClipPlane(u32),
}

impl StateKey {
    fn belongs(self, kind: StateBlockKind) -> bool {
        const VERTEX_STATES: &[u32] = &[
            9, 22, 28, 29, 34, 48, 136, 137, 139, 140, 141, 142, 143, 145, 146, 147, 148, 151, 152,
        ];
        match (kind, self) {
            (StateBlockKind::All, _) => true,
            (StateBlockKind::Vertex, Self::Render(state)) => VERTEX_STATES.contains(&state),
            (StateBlockKind::Pixel, Self::Render(state)) => {
                !VERTEX_STATES.contains(&state) || state == 28 || state == 34
            }
            (StateBlockKind::Vertex, Self::Stage(_, state)) => state == 11 || state == 24,
            (StateBlockKind::Pixel, Self::Stage(_, state)) => state != 11 && state != 24,
            (StateBlockKind::Pixel, Self::Texture(_)) => true,
            (StateBlockKind::Vertex, Self::Texture(_)) => false,
            (StateBlockKind::Vertex, _) => true,
            _ => false,
        }
    }
}

#[derive(Clone)]
pub(super) struct State {
    render: [u32; 153],
    stages: [[u32; 25]; STAGES],
    pub textures: [Option<SurfaceHandle>; STAGES],
    pub world: [Matrix; 6],
    pub view: Matrix,
    pub projection: Matrix,
    pub texture_transforms: [Matrix; STAGES],
    pub viewport: Viewport,
    pub material: Material,
    pub lights: BTreeMap<u32, Light>,
    pub enabled_lights: BTreeSet<u32>,
    pub clip_planes: BTreeMap<u32, [f32; 4]>,
}

impl State {
    pub fn new(viewport: Viewport, has_depth: bool) -> Self {
        let mut render = [0; 153];
        for (state, value) in [
            (3, 1),
            (4, 1),
            (7, u32::from(has_depth)),
            (8, 3),
            (9, 2),
            (12, 13),
            (13, 0xffff_ffff),
            (14, 1),
            (16, 1),
            (17, 1),
            (18, 1),
            (19, 2),
            (20, 1),
            (21, 2),
            (22, 3),
            (23, 4),
            (25, 8),
            (37, 1.0_f32.to_bits()),
            (38, 1.0_f32.to_bits()),
            (44, 1),
            (45, 1),
            (49, 1),
            (53, 1),
            (54, 1),
            (55, 1),
            (56, 8),
            (58, 0xffff_ffff),
            (59, 0xffff_ffff),
            (60, 0xffff_ffff),
            (136, 1),
            (137, 1),
            (141, 1),
            (142, 1),
            (145, 1),
            (146, 2),
        ] {
            render[state] = value;
        }
        let stages = std::array::from_fn(|index| {
            let mut stage = [0; 25];
            for (state, value) in [
                (1, if index == 0 { 4 } else { 1 }),
                (2, 2),
                (3, 1),
                (4, if index == 0 { 2 } else { 1 }),
                (5, 2),
                (6, 1),
                (11, index as u32),
                (12, 1),
                (13, 1),
                (14, 1),
                (16, 1),
                (17, 1),
                (18, 1),
                (21, 1),
            ] {
                stage[state] = value;
            }
            stage
        });
        Self {
            render,
            stages,
            textures: [None; STAGES],
            world: [IDENTITY; 6],
            view: IDENTITY,
            projection: IDENTITY,
            texture_transforms: [IDENTITY; STAGES],
            viewport,
            material: Material::default(),
            lights: BTreeMap::new(),
            enabled_lights: BTreeSet::new(),
            clip_planes: BTreeMap::new(),
        }
    }

    pub fn render(&self, state: u32) -> Result<u32> {
        if valid_render(state) {
            Ok(self.render[state as usize])
        } else {
            Err(Direct3dError::INVALID_PARAMETERS)
        }
    }

    pub fn get(&self, state: usize) -> u32 {
        self.render[state]
    }

    pub fn set_render(&mut self, state: u32, value: u32) -> Result<Vec<StateKey>> {
        if !valid_render(state) {
            return Err(Direct3dError::INVALID_PARAMETERS);
        }
        let admissible = match state {
            3 | 44 | 45 => (1..=5).contains(&value),
            7 => value <= 1,
            8 | 9 | 22 => (1..=3).contains(&value),
            17 => (1..=2).contains(&value),
            18 => (1..=6).contains(&value),
            19 => (1..=13).contains(&value),
            20 => (1..=11).contains(&value),
            21 => (1..=8).contains(&value) && !matches!(value, 5 | 6),
            23 | 25 | 53..=56 => (1..=8).contains(&value),
            35 | 140 => value <= 3,
            36..=38 | 46 => f32::from_bits(value).is_finite(),
            47 => value <= 16,
            49 => (1..=16).contains(&value),
            145..=148 => value <= 2,
            151 => value <= 3,
            152 => value <= 0x3f,
            _ => true,
        };
        if !admissible {
            return Err(Direct3dError::INVALID_PARAMETERS);
        }
        self.render[state as usize] = value;
        let mut changed = vec![StateKey::Render(state)];
        let first = &mut self.stages[0];
        let mut stage = |key: usize, value| {
            first[key] = value;
            changed.push(StateKey::Stage(0, key as u32));
        };
        match state {
            3 => {
                stage(12, value);
                stage(13, value);
                stage(14, value);
            }
            17 => stage(16, value),
            18 => {
                let (min, mip) =
                    [(1, 1), (2, 1), (1, 2), (1, 3), (2, 2), (2, 3)][(value - 1) as usize];
                stage(17, min);
                stage(18, mip);
            }
            21 => {
                let (color_op, alpha_op, alpha_source) = match value {
                    1 | 7 => (2, 2, 2),
                    2 => (4, 2, 2),
                    3 => (13, 2, 1),
                    4 => (4, 4, 2),
                    8 => (7, 2, 1),
                    _ => unreachable!(),
                };
                stage(1, color_op);
                stage(4, alpha_op);
                stage(5, alpha_source);
            }
            43 => stage(15, value),
            44 => stage(13, value),
            45 => stage(14, value),
            46 => stage(19, value),
            49 => stage(21, value),
            _ => {}
        }
        Ok(changed)
    }

    pub fn stage(&self, stage: usize, state: u32) -> Result<u32> {
        if stage >= STAGES || !(1..=24).contains(&state) {
            return Err(Direct3dError::INVALID_PARAMETERS);
        }
        Ok(self.stages[stage][state as usize])
    }

    pub fn set_stage(&mut self, stage: usize, state: u32, value: u32) -> Result<Vec<StateKey>> {
        self.stage(stage, state)?;
        let valid = match state {
            1 | 4 => (1..=24).contains(&value),
            2 | 3 | 5 | 6 => value & !0x3f == 0 && value & 0x0f <= 4,
            7..=10 | 19 | 22 | 23 => f32::from_bits(value).is_finite(),
            11 => value & 0xffff < STAGES as u32 && value >> 16 <= 3,
            12..=14 | 16 => (1..=5).contains(&value),
            17 | 18 => (1..=3).contains(&value),
            21 => (1..=16).contains(&value),
            24 => value == 0 || value & !0x107 == 0 && (1..=4).contains(&(value & 7)),
            _ => true,
        };
        if !valid {
            return Err(Direct3dError::INVALID_PARAMETERS);
        }
        self.stages[stage][state as usize] = value;
        let mut changed = vec![StateKey::Stage(stage, state)];
        if state == 12 {
            self.stages[stage][13] = value;
            self.stages[stage][14] = value;
            changed.extend([StateKey::Stage(stage, 13), StateKey::Stage(stage, 14)]);
        }
        Ok(changed)
    }

    fn matrix_mut(&mut self, state: u32) -> Result<&mut Matrix> {
        match state {
            1 => Ok(&mut self.world[0]),
            2 => Ok(&mut self.view),
            3 => Ok(&mut self.projection),
            4..=6 => Ok(&mut self.world[(state - 3) as usize]),
            16..=23 => Ok(&mut self.texture_transforms[(state - 16) as usize]),
            _ => Err(Direct3dError::INVALID_PARAMETERS),
        }
    }

    pub fn matrix(&self, state: u32) -> Result<Matrix> {
        match state {
            1 => Ok(self.world[0]),
            2 => Ok(self.view),
            3 => Ok(self.projection),
            4..=6 => Ok(self.world[(state - 3) as usize]),
            16..=23 => Ok(self.texture_transforms[(state - 16) as usize]),
            _ => Err(Direct3dError::INVALID_PARAMETERS),
        }
    }

    pub fn set_matrix(&mut self, state: u32, matrix: Matrix, multiply_current: bool) -> Result<()> {
        if !matrix.into_iter().flatten().all(f32::is_finite) {
            return Err(Direct3dError::INVALID_MATRIX);
        }
        let current = self.matrix_mut(state)?;
        let changed = if multiply_current {
            multiply(*current, matrix)
        } else {
            matrix
        };
        if !changed.into_iter().flatten().all(f32::is_finite) {
            return Err(Direct3dError::INVALID_MATRIX);
        }
        *current = changed;
        Ok(())
    }

    pub fn raster(&self, depth: bool) -> Result<RasterState> {
        if self.render[9] == 3
            || self.render[41] != 0
            || self.render[144] != 0
            || self.render[2] != 0
            || self.render[40] != 0
            || self.render[33] != 0
            || self.render[11] != 0
            || self.render[12] != 13
            || self.render[13] != u32::MAX
            || self.render[39] != 0
        {
            return Err(Direct3dError::CONFLICTING_RENDER_STATE);
        }
        if self.render[52] != 0 && !depth {
            return Err(Direct3dError::STENCIL_MISSING);
        }
        let blend = (self.render[27] != 0).then(|| {
            let (source, destination) = match self.render[19] {
                12 => (5, 6),
                13 => (6, 5),
                value => (value, self.render[20]),
            };
            BlendState {
                source,
                destination,
                operation: 1,
            }
        });
        let viewport = self.viewport;
        Ok(RasterState {
            viewport: Some(RasterViewport {
                x: viewport.x as f32,
                y: viewport.y as f32,
                width: viewport.width as f32,
                height: viewport.height as f32,
                min_depth: 0.0,
                max_depth: 1.0,
            }),
            depth_test: depth && self.render[7] != 0,
            depth_write: depth && self.render[7] != 0 && self.render[14] != 0,
            depth_func: self.render[23],
            stencil: (self.render[52] != 0).then(|| StencilState {
                fail: self.render[53],
                depth_fail: self.render[54],
                pass: self.render[55],
                function: self.render[56],
                reference: self.render[57],
                read_mask: self.render[58],
                write_mask: self.render[59],
            }),
            alpha_test: (self.render[15] != 0).then(|| AlphaTest {
                function: self.render[25],
                reference: self.render[24] as u8,
            }),
            blend,
            cull_mode: self.render[22],
            fill_mode: self.render[8],
            color_write_mask: 0x0f,
            fog_color: self.render[34],
            fog_enabled: self.render[28] != 0,
            specular_enabled: self.render[29] != 0,
            texture_factor: self.render[60],
            dither: self.render[26] != 0,
            depth_bias: -(self.render[47] as i32),
        })
    }

    pub fn stages(
        &self,
        draw: &DirectDraw,
        owner: SurfaceHandle,
        target: u64,
    ) -> Result<Vec<TextureStage>> {
        let mut result = Vec::with_capacity(STAGES);
        for (stage, value) in self.stages.iter().enumerate() {
            if value[COLOR_OP] == 1 {
                break;
            }
            let color_args = [1, value[2], value[3]];
            let alpha_args = [1, value[5], value[6]];
            if [value[COLOR_OP], value[ALPHA_OP]]
                .into_iter()
                .any(|op| op == 17)
            {
                return Err(Direct3dError::UNSUPPORTED_COLOR_OPERATION);
            }
            if value[16] > 2 || value[17] > 2 || value[19] != 0 {
                return Err(Direct3dError::UNSUPPORTED_TEXTURE_FILTER);
            }
            let (texture, palette, mipmaps) = if let Some(handle) = self.textures[stage] {
                if self.render[4] == 0
                    || (stage == 0 && (self.render[5] != 0 || self.render[6] != 0))
                    || self.render[128 + stage] != 0
                {
                    return Err(Direct3dError::CONFLICTING_RENDER_STATE);
                }
                let surface = draw.surface_for_draw(handle).map_err(Direct3dError::from)?;
                if surface.owner != owner
                    || !surface.texture_eligible
                    || surface.texture.id() == target
                {
                    return Err(Direct3dError::WRONG_TEXTURE_FORMAT);
                }
                let (lod, levels) = draw.texture_mip_chain(handle)?;
                let clamp =
                    lod.max(value[20])
                        .min(levels.len().saturating_sub(1) as u32) as usize;
                let mut levels = levels.into_iter().skip(clamp);
                let texture = levels.next().unwrap_or(surface.texture);
                if texture.id() == target {
                    return Err(Direct3dError::WRONG_TEXTURE_FORMAT);
                }
                let mipmaps: Vec<_> = if value[18] == 1 {
                    Vec::new()
                } else {
                    levels.collect()
                };
                if mipmaps.iter().any(|texture| texture.id() == target) {
                    return Err(Direct3dError::WRONG_TEXTURE_FORMAT);
                }
                (Some(texture), surface.palette, mipmaps)
            } else if needs_texture(value[COLOR_OP], color_args)
                || needs_texture(value[ALPHA_OP], alpha_args)
            {
                break;
            } else {
                (None, None, Vec::new())
            };
            result.push(TextureStage {
                texture,
                mipmaps,
                palette,
                coordinate: stage as u8,
                color_op: value[COLOR_OP],
                color_args,
                alpha_op: value[ALPHA_OP],
                alpha_args,
                address_u: value[13],
                address_v: value[14],
                mag_filter: value[16],
                min_filter: value[17],
                mip_filter: value[18],
                constant: 0,
                result_arg: 1,
                border_color: value[15],
                bump_matrix: [7, 8, 9, 10].map(|key| f32::from_bits(value[key])),
                bump_scale: f32::from_bits(value[22]),
                bump_offset: f32::from_bits(value[23]),
                projected: value[24] & 0x100 != 0,
            });
        }
        Ok(result)
    }

    pub fn texture_coordinates(&self, stage: usize) -> (u32, u32, Matrix) {
        (
            self.stages[stage][11],
            self.stages[stage][24],
            self.texture_transforms[stage],
        )
    }

    pub fn keys(&self, kind: StateBlockKind) -> BTreeSet<StateKey> {
        let mut keys = (1..=152)
            .filter(|&state| valid_render(state))
            .map(StateKey::Render)
            .collect::<BTreeSet<_>>();
        keys.extend((0..STAGES).map(StateKey::Texture));
        for stage in 0..STAGES {
            keys.extend((1..=24).map(|state| StateKey::Stage(stage, state)));
        }
        keys.extend((1..=6).chain(16..=23).map(StateKey::Transform));
        keys.extend([StateKey::Viewport, StateKey::Material]);
        keys.extend(self.lights.keys().copied().map(StateKey::Light));
        keys.extend(
            self.enabled_lights
                .iter()
                .copied()
                .map(StateKey::LightEnable),
        );
        keys.extend(self.clip_planes.keys().copied().map(StateKey::ClipPlane));
        keys.retain(|key| key.belongs(kind));
        keys
    }

    pub fn copy_state(&mut self, source: &Self, key: StateKey) {
        match key {
            StateKey::Render(state) => self.render[state as usize] = source.render[state as usize],
            StateKey::Stage(stage, state) => {
                self.stages[stage][state as usize] = source.stages[stage][state as usize]
            }
            StateKey::Texture(stage) => self.textures[stage] = source.textures[stage],
            StateKey::Transform(state) => {
                if let (Ok(target), Ok(value)) = (self.matrix_mut(state), source.matrix(state)) {
                    *target = value;
                }
            }
            StateKey::Viewport => self.viewport = source.viewport,
            StateKey::Material => self.material = source.material,
            StateKey::Light(index) => copy_entry(&mut self.lights, &source.lights, index),
            StateKey::LightEnable(index) => {
                if source.enabled_lights.contains(&index) {
                    self.enabled_lights.insert(index);
                } else {
                    self.enabled_lights.remove(&index);
                }
            }
            StateKey::ClipPlane(index) => {
                copy_entry(&mut self.clip_planes, &source.clip_planes, index)
            }
        }
    }
}

fn copy_entry<T: Copy>(target: &mut BTreeMap<u32, T>, source: &BTreeMap<u32, T>, index: u32) {
    if let Some(&value) = source.get(&index) {
        target.insert(index, value);
    } else {
        target.remove(&index);
    }
}

fn valid_render(key: u32) -> bool {
    matches!(key, 1..=41 | 43..=60 | 64..=95 | 128..=148 | 151..=152)
}

fn needs_texture(op: u32, args: [u32; 3]) -> bool {
    let uses_texture = |argument: usize| args[argument] & 0x0f == 2;
    match op {
        1 => false,
        2 => uses_texture(1),
        3 => uses_texture(2),
        13 | 15 | 22 | 23 => true,
        _ => uses_texture(1) || uses_texture(2),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_filter_aliases_only_change_stage_zero() {
        let mut state = State::new(Viewport::full(64, 64), false);
        state.set_render(18, 6).unwrap();
        assert_eq!(state.stage(0, 17).unwrap(), 2);
        assert_eq!(state.stage(0, 18).unwrap(), 3);
        assert_eq!(state.stage(1, 17).unwrap(), 1);
        assert!(state.set_stage(8, 17, 3).is_err());
        assert!(state.set_render(7, 2).is_err());
    }

    #[test]
    fn pixel_capture_preserves_vertex_transform() {
        let before = State::new(Viewport::full(64, 64), false);
        let mut changed = before.clone();
        changed.set_render(19, 5).unwrap();
        let mut matrix = IDENTITY;
        matrix[3][0] = 42.0;
        changed.set_matrix(1, matrix, false).unwrap();
        for key in before.keys(StateBlockKind::Pixel) {
            changed.copy_state(&before, key);
        }
        assert_eq!(changed.render(19).unwrap(), 2);
        assert_eq!(changed.matrix(1).unwrap(), matrix);
    }
}
