mod vertices;
use super::*;
use crate::graphics::Image;
pub use vertices::TransformData;

pub(super) enum ClearDepth {
    Value(f32),
    Field(Surface),
}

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
        let mut transform = draw::transform_for(&self.state, v.get(), &lights, &target);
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
        if viewport.data.borrow().owner != Some(self.id) {
            return Err(Direct3dError::INVALID_VIEWPORT);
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
            viewport.get(),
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
        if viewport.data.borrow().owner != Some(self.id) {
            return Err(Direct3dError::INVALID_VIEWPORT);
        }
        if depth.is_some_and(|n| !(0.0..=1.0).contains(&n)) {
            return Err(Direct3dError::INVALID_PARAMETERS);
        }
        self.clear_view(
            r,
            viewport.get(),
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
    pub fn lights(&self) -> Vec<(u32, Light)> {
        self.data.borrow().lights.clone()
    }
    pub fn background(&self) -> Option<u32> {
        self.data.borrow().background
    }
}
impl Device {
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

pub(super) fn restore_depth_field(
    renderer: &mut impl Renderer,
    field: &Surface,
    dest: &Image,
    rects: &[Rect],
) -> Result<()> {
    let src = field.backing_image()?;
    if src.leased() {
        return Err(directdraw::Error::SurfaceBusy.into());
    }
    if rects
        .iter()
        .any(|r| r.right > src.width() || r.bottom > src.height())
    {
        return Err(Direct3dError::INVALID_PARAMETERS);
    }
    if src.id() == dest.id() {
        return Ok(());
    }
    match renderer.copy_depth_field(&src, dest, rects) {
        Ok(()) => return Ok(()),
        Err(RenderError::Unsupported) => {}
        Err(e) => return Err(e.into()),
    }
    let from = src.format().bytes_per_pixel() as usize;
    let to = dest.format().bytes_per_pixel() as usize;
    src.try_read(|source| {
        dest.try_write(|destination| {
            for r in rects {
                for y in r.top..r.bottom {
                    let origin = y as usize * src.pitch() as usize;
                    let start = y as usize * dest.pitch() as usize;
                    let row =
                        &source[origin + r.left as usize * from..origin + r.right as usize * from];
                    let result = &mut destination
                        [start + r.left as usize * to..start + r.right as usize * to];
                    if from == 2 && to == 2 {
                        result.copy_from_slice(row);
                        continue;
                    }
                    for (s, d) in row.chunks_exact(from).zip(result.chunks_exact_mut(to)) {
                        match (from, to) {
                            (4, 4) => d[1..].copy_from_slice(&s[1..]),
                            (2, 4) => {
                                let z = u64::from(u16::from_le_bytes(s.try_into().unwrap()));
                                let z = ((z * 0xff_ffff + 0x7fff) / 0xffff) as u32;
                                d[1..].copy_from_slice(&z.to_le_bytes()[..3]);
                            }
                            (4, 2) => {
                                let z = u64::from(u32::from_le_bytes(s.try_into().unwrap()) >> 8);
                                let z = ((z * 0xffff + 0x7f_ffff) / 0xff_ffff) as u16;
                                d.copy_from_slice(&z.to_le_bytes());
                            }
                            _ => unreachable!(),
                        }
                    }
                }
            }
        })
    })
    .map_err(|_| Direct3dError::from(RenderError::WouldBlock))?
    .map_err(|_| Direct3dError::from(RenderError::WouldBlock))
}
