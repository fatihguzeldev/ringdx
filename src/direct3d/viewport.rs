mod descriptor;
mod vertices;
use super::clear::ClearDepth;
use super::*;
pub use vertices::{LightData, TransformData};

impl Device {
    /// D3D3 packs two bits per frustum plane and an overall classification.
    /// D3D7 returns clip union/intersection masks and honors enabled user planes.
    pub fn compute_sphere_visibility(
        &self,
        view: Version,
        spheres: &[([f32; 3], f32)],
    ) -> Result<Vec<u32>> {
        if !matches!(view, Version::V3 | Version::V7) {
            return Err(Direct3dError::NO_INTERFACE);
        }
        self.at_least(view)?;
        let m = transform::multiply(
            transform::multiply(self.state.world[0], self.state.view),
            self.state.projection,
        );
        let [left, right, bottom, top] = self.viewport().viewport_bounds();
        let mut planes = [[0.; 4]; 12];
        for (i, row) in m.into_iter().enumerate() {
            let [x, y, z, w] = row;
            let distances = [
                x - left * w,
                right * w - x,
                top * w - y,
                y - bottom * w,
                z,
                w - z,
            ];
            for (j, d) in distances.into_iter().enumerate() {
                planes[j][i] = d;
            }
        }
        planes[6..].copy_from_slice(&self.state.planes);
        let enabled = 0x3f
            | if view == Version::V7 {
                self.state.render[152] << 6
            } else {
                0
            };
        let mut normalized = Vec::new();
        for (i, p) in planes.into_iter().enumerate() {
            if enabled & (1 << i) == 0 {
                continue;
            }
            let len = transform::dot([p[0], p[1], p[2]], [p[0], p[1], p[2]]).sqrt();
            if !len.is_finite() || len == 0. {
                return Err(Direct3dError::INVALID_MATRIX);
            }
            normalized.push((i, p.map(|v| v / len)));
        }
        spheres
            .iter()
            .map(|&(pos, radius)| {
                if !pos.into_iter().chain([radius]).all(f32::is_finite) || radius < 0. {
                    return Err(Direct3dError::INVALID_PARAMETERS);
                }
                let mut mask = 0;
                let mut overall = 0;
                for &(i, p) in &normalized {
                    let d = pos[0] * p[0] + pos[1] * p[1] + pos[2] * p[2] + p[3];
                    let intersect = if view == Version::V3 {
                        d.abs() <= radius
                    } else {
                        d.abs() < radius
                    };
                    let class = if intersect {
                        1
                    } else if d < -radius {
                        2
                    } else {
                        0
                    };
                    if view == Version::V3 {
                        mask |= class << (2 + 2 * i);
                        overall = overall.max(class);
                    } else if class != 0 {
                        mask |= 1 << i;
                        if class == 2 {
                            mask |= 1 << (12 + i);
                        }
                    }
                }
                Ok(mask | overall)
            })
            .collect()
    }
    pub fn transform_vertices(
        &self,
        v: &ViewportObject,
        kind: VertexType,
        bytes: &[u8],
        count: usize,
        lighting: bool,
    ) -> Result<Vec<u8>> {
        if v.data.borrow().owner != Some(self.id) {
            return Err(Direct3dError::INVALID_VIEWPORT);
        }
        let format = VertexFormat::new(kind.fvf())?;
        let src = format.decode(bytes, count, format.size())?;
        let target = self.target.render_image()?;
        let lights = self.lights_for(&self.state, Some(v));
        let mut transform = draw::transform_for(&self.state, v.configured()?, &lights, &target);
        transform.lighting = lighting;
        let output = VertexFormat::new(FVF_TLVERTEX)?;
        let mut bytes = Vec::with_capacity(src.len() * output.size());
        for v in src {
            output.encode(&transform.process(v)?.transformed()?, &mut bytes);
        }
        Ok(bytes)
    }
    pub fn clear_viewport(
        &self,
        r: &mut impl Renderer,
        viewport: &ViewportObject,
        rects: &[Rect],
        color: bool,
        depth: bool,
    ) -> Result<()> {
        if rects.is_empty() {
            return Ok(());
        }
        if viewport.data.borrow().owner != Some(self.id) {
            return Err(Direct3dError::VIEWPORT_HAS_NO_DEVICE);
        }
        let rgba = if color {
            Some(match viewport.data.borrow().background {
                Some(h) => transform::pack_argb(
                    self.materials
                        .get(&h)
                        .ok_or(Direct3dError::INVALID_PARAMETERS)?
                        .diffuse,
                ),
                None => 0,
            })
        } else {
            None
        };
        self.clear_view(
            r,
            viewport.configured()?,
            rects,
            rgba,
            viewport.depth_clear(depth.then_some(1.)),
            None,
        )
    }
    pub fn clear_viewport2(
        &self,
        r: &mut impl Renderer,
        viewport: &ViewportObject,
        rects: &[Rect],
        color: Option<u32>,
        depth: Option<f32>,
        stencil: Option<u8>,
    ) -> Result<()> {
        self.at_least(Version::V3)?;
        if rects.is_empty() {
            return Ok(());
        }
        if viewport.data.borrow().owner != Some(self.id) {
            return Err(Direct3dError::VIEWPORT_HAS_NO_DEVICE);
        }
        if depth.is_some_and(|n| !(0.0..=1.0).contains(&n)) {
            return Err(Direct3dError::INVALID_PARAMETERS);
        }
        self.clear_view(
            r,
            viewport.configured()?,
            rects,
            color,
            viewport.depth_clear(depth),
            stencil,
        )
    }
    pub fn set_background_depth(&self, v: &ViewportObject, field: Option<&Surface>) -> Result<()> {
        if field.is_some_and(|s| s.descriptor().format != PixelFormat::Z16) {
            return Err(Direct3dError::INVALID_PARAMETERS);
        }
        self.bind_depth_field(v, field)
    }
    pub fn set_background_depth2(&self, v: &ViewportObject, field: Option<&Surface>) -> Result<()> {
        self.at_least(Version::V3)?;
        self.bind_depth_field(v, field)
    }
    fn bind_depth_field(&self, v: &ViewportObject, field: Option<&Surface>) -> Result<()> {
        self.legacy()?;
        if v.data.borrow().owner.is_some_and(|id| id != self.id) {
            return Err(Direct3dError::INVALID_VIEWPORT);
        }
        if let Some(s) = field {
            if !self.target.same_device(s) || s.descriptor().role != directdraw::Role::Depth {
                return Err(Direct3dError::INVALID_PARAMETERS);
            }
            s.backing_image()?;
        }
        v.data.borrow_mut().background_depth = field.cloned();
        Ok(())
    }
}

