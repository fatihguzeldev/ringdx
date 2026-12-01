use super::{
    process::rgba,
    state::{Member, State},
    *,
};
use crate::{
    direct3d::{
        self as d,
        transform::{inverse_normal, multiply, transform},
    },
    graphics::programmable::{FixedBindings, MatrixPalette, Raster},
    shaders::{FixedLight, FixedStage, FixedUniforms, SamplerDimension},
};
use std::rc::Rc;
#[derive(Clone, Default)]
pub(super) struct Resolved {
    uniforms: [Option<Rc<FixedBindings>>; 2],
    palette: std::cell::OnceCell<Rc<MatrixPalette>>,
    stages: [Option<Rc<[FixedStage; 8]>>; 6],
    pub(super) raster: Option<Raster>,
}
impl Resolved {
    pub(super) fn invalidate(&mut self, member: Member) {
        if matches!(member, Member::Transform(256..=511)) {
            self.palette.take();
        }
        match member {
            Member::Render(_) => {
                self.raster = None;
                self.uniforms = Default::default()
            }
            Member::Transform(_)
            | Member::ClipPlane(_)
            | Member::Material
            | Member::Light(_)
            | Member::LightEnable(_) => self.uniforms = Default::default(),
            Member::Texture(_) => {
                self.stages = Default::default();
                self.uniforms = Default::default();
            }
            Member::Kernel | Member::Sampler(_, 5 | 6) => self.uniforms = Default::default(),
            Member::Stage(_, 7..=10 | 22 | 23 | 32) => self.uniforms = Default::default(),
            Member::Stage(..) => self.stages = Default::default(),
            _ => {}
        }
    }
}
impl State {
    pub(super) fn stages(&mut self) -> Result<Rc<[FixedStage; 8]>> {
        let fixed_vertex = self.shaders[0].is_none();
        let pixel_model = self.shaders[1]
            .as_ref()
            .map_or(0, |s| usize::from(s.inner.version().0.min(2)));
        let key = usize::from(fixed_vertex) * 3 + pixel_model;
        if let Some(s) = &self.resolved.stages[key] {
            return Ok(s.clone());
        }
        let mut stages = [FixedStage::default(); 8];
        for (slot, stage) in stages.iter_mut().enumerate() {
            let k = |key| self.scalar(Member::Stage(slot as u32, key));
            let command = |op, a, b, c| -> Result<u32> {
                let alpha = op == 4;
                let op = k(op);
                let args = [
                    if matches!(op, 1 | 3 | 22 | 23) {
                        0
                    } else {
                        k(a)
                    },
                    if matches!(op, 1 | 2 | 17 | 22 | 23) {
                        0
                    } else {
                        k(b)
                    },
                    if op >= 25 { k(c) } else { 0 },
                ];
                if !(1..=26).contains(&op) {
                    return Err(if alpha {
                        Error::UNSUPPORTED_ALPHA_OPERATION
                    } else {
                        Error::UNSUPPORTED_COLOR_OPERATION
                    });
                }
                if args.iter().any(|v| *v & !0x3f != 0 || (*v & 0xf) > 6) {
                    return Err(if alpha {
                        Error::UNSUPPORTED_ALPHA_ARG
                    } else {
                        Error::UNSUPPORTED_COLOR_ARG
                    });
                }
                Ok(op | args[0] << 8 | args[1] << 16 | args[2] << 24)
            };
            let texture = self.textures[slot].as_ref().map(|t| match t.kind() {
                TextureKind::Texture2D => SamplerDimension::D2,
                TextureKind::Cube => SamplerDimension::Cube,
                TextureKind::Volume => SamplerDimension::Volume,
            });
            if pixel_model == 0 && (k(1) == 1 || texture.is_none() && k(2) & 15 == 2) {
                break;
            }
            let t = if fixed_vertex || pixel_model == 0 {
                k(24)
            } else {
                0
            };
            if t & !0x107 != 0 || (t & 7) > 4 || t & 0x100 != 0 && t & 7 == 0 {
                return Err(Error::INVALID_CALL);
            }
            *stage = FixedStage {
                rgb: if pixel_model == 0 {
                    command(1, 2, 3, 26)?
                } else {
                    1
                },
                alpha: if pixel_model == 0 {
                    command(4, 5, 6, 27)?
                } else {
                    0
                },
                write_temp: pixel_model == 0 && k(28) == 5,
                coordinates: if fixed_vertex { k(11) } else { 0 },
                transform: t as u16,
                texture: if pixel_model < 2 { texture } else { None },
            }
        }
        let stages = Rc::new(stages);
        self.resolved.stages[key] = Some(stages.clone());
        Ok(stages)
    }
    pub(super) fn check_vertex_blend(&self, layout: &crate::shaders::VertexLayout) -> Result<()> {
        use crate::shaders::AttributeFormat::{D3dColor, Float1, Float2, Float3, Float4, Ubyte4};
        let mode = self.scalar(Member::Render(151));
        if mode == 0 {
            return Ok(());
        }
        let attr = |usage, index| {
            layout
                .attributes()
                .iter()
                .find(|f| (f.usage, f.usage_index) == (usage, index))
                .map(|f| f.format)
        };
        if attr(9, 0).is_some() {
            return Ok(());
        }
        let valid = match mode {
            255 => {
                attr(0, 1).is_some()
                    && (attr(3, 0).is_none() || attr(3, 1).is_some())
                    && f32::from_bits(self.scalar(Member::Render(170))).is_finite()
            }
            1..=3 | 256 => {
                let indexed = self.scalar(Member::Render(167)) != 0;
                let weights = if mode == 256 { 0 } else { mode as usize };
                (weights == 0
                    || attr(1, 0).is_some_and(|f| {
                        matches!(f, Float1 | Float2 | Float3 | Float4) && f.components() >= weights
                    }))
                    && (!indexed || matches!(attr(2, 0), Some(D3dColor | Ubyte4)))
            }
            _ => false,
        };
        if valid {
            Ok(())
        } else {
            Err(Error::INVALID_CALL)
        }
    }
    pub(super) fn matrix_palette(&self) -> Rc<MatrixPalette> {
        self.resolved
            .palette
            .get_or_init(|| {
                Rc::new(std::array::from_fn(|i| {
                    *self.matrices.get(&(256 + i as u32)).unwrap_or(&d::IDENTITY)
                }))
            })
            .clone()
    }
    pub(super) fn fixed_uniforms(&mut self, lit_input: bool) -> Rc<FixedBindings> {
        let index = usize::from(lit_input);
        if let Some(s) = &self.resolved.uniforms[index] {
            return s.clone();
        }
        let rs = |key| self.scalar(Member::Render(key));
        let matrix = |k| self.matrices.get(&k).copied().unwrap_or(d::IDENTITY);
        let view = matrix(2);
        let world_view = multiply(matrix(256), view);
        let mut normal_view = d::IDENTITY;
        if let Some(normal) = inverse_normal(world_view) {
            for (to, from) in normal_view.iter_mut().zip(normal) {
                to[..3].copy_from_slice(&from)
            }
        }
        let mut lights = [FixedLight::default(); 8];
        for (out, l) in lights.iter_mut().zip(
            self.enabled_lights
                .iter()
                .filter_map(|i| self.lights.get(i)),
        ) {
            let [x, y, z] = l.position;
            let p = transform([x, y, z, 1.], view);
            let [x, y, z] = l.direction;
            let dir = transform([x, y, z, 0.], view);
            *out = FixedLight {
                position: [
                    p[0],
                    p[1],
                    p[2],
                    match l.kind {
                        d::LightType::Point => 1.,
                        d::LightType::Spot => 2.,
                        _ => 3.,
                    },
                ],
                direction: [dir[0], dir[1], dir[2], l.range],
                diffuse: l.diffuse,
                ambient: l.ambient,
                specular: l.specular,
                attenuation: [l.attenuation[0], l.attenuation[1], l.attenuation[2], 0.],
                cone: [(l.theta * 0.5).cos(), (l.phi * 0.5).cos(), l.falloff, 0.],
            }
        }
        let enabled = u32::from(lit_input && rs(137) != 0)
            | u32::from(rs(29) != 0) << 1
            | u32::from(rs(143) != 0) << 2
            | u32::from(rs(142) != 0) << 3
            | u32::from(rs(48) != 0) << 4;
        let texture_state = |i: usize, k| self.scalar(Member::Stage(i as u32, k));
        let uniforms = FixedUniforms {
            view,
            projection: matrix(3),
            vertex_blend: [rs(151), rs(167), rs(170), 0],
            world_view_projection: multiply(world_view, matrix(3)),
            world_view,
            normal_view,
            texture_matrices: std::array::from_fn(|i| matrix(16 + i as u32)),
            clip_planes: self.planes,
            lights,
            material_diffuse: self.material.diffuse,
            material_ambient: self.material.ambient,
            material_specular: self.material.specular,
            material_emissive: self.material.emissive,
            scene_ambient: rgba(rs(139)),
            texture_factor: rgba(rs(60)),
            fog_color: rgba(rs(34)),
            fog_params: [
                f32::from_bits(rs(36)),
                f32::from_bits(rs(37)),
                f32::from_bits(rs(38)),
                self.material.power,
            ],
            modes: [
                self.enabled_lights.len() as u32,
                enabled,
                if rs(28) != 0 { rs(140) } else { 0 },
                if rs(28) != 0 { rs(35) } else { 0 },
            ],
            material_sources: if rs(141) != 0 {
                [145, 147, 146, 148].map(rs)
            } else {
                [0; 4]
            },
            raster: [
                if rs(136) != 0 { rs(152) & 63 } else { 0 },
                if rs(15) != 0 { rs(25) } else { 0 },
                rs(24) & 255,
                rs(28),
            ],
            world: matrix(256),
            point_scale: [
                f32::from(rs(157) != 0),
                f32::from_bits(rs(158)),
                f32::from_bits(rs(159)),
                f32::from_bits(rs(160)),
            ],
            clip_axes: if rs(152) & 63 != 0 {
                clip_axes(multiply(view, matrix(3)))
            } else {
                [[0.; 4]; 2]
            },
            depth_bias: [f32::from_bits(rs(195)), f32::from_bits(rs(175)), 0., 0.],
            mono: [
                self.textures[..16]
                    .iter()
                    .enumerate()
                    .fold(0u32, |bits, (i, t)| {
                        let enabled = matches!(t, Some(TextureBinding::Mono(_)))
                            && self.scalar(Member::Sampler(i, 5)) == 8;
                        bits | (u32::from(enabled) << i)
                    }),
                u32::from(self.mono_kernel[0]),
                u32::from(self.mono_kernel[1]),
                0,
            ],
            stage_constants: std::array::from_fn(|i| rgba(texture_state(i, 32))),
            bump_matrix: std::array::from_fn(|i| {
                [7, 8, 9, 10].map(|k| f32::from_bits(texture_state(i, k)))
            }),
            bump_luminance: std::array::from_fn(|i| {
                [
                    f32::from_bits(texture_state(i, 22)),
                    f32::from_bits(texture_state(i, 23)),
                    0.,
                    0.,
                ]
            }),
        };
        let palette =
            matches!(uniforms.vertex_blend[0], 1..=3 | 256).then(|| self.matrix_palette());
        let uniforms = Rc::new(FixedBindings { uniforms, palette });
        self.resolved.uniforms[index] = Some(uniforms.clone());
        uniforms
    }
}
// Solve x * view_projection = clip axis for the two screen-aligned offsets.
fn clip_axes(matrix: d::Matrix) -> [[f32; 4]; 2] {
    let mut rows: [[f64; 6]; 4] = std::array::from_fn(|r| {
        std::array::from_fn(|c| match c {
            0..=3 => f64::from(matrix[c][r]),
            _ => f64::from(r == c - 4),
        })
    });
    for c in 0..4 {
        let pivot = (c..4)
            .max_by(|&a, &b| rows[a][c].abs().total_cmp(&rows[b][c].abs()))
            .unwrap();
        rows.swap(c, pivot);
        let scale = rows[c][c];
        if !scale.is_finite() || scale == 0. {
            return [[0.; 4]; 2];
        }
        for q in &mut rows[c] {
            *q /= scale;
        }
        let normalized = rows[c];
        for (i, row) in rows.iter_mut().enumerate() {
            if i == c {
                continue;
            }
            let scale = row[c];
            for (a, b) in row.iter_mut().zip(normalized) {
                *a -= scale * b;
            }
        }
    }
    std::array::from_fn(|i| std::array::from_fn(|j| rows[j][4 + i] as f32))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn expanded_point_axes_transform_back_to_unit_clip_offsets() {
        let m = [
            [0., 2., 0., 0.],
            [-4., 0., 0., 0.],
            [0., 0., 1., 1.],
            [1., 2., 3., 1.],
        ];
        let axes = clip_axes(m);
        assert_eq!(transform(axes[0], m), [1., 0., 0., 0.]);
        assert_eq!(transform(axes[1], m), [0., 1., 0., 0.]);
    }
    #[test]
    fn constants_refresh_independently_of_stage_linkage_and_repeated_values() {
        let mut d = Factory::new(Version::D3d9)
            .create_device(
                1,
                1,
                PresentationParameters::windowed(8, 8, crate::graphics::PixelFormat::Argb8888),
            )
            .unwrap();
        let before = d.state.stages().unwrap();
        let fixed = d.state.fixed_uniforms(true);
        assert_eq!(fixed.uniforms.world_view_projection, d::IDENTITY);
        let mut world = d::IDENTITY;
        world[3][0] = 3.;
        d.set_transform(256, world).unwrap();
        assert_eq!(
            d.state.fixed_uniforms(true).uniforms.world_view_projection[3][0],
            3.
        );
        assert_eq!(fixed.uniforms.world_view_projection[3][0], 0.);
        assert!(Rc::ptr_eq(&before, &d.state.stages().unwrap()));
        d.set_render_state(24, 99).unwrap();
        let current = d.state.fixed_uniforms(false);
        assert_eq!(current.uniforms.raster[2], 99);
        d.set_render_state(24, 99).unwrap();
        assert!(Rc::ptr_eq(&current, &d.state.fixed_uniforms(false)));
        d.set_stage_state(0, 1, 2).unwrap();
        assert!(!Rc::ptr_eq(&before, &d.state.stages().unwrap()));
        assert!(Rc::ptr_eq(&current, &d.state.fixed_uniforms(false)))
    }
}
