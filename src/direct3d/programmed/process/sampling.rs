use super::super::{Error, Result, SamplerState, resources::ImageResource};
use crate::graphics::{Graphics, PixelData, PixelFormat, TextureDesc};
use crate::shaders::TextureDimension;
use std::sync::Arc;

type Color = [f32; 4];
struct Mip {
    desc: TextureDesc,
    planes: Vec<Arc<PixelData>>,
}
pub(super) struct Sampler {
    dimension: TextureDimension,
    state: SamplerState,
    levels: Vec<Mip>,
    palette: crate::graphics::Palette,
}

impl Sampler {
    pub(super) fn read(
        graphics: &mut Graphics,
        image: &ImageResource,
        dimension: TextureDimension,
        state: SamplerState,
        palette: &crate::graphics::Palette,
    ) -> Result<Self> {
        if image.surface || image.dimension() != dimension {
            return Err(Error::INVALID_CALL);
        }
        let state = state.validate()?;
        let count = if state.mip_filter == 0 {
            1
        } else {
            image.level_count()
        };
        let mut levels = Vec::new();
        for level in 0..count {
            let slices = image.level_planes(level)?;
            let desc = slices[0].borrow().desc;
            if !super::super::draw::program_color(desc.format)
                && !matches!(desc.format, PixelFormat::Rgb565 | PixelFormat::Indexed8)
            {
                return Err(Error::NOT_AVAILABLE);
            }
            state.validate_texture(desc.format, true)?;
            let planes = slices
                .iter()
                .map(|s| s.borrow().pixels_for_processing(graphics))
                .collect::<Result<_>>()?;
            levels.push(Mip { desc, planes });
        }
        Ok(Self {
            dimension,
            state,
            levels,
            palette: palette.clone(),
        })
    }
    pub(super) fn sample(&self, coords: Color) -> Color {
        let lod = coords[3].clamp(0., (self.levels.len() - 1) as f32);
        let mut uv = [coords[0], coords[1], coords[2]];
        let face = if self.dimension == TextureDimension::Cube {
            let [x, y, z] = uv;
            let [a, b, c] = uv.map(f32::abs);
            let (face, u, v, d) = if a >= b && a >= c {
                if x >= 0. {
                    (0, -z, -y, a)
                } else {
                    (1, z, -y, a)
                }
            } else if b >= c {
                if y >= 0. { (2, x, z, b) } else { (3, x, -z, b) }
            } else if z >= 0. {
                (4, x, -y, c)
            } else {
                (5, -x, -y, c)
            };
            uv = [0.5 * (u / d + 1.), 0.5 * (v / d + 1.), 0.];
            face
        } else {
            0
        };
        let linear = if coords[3] <= 0. {
            self.state.mag_filter == 2
        } else {
            self.state.min_filter == 2
        };
        let level = |n: usize| self.sample_level(&self.levels[n], uv, face, linear);
        if self.state.mip_filter < 2 {
            level(lod.round() as usize)
        } else {
            mix(
                level(lod.floor() as usize),
                level(lod.ceil() as usize),
                lod.fract(),
            )
        }
    }
    fn sample_level(&self, mip: &Mip, uv: [f32; 3], face: usize, linear: bool) -> Color {
        let [u, v, w] = uv;
        let axes = |coordinate: f32, extent: u32, mode: u32| {
            let p =
                (coordinate * extent as f32 - if linear { 0.5 } else { 0. }).clamp(-1.0e9, 1.0e9);
            let a = p.floor() as i64;
            let address = |i: i64| {
                let size = i64::from(extent);
                (match mode {
                    1 => i.rem_euclid(size),
                    2 => {
                        let n = i.rem_euclid(2 * size);
                        n.min(2 * size - 1 - n)
                    }
                    _ => i.clamp(0, size - 1),
                }) as usize
            };
            (address(a), address(a + 1), p - p.floor())
        };
        let cube = self.dimension == TextureDimension::Cube;
        let (x, xx, fx) = axes(
            u,
            mip.desc.width,
            if cube { 3 } else { self.state.address_u },
        );
        let (y, yy, fy) = axes(
            v,
            mip.desc.height,
            if cube { 3 } else { self.state.address_v },
        );
        let (z, zz, fz) = if self.dimension == TextureDimension::D3 {
            axes(w, mip.planes.len() as u32, self.state.address_w)
        } else {
            (face, face, 0.)
        };
        let pixel = |x, y, z: usize| self.pixel(mip, x, y, z);
        if !linear {
            return pixel(x, y, z);
        }
        let bilinear = |plane| {
            mix(
                mix(pixel(x, y, plane), pixel(xx, y, plane), fx),
                mix(pixel(x, yy, plane), pixel(xx, yy, plane), fx),
                fy,
            )
        };
        if z == zz {
            bilinear(z)
        } else {
            mix(bilinear(z), bilinear(zz), fz)
        }
    }
    fn pixel(&self, mip: &Mip, x: usize, y: usize, z: usize) -> Color {
        let data = &mip.planes[z];
        let start = y * data.pitch as usize + x * mip.desc.format.bytes_per_pixel() as usize;
        let p = &data.bytes[start..];
        let to_color = |a: u8| f32::from(a) / 255.;
        let mut color = match mip.desc.format {
            PixelFormat::Indexed8 => self.palette[p[0] as usize].map(to_color),
            PixelFormat::Rgb565 => {
                let v = u16::from_le_bytes([p[0], p[1]]);
                [
                    f32::from(v >> 11) / 31.,
                    f32::from(v >> 5 & 63) / 63.,
                    f32::from(v & 31) / 31.,
                    1.,
                ]
            }
            PixelFormat::Rgba8888 => [p[0], p[1], p[2], p[3]].map(to_color),
            PixelFormat::Xrgb8888 => [p[2], p[1], p[0], 255].map(to_color),
            _ => [p[2], p[1], p[0], p[3]].map(to_color),
        };
        if self.state.srgb_texture {
            for v in &mut color[..3] {
                *v = if *v <= 0.04045 {
                    *v / 12.92
                } else {
                    ((*v + 0.055) / 1.055).powf(2.4)
                };
            }
        }
        color
    }
}
fn mix(a: Color, b: Color, t: f32) -> Color {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn software_vertex_sampler_filters_volume_slices_and_mip_levels() {
        let rgba = |r| {
            Arc::new(PixelData {
                bytes: vec![r, 0, 0, 255],
                pitch: 4,
            })
        };
        let desc = TextureDesc {
            width: 1,
            height: 1,
            format: PixelFormat::Rgba8888,
        };
        let sampler = Sampler {
            dimension: TextureDimension::D3,
            state: SamplerState {
                mag_filter: 2,
                min_filter: 2,
                mip_filter: 2,
                ..Default::default()
            },
            levels: vec![
                Mip {
                    desc,
                    planes: vec![rgba(0), rgba(204)],
                },
                Mip {
                    desc,
                    planes: vec![rgba(255)],
                },
            ],
            palette: Arc::new([[255; 4]; 256]),
        };
        let pixel = sampler.sample([0.5, 0.5, 0.5, 0.5]);
        assert!((pixel[0] - 0.7).abs() < 0.0001);
        assert_eq!(pixel[3], 1.);
    }
}