impl ViewportObject {
    /// DirectX 3 and later retain this vtable slot. DirectX 2 hosts resolve
    /// guest pointers and dispatch through [Device::light_elements_native].
    pub fn light_elements(&self, _count: u32, _native_data: &mut [u8]) -> Result<()> {
        Err(Direct3dError::UNSUPPORTED)
    }
    pub fn background_depth(&self) -> Option<Surface> {
        self.data
            .borrow()
            .background_depth
            .as_ref()
            .map(|s| s.query_interface(directdraw::Version::V1))
    }
    pub fn background_depth2(&self) -> Option<Surface> {
        self.data
            .borrow()
            .background_depth
            .as_ref()
            .map(|s| s.query_interface(directdraw::Version::V4))
    }
    fn depth_clear(&self, value: Option<f32>) -> Option<ClearDepth> {
        value.map(|value| {
            self.data
                .borrow()
                .background_depth
                .clone()
                .map_or(ClearDepth::Value(value), ClearDepth::Field)
        })
    }
    pub fn update_light(&self, id: u32, light: Light) -> Result<()> {
        light.validate()?;
        self.data
            .borrow_mut()
            .lights
            .iter_mut()
            .find(|(n, _)| *n == id)
            .ok_or(Direct3dError::INVALID_PARAMETERS)?
            .1 = light;
        Ok(())
    }
    pub fn next_light(&self, current: Option<u32>, flags: u32) -> Result<(u32, Light)> {
        let v = self.data.borrow();
        let lights = &v.lights;
        let found = match flags {
            1 => current
                .and_then(|id| lights.iter().position(|item| item.0 == id))
                .and_then(|i| lights.get(i + 1)),
            2 => lights.first(),
            4 => lights.last(),
            _ => None,
        };
        found.copied().ok_or(Direct3dError::INVALID_PARAMETERS)
    }
    pub fn lights(&self) -> Vec<(u32, Light)> {
        self.data.borrow().lights.clone()
    }
    pub fn background(&self) -> Option<u32> {
        self.data.borrow().background
    }
}
impl Device {
    pub fn next_viewport(
        &self,
        current: Option<&ViewportObject>,
        flags: u32,
    ) -> Result<Option<ViewportObject>> {
        self.legacy()?;
        let current = current.ok_or(Direct3dError::INVALID_PARAMETERS)?;
        let index = self
            .viewports
            .iter()
            .position(|vp| vp.id == current.id)
            .ok_or(Direct3dError::INVALID_PARAMETERS)?;
        // AddViewport inserts at the native list head; our storage appends.
        let next = match flags {
            1 => index.checked_sub(1).map(|i| &self.viewports[i]),
            2 => self.viewports.last(),
            4 => self.viewports.first(),
            _ => return Err(Direct3dError::INVALID_PARAMETERS),
        };
        Ok(next.cloned())
    }
    pub fn get_current_viewport(&self) -> Result<ViewportObject> {
        self.legacy()?;
        self.at_least(Version::V2)?;
        self.current
            .clone()
            .ok_or(Direct3dError::NO_CURRENT_VIEWPORT)
    }
    pub fn light_state(&self, key: u32) -> Result<u32> {
        match key {
            1 => Ok(self.state.material_handle),
            2 => self.render_state(139),
            3 => Ok(2),
            4 => self.render_state(140),
            5..=7 => self.render_state(key + 31),
            8 => self.render_state(141),
            _ => Err(Direct3dError::INVALID_PARAMETERS),
        }
    }
    pub fn set_light_state(&mut self, key: u32, value: u32) -> Result<()> {
        match key {
            1 => {
                let m = if value == 0 {
                    Material::default()
                } else {
                    *self
                        .materials
                        .get(&value)
                        .ok_or(Direct3dError::INVALID_PARAMETERS)?
                };
                let s = self.write(Key::Material);
                s.material = m;
                s.material_handle = value;
                Ok(())
            }
            2 => self.set_render_state(139, value),
            3 if value == 2 => Ok(()),
            3 => Err(Direct3dError::UNSUPPORTED),
            4 => self.set_render_state(140, value),
            5..=7 => self.set_render_state(key + 31, value),
            8 => self.set_render_state(141, value),
            _ => Err(Direct3dError::INVALID_PARAMETERS),
        }
    }
}
