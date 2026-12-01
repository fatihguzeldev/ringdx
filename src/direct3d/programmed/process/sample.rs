use super::{Device, Error, Member, Result, Surface, TextureBinding, TextureKind, rgba};
use crate::graphics::{Image, ImageError, PixelFormat};
use std::collections::HashMap;

type Color = [f32; 4];

#[derive(Clone, Copy)]
struct Tap {
    index: Option<usize>,
    weight: f32,
}

fn taps(coord: f32, size: usize, mode: u32, linear: bool) -> Result<[Tap; 2]> {
    let coord = if mode == 5 { coord.abs() } else { coord };
    let position = coord * size as f32 - if linear { 0.5 } else { 0.0 };
    let floor = position.floor();
    let index = floor as i64;
    let size = size as i64;
    let address = |i: i64| -> Result<Option<usize>> {
        Ok(Some(match mode {
            1 => i.rem_euclid(size),
            2 => {
                let p = i.rem_euclid(2 * size);
                p.min(2 * size - 1 - p)
            }
            3 | 5 => i.clamp(0, size - 1),
            4 if (0..size).contains(&i) => i,
            4 => return Ok(None),
            _ => return Err(Error::INVALID_CALL),
        } as usize))
    };
    let fraction = if linear { position - floor } else { 0.0 };
    Ok([
        Tap {
            index: address(index)?,
            weight: 1.0 - fraction,
        },
        Tap {
            index: address(index.saturating_add(1))?,
            weight: fraction,
        },
    ])
}

fn cube_coordinates([x, y, z, _]: [f32; 4]) -> (usize, [f32; 3]) {
    let (face, u, v, major) = if x.abs() >= y.abs() && x.abs() >= z.abs() {
        if x >= 0. {
            (0, -z, -y, x)
        } else {
            (1, z, -y, -x)
        }
    } else if y.abs() >= z.abs() {
        if y >= 0. {
            (2, x, z, y)
        } else {
            (3, x, -z, -y)
        }
    } else if z >= 0. {
        (4, x, -y, z)
    } else {
        (5, -x, -y, -z)
    };
    if major == 0. {
        return (face, [0.5, 0.5, 0.]);
    }
    (face, [(u / major + 1.) * 0.5, (v / major + 1.) * 0.5, 0.])
}

#[derive(Default)]
pub(super) struct Reads {
    pub(super) missing: Option<Image>,
    pub(super) track: bool,
    pub(super) texture_lods: [Option<u32>; 4],
    pub(super) revisions: HashMap<u64, (Image, u64)>,
}
impl Reads {
    fn observe(&mut self, image: &Image) -> Result<()> {
        if self.track && !self.revisions.contains_key(&image.id()) {
            self.revisions
                .try_reserve(1)
                .map_err(|_| Error::OUT_OF_MEMORY)?;
            self.revisions
                .insert(image.id(), (image.clone(), image.revision()));
        }
        Ok(())
    }
}

struct Sampler<'a> {
    reads: &'a mut Reads,
    device: &'a Device,
    levels: &'a [Vec<Surface>],
    kind: TextureKind,
    address: [u32; 3],
    border: Color,
    srgb: bool,
}
impl Sampler<'_> {
    fn texel(&mut self, image: &Image, x: usize, y: usize) -> Result<Color> {
        self.reads.observe(image)?;
        let pixel_bytes = image.format().bytes_per_pixel() as usize;
        let at = y * image.pitch() as usize + x * pixel_bytes;
        let mut color = image
            .try_read(|bytes| -> Result<Color> {
                let texel = &bytes[at..at + pixel_bytes];
                let color = match image.format() {
                    PixelFormat::Index8 => self.device.state.palettes.color(texel[0]),
                    PixelFormat::V8U8 => {
                        return Ok([
                            (i16::from(texel[0] as i8).max(-127) as f32) / 127.,
                            (i16::from(texel[1] as i8).max(-127) as f32) / 127.,
                            1.,
                            1.,
                        ]);
                    }
                    PixelFormat::L6V5U5 => {
                        let n = u16::from_le_bytes([texel[0], texel[1]]);
                        let signed = |v: u16| f32::from(((v as i16) << 11 >> 11).max(-15)) / 15.;
                        return Ok([signed(n), signed(n >> 5), f32::from(n >> 10) / 63., 1.]);
                    }
                    format => {
                        let [b, g, r, a] = format.bgra(texel, &[]).ok_or(Error::NOT_AVAILABLE)?;
                        [r, g, b, a]
                    }
                };
                Ok(color.map(|v| f32::from(v) / 255.))
            })
            .map_err(|e| {
                if e == ImageError::ReadbackRequired {
                    self.reads.missing = Some(image.clone());
                }
                Error::from(e)
            })??;
        if self.srgb {
            for c in &mut color[..3] {
                *c = if *c <= 0.04045 {
                    *c / 12.92
                } else {
                    ((*c + 0.055) / 1.055).powf(2.4)
                };
            }
        }
        Ok(color)
    }
    fn level(&mut self, level: usize, face: usize, p: [f32; 3], linear: bool) -> Result<Color> {
        let images = &self.levels[level];
        let shape = [
            images[0].image.width() as usize,
            images[0].image.height() as usize,
            images.len(),
        ];
        let (mode_u, mode_v) = if self.kind == TextureKind::Cube {
            (3, 3)
        } else {
            (self.address[0], self.address[1])
        };
        let xs = taps(p[0], shape[0], mode_u, linear)?;
        let ys = taps(p[1], shape[1], mode_v, linear)?;
        let zs = if self.kind == TextureKind::Volume {
            taps(p[2], shape[2], self.address[2], linear)?
        } else {
            [
                Tap {
                    index: Some(face),
                    weight: 1.,
                },
                Tap {
                    index: None,
                    weight: 0.,
                },
            ]
        };
        let mut result = [0.; 4];
        for z in zs {
            for y in ys {
                for x in xs {
                    let w = z.weight * y.weight * x.weight;
                    if w == 0. {
                        continue;
                    }
                    let color = match (x.index, y.index, z.index) {
                        (Some(x), Some(y), Some(z)) => self.texel(&images[z].image, x, y)?,
                        _ => self.border,
                    };
                    for i in 0..4 {
                        result[i] += w * color[i];
                    }
                }
            }
        }
        Ok(result)
    }
}

