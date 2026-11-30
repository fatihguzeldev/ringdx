use std::{collections::BTreeMap, sync::Arc};

use crate::{
    direct3d::{
        Light, LightType, Material, Matrix,
        vertices::{IDENTITY, argb, eye, inverse_normal},
    },
    graphics::{VertexLight, VertexLighting},
};

use super::{Error, Result};

#[derive(Clone)]
pub(super) struct Lighting {
    pub(super) material: Material,
    lights: BTreeMap<u32, (Light, bool)>,
    ambient: u32,
    pub(super) uniform: Arc<VertexLighting>,
}

impl Default for Lighting {
    fn default() -> Self {
        let material = Material::default();
        Self {
            material,
            lights: BTreeMap::new(),
            ambient: 0,
            uniform: Arc::new(VertexLighting {
                world: IDENTITY,
                view: IDENTITY,
                normal_view: [IDENTITY[0], IDENTITY[1], IDENTITY[2]],
                normal_world: [IDENTITY[0], IDENTITY[1], IDENTITY[2]],
                eye: [0.; 4],
                diffuse: material.diffuse,
                ambient: material.ambient,
                specular: material.specular,
                emissive: material.emissive,
                scene_ambient: [0.; 4],
                power: [material.power, 0., 0., 0.],
                sources: [1, 2, 0, 0],
                // Lighting, color vertex, local viewer, and normal normalization.
                flags: [1, 1, 1, 0],
                lights: [VertexLight::default(); 8],
            }),
        }
    }
}

impl Lighting {
    pub(super) fn transform(&mut self, state: u32, matrix: Matrix) {
        match state {
            256 => {
                let uniform = Arc::make_mut(&mut self.uniform);
                uniform.world = matrix;
                uniform.normal_world = inverse_normal(matrix)
                    .unwrap_or_default()
                    .map(|[x, y, z]| [x, y, z, 0.]);
            }
            2 => {
                let [x, y, z] = eye(matrix).unwrap_or_default();
                let u = Arc::make_mut(&mut self.uniform);
                u.view = matrix;
                u.normal_view = inverse_normal(matrix)
                    .unwrap_or_default()
                    .map(|[x, y, z]| [x, y, z, 0.]);
                u.eye = [x, y, z, 0.];
            }
            _ => {}
        }
    }

    pub(super) fn set_material(&mut self, material: Material) -> Result<()> {
        material.validate().map_err(|_| Error::INVALID_CALL)?;
        if self.material != material {
            self.material = material;
            let uniform = Arc::make_mut(&mut self.uniform);
            uniform.diffuse = material.diffuse;
            uniform.ambient = material.ambient;
            uniform.specular = material.specular;
            uniform.emissive = material.emissive;
            uniform.power[0] = material.power;
        }
        Ok(())
    }

    pub(super) fn set_light(&mut self, index: u32, light: Light) -> Result<()> {
        light.validate().map_err(|_| Error::INVALID_CALL)?;
        if light.kind == LightType::ParallelPoint {
            return Err(Error::INVALID_CALL);
        }
        let enabled = self.lights.get(&index).is_some_and(|(_, enabled)| *enabled);
        self.lights.insert(index, (light, enabled));
        if enabled {
            self.update_lights();
        }
        Ok(())
    }

    pub(super) fn enable(&mut self, index: u32, enabled: bool) -> Result<()> {
        if self
            .lights
            .get(&index)
            .is_some_and(|(_, old)| *old == enabled)
        {
            return Ok(());
        }
        if enabled && self.lights.values().filter(|(_, on)| *on).count() >= 8 {
            return Err(Error::INVALID_CALL);
        }
        self.lights.entry(index).or_default().1 = enabled;
        self.update_lights();
        Ok(())
    }

    pub(super) fn indices(&self) -> impl Iterator<Item = u32> + '_ {
        self.lights.keys().copied()
    }

    pub(super) fn light(&self, index: u32) -> Result<(Light, bool)> {
        self.lights.get(&index).copied().ok_or(Error::INVALID_CALL)
    }

    pub(super) fn enabled_lights(&self) -> impl Iterator<Item = Light> + '_ {
        self.lights
            .values()
            .filter_map(|(light, on)| on.then_some(*light))
    }

    fn update_lights(&mut self) {
        let uniform = Arc::make_mut(&mut self.uniform);
        uniform.lights.fill(VertexLight::default());
        for (slot, (light, _)) in uniform
            .lights
            .iter_mut()
            .zip(self.lights.values().filter(|(_, on)| *on))
        {
            let [x, y, z] = light.position;
            let [dx, dy, dz] = light.direction;
            let [c, l, q] = light.attenuation;
            let kind = match light.kind {
                LightType::Point => 1.,
                LightType::Spot => 2.,
                LightType::Directional => 3.,
                LightType::ParallelPoint => unreachable!(),
            };
            *slot = VertexLight {
                diffuse: light.diffuse,
                specular: light.specular,
                ambient: light.ambient,
                position_range: [x, y, z, light.range],
                direction_type: [dx, dy, dz, kind],
                attenuation: [c, l, q, 0.],
                cone: [
                    (light.theta * 0.5).cos(),
                    (light.phi * 0.5).cos(),
                    light.falloff,
                    0.,
                ],
            };
        }
    }

    pub(super) fn render(&self, state: u32) -> u32 {
        match state {
            137 => self.uniform.flags[0],
            139 => self.ambient,
            141..=143 => self.uniform.flags[(state - 140) as usize],
            145..=148 => self.uniform.sources[(state - 145) as usize],
            _ => unreachable!(),
        }
    }

    pub(super) fn set_render(&mut self, state: u32, value: u32) -> Result<()> {
        if (145..=148).contains(&state) && value > 2 {
            return Err(Error::INVALID_CALL);
        }
        if self.render(state) == value {
            return Ok(());
        }
        let uniform = Arc::make_mut(&mut self.uniform);
        match state {
            137 => uniform.flags[0] = u32::from(value != 0),
            139 => {
                self.ambient = value;
                uniform.scene_ambient = argb(value);
            }
            141..=143 => uniform.flags[(state - 140) as usize] = u32::from(value != 0),
            145..=148 => uniform.sources[(state - 145) as usize] = value,
            _ => unreachable!(),
        }
        Ok(())
    }
}