impl Device {
    #[cfg(test)]
    fn sample_vertex(&self, slot: u8, p: [f32; 4]) -> Result<Color> {
        self.sample_with(slot, p, &mut Reads::default())
    }
    pub(super) fn sample_with(&self, slot: u8, p: [f32; 4], reads: &mut Reads) -> Result<Color> {
        let i = 16 + usize::from(slot);
        let Some(binding) = self.state.textures.get(i).ok_or(Error::INVALID_CALL)? else {
            return Ok([0., 0., 0., 1.]);
        };
        let TextureBinding::Color(texture) = binding else {
            return Err(Error::INVALID_CALL);
        };
        // A caller can change the texture through another reference during a GPU readback.
        if reads.track
            && *reads.texture_lods[usize::from(slot)].get_or_insert(texture.lod()) != texture.lod()
        {
            return Err(Error::WAS_STILL_DRAWING);
        }
        let state = |key| self.state.scalar(Member::Sampler(i, key));
        let lod = p[3] + f32::from_bits(state(8));
        let linear = match state(if lod <= 0. { 5 } else { 6 }) {
            1 => false,
            2 => true,
            _ => return Err(Error::NOT_AVAILABLE),
        };
        let mip = state(7);
        let levels = texture.sampled_levels(mip != 0, state(9));
        let lod = lod.clamp(0., (levels.len() - 1) as f32);
        let level = match mip {
            0 => 0.,
            1 => lod.round(),
            2 => lod.floor(),
            _ => return Err(Error::NOT_AVAILABLE),
        } as usize;
        let (face, coords) = if texture.kind == TextureKind::Cube {
            cube_coordinates(p)
        } else {
            (0, [p[0], p[1], p[2]])
        };
        let mut sampler = Sampler {
            reads,
            device: self,
            levels,
            kind: texture.kind,
            address: [state(1), state(2), state(3)],
            border: rgba(state(4)),
            srgb: state(11) != 0,
        };
        let a = sampler.level(level, face, coords, linear)?;
        if mip != 2 || level + 1 == levels.len() || lod.fract() == 0. {
            return Ok(a);
        }
        let b = sampler.level(level + 1, face, coords, linear)?;
        Ok(std::array::from_fn(|i| a[i] + lod.fract() * (b[i] - a[i])))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::direct3d::programmed::{
        Factory, LockFlags, Pool, PresentationParameters, Texture, Usage, Version,
    };
    fn fill(t: &Texture, mip: usize, slice: usize, words: &[u32]) {
        let surface = t.surface(mip, slice).unwrap();
        let mut lock = surface.lock(None, LockFlags(0)).unwrap();
        for (dest, value) in lock.bytes_mut().unwrap().chunks_exact_mut(4).zip(words) {
            dest.copy_from_slice(&value.to_le_bytes());
        }
        lock.unlock().unwrap();
    }
    #[test]
    fn vertex_texldl_samples_the_selected_mip_dimension_and_address_modes() {
        let mut d = Factory::new(Version::D3d9)
            .create_device(
                1,
                1,
                PresentationParameters::windowed(8, 8, PixelFormat::Argb8888),
            )
            .unwrap();
        const VERTEX: u32 = 257;
        let tex = d
            .create_texture(
                TextureKind::Texture2D,
                2,
                1,
                1,
                2,
                PixelFormat::Argb8888,
                Usage(0),
                Pool::Managed,
            )
            .unwrap();
        fill(&tex, 0, 0, &[0xffff0000, 0xff0000ff]);
        fill(&tex, 1, 0, &[0xff00ff00]);
        assert_eq!(d.sample_vertex(0, [0.; 4]).unwrap(), [0., 0., 0., 1.]);
        d.set_texture(VERTEX, Some(&tex)).unwrap();
        for k in [5, 6, 7] {
            d.set_sampler_state(VERTEX, k, 2).unwrap();
        }
        d.set_sampler_state(VERTEX, 8, 0.5f32.to_bits()).unwrap();
        assert_eq!(
            d.sample_vertex(0, [0.5, 0.5, 0., 0.]).unwrap(),
            [0.25, 0.5, 0.25, 1.]
        );
        d.set_sampler_state(VERTEX, 8, 0).unwrap();
        d.set_sampler_state(VERTEX, 1, 4).unwrap();
        d.set_sampler_state(VERTEX, 4, 0xff00ff00).unwrap();
        assert_eq!(
            d.sample_vertex(0, [0., 0., 0., 0.]).unwrap(),
            [0.5, 0.5, 0., 1.]
        );
        d.set_sampler_state(VERTEX, 1, 5).unwrap();
        assert_eq!(
            d.sample_vertex(0, [-0.75, 0., 0., 0.]).unwrap(),
            [0., 0., 1., 1.]
        );
        let mut reads = Reads {
            track: true,
            ..Default::default()
        };
        let p = [-0.75, 0., 0., 0.];
        assert_eq!(d.sample_with(0, p, &mut reads).unwrap(), [0., 0., 1., 1.]);
        let Some(TextureBinding::Color(alias)) = d.texture(VERTEX).unwrap() else {
            panic!()
        };
        assert_eq!(alias.set_lod(u32::MAX), 0);
        assert_eq!(tex.lod(), 1);
        assert_eq!(
            d.sample_with(0, p, &mut reads),
            Err(Error::WAS_STILL_DRAWING)
        );
        assert_eq!(d.sample_vertex(0, p).unwrap(), [0., 1., 0., 1.]);
        d.set_sampler_state(VERTEX, 9, 1).unwrap();
        d.set_sampler_state(VERTEX, 7, 0).unwrap();
        assert_eq!(tex.set_lod(0), 1);
        assert_eq!(d.sample_vertex(0, p).unwrap(), [0., 0., 1., 1.]);
        d.set_sampler_state(VERTEX, 7, 2).unwrap();
        d.set_sampler_state(VERTEX, 9, 0).unwrap();
        let volume = d
            .create_texture(
                TextureKind::Volume,
                1,
                1,
                4,
                3,
                PixelFormat::Argb8888,
                Usage(0),
                Pool::Managed,
            )
            .unwrap();
        fill(&volume, 0, 1, &[0xffff0000]);
        fill(&volume, 0, 2, &[0xff0000ff]);
        fill(&volume, 1, 1, &[0xffffffff]);
        fill(&volume, 2, 0, &[0xff00ff00]);
        d.set_texture(VERTEX, Some(&volume)).unwrap();
        assert_eq!(
            d.sample_vertex(0, [0., 0., 0.5, 0.]).unwrap(),
            [0.5, 0., 0.5, 1.]
        );
        assert_eq!(volume.set_lod(1), 0);
        assert_eq!(d.sample_vertex(0, [0., 0., 0.75, 0.]).unwrap(), [1.; 4]);
        assert_eq!(
            d.sample_vertex(0, [0., 0., 0.75, 1.]).unwrap(),
            [0., 1., 0., 1.]
        );
        let cube = d
            .create_texture(
                TextureKind::Cube,
                1,
                1,
                1,
                1,
                PixelFormat::Argb8888,
                Usage(0),
                Pool::Managed,
            )
            .unwrap();
        fill(&cube, 0, 4, &[0xff00ff00]);
        fill(&cube, 0, 5, &[0xff0000ff]);
        d.set_texture(VERTEX, Some(&cube)).unwrap();
        assert_eq!(
            d.sample_vertex(0, [0., 0., 1., 0.]).unwrap(),
            [0., 1., 0., 1.]
        );
        assert_eq!(
            d.sample_vertex(0, [0., 0., -1., 0.]).unwrap(),
            [0., 0., 1., 1.]
        );
    }
}
