//! The original descriptor is part of the identity. Two simple profiles can
//! have empty ICC payloads and still require different conversion tables.
use super::*;
use moxcms::{Chromaticity, ColorPrimaries, XyY, white_point_d65};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Gamma1 {
    G22,
    G10,
    G2084,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SimpleColorProfile {
    pub red: Point,
    pub green: Point,
    pub blue: Point,
    pub white_xz: Point,
    pub gamma: Gamma1,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ColorProfileSource {
    Icc,
    Simple(SimpleColorProfile),
    Dxgi(u32),
}

impl ColorProfileSource {
    fn studio(self) -> bool {
        matches!(self, Self::Dxgi(2 | 3 | 14 | 20 | 21))
    }
    fn pq(self) -> bool {
        matches!(
            self,
            Self::Dxgi(12 | 14)
                | Self::Simple(SimpleColorProfile {
                    gamma: Gamma1::G2084,
                    ..
                })
        )
    }

    // ST.2084 has a 10,000 nit endpoint. Direct2D uses 80 nit scRGB
    // reference white (Windows 10 1809 and later).
    pub(super) fn decode(self, mut v: f32) -> f32 {
        if self.studio() {
            v = ((v * 255. - 16.) / 219.).clamp(0., 1.);
        }
        if self.pq() {
            let p = v.powf(32. / 2523.);
            125. * ((p - 3424. / 4096.).max(0.) / (2413. / 128. - 2392. / 128. * p))
                .powf(16384. / 2610.)
        } else {
            v
        }
    }
    pub(super) fn encode(self, mut v: f32) -> f32 {
        if self.pq() {
            let p = (v / 125.).clamp(0., 1.).powf(2610. / 16384.);
            v = ((3424. / 4096. + (2413. / 128.) * p) / (1. + (2392. / 128.) * p))
                .powf(2523. / 32.);
        }
        if self.studio() {
            (v * 219. + 16.) / 255.
        } else {
            v
        }
    }
}

impl Device {
    pub fn create_simple_color_context(&self, desc: SimpleColorProfile) -> Result<ColorContext> {
        let [x, z] = desc.white_xz.map(f64::from);
        if !x.is_finite() || !z.is_finite() || x <= 0. || z <= 0. {
            return Err(Error::INVALID_ARGUMENT);
        }
        let white = XyY::new(x / (x + 1. + z), 1. / (x + 1. + z), 1.);
        let primary = |[x, y]: Point| {
            if !x.is_finite() || !y.is_finite() || y <= 0. || x < 0. || x + y > 1.000001 {
                return Err(Error::INVALID_ARGUMENT);
            }
            Ok(Chromaticity::new(x, y))
        };
        let primaries = ColorPrimaries {
            red: primary(desc.red)?,
            green: primary(desc.green)?,
            blue: primary(desc.blue)?,
        };
        let [r, g, b] = [desc.red, desc.green, desc.blue].map(|v| v.map(f64::from));
        if ((r[0] - b[0]) * (g[1] - b[1]) - (g[0] - b[0]) * (r[1] - b[1])).abs() < 1e-10 {
            return Err(Error::INVALID_ARGUMENT);
        }
        let matrix = ColorProfile::colorants_matrix(white, primaries);
        if !matrix
            .determinant()
            .is_some_and(|n| n.is_finite() && n.abs() > 1e-10)
            || !matrix.v.iter().flatten().all(|&v| (v as f32).is_finite())
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let mut profile = match desc.gamma {
            Gamma1::G22 => gamma_profile(2.2),
            Gamma1::G10 | Gamma1::G2084 => gamma_profile(1.),
        };
        profile.update_rgb_colorimetry(white, primaries);
        Ok(ColorContext(Rc::new(Context {
            device: self.clone(),
            space: ColorSpace::Custom,
            source: ColorProfileSource::Simple(desc),
            bytes: Box::default(),
            profile,
        })))
    }

    pub fn create_dxgi_color_context(&self, code: u32) -> Result<ColorContext> {
        let (space, mut profile) = match code {
            0 => (ColorSpace::Srgb, ColorProfile::new_srgb()),
            1 => (ColorSpace::ScRgb, gamma_profile(1.)),
            2 | 3 | 17 => (ColorSpace::Custom, ColorProfile::new_bt2020()),
            12 | 14 | 25 => (ColorSpace::Custom, gamma_profile(1.)),
            20 | 21 => (ColorSpace::Custom, gamma_profile(2.4)),
            _ => return Err(Error::INVALID_ARGUMENT),
        };
        if matches!(code, 3 | 12 | 14 | 17 | 21 | 25) {
            profile.update_rgb_colorimetry(white_point_d65(), ColorPrimaries::BT_2020);
        } else if code == 2 {
            profile.update_rgb_colorimetry(white_point_d65(), ColorPrimaries::BT_709);
        }
        Ok(ColorContext(Rc::new(Context {
            device: self.clone(),
            space,
            source: ColorProfileSource::Dxgi(code),
            bytes: Box::default(),
            profile,
        })))
    }
}

impl ColorContext {
    pub fn source(&self) -> ColorProfileSource {
        self.0.source
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const REC709: SimpleColorProfile = SimpleColorProfile {
        red: [0.64, 0.33],
        green: [0.30, 0.60],
        blue: [0.15, 0.06],
        white_xz: [0.9504559, 1.0890578],
        gamma: Gamma1::G22,
    };
    #[test]
    fn descriptors_reject_invalid_colorimetry_and_do_not_alias_empty_icc_payloads() {
        let (_, device, _) = crate::direct2d::tests::setup();
        for bad in [
            SimpleColorProfile {
                red: REC709.green,
                ..REC709
            },
            SimpleColorProfile {
                green: [0., f32::NAN],
                ..REC709
            },
            SimpleColorProfile {
                blue: [0.9, 0.4],
                ..REC709
            },
            SimpleColorProfile {
                white_xz: [0., 1.],
                ..REC709
            },
        ] {
            assert_eq!(
                device.create_simple_color_context(bad).err(),
                Some(Error::INVALID_ARGUMENT)
            );
        }
        assert!(device.create_dxgi_color_context(4).is_err());
        assert!(device.create_dxgi_color_context(8).is_err());
        let simple = device.create_simple_color_context(REC709).unwrap();
        let linear = device
            .create_simple_color_context(SimpleColorProfile {
                gamma: Gamma1::G10,
                ..REC709
            })
            .unwrap();
        assert!(simple != linear);
        assert_eq!(simple.source(), ColorProfileSource::Simple(REC709));
        assert!(simple.profile().is_empty());
        assert!(simple == device.create_simple_color_context(REC709).unwrap());
        assert!(linear != device.create_dxgi_color_context(1).unwrap());
        let mut conversion = Conversion {
            source: Some(simple),
            destination: Some(linear),
            intents: [1; 2],
            quality: 1,
        };
        assert_eq!(conversion.sample().err(), Some(Error::INVALID_ARGUMENT));
        conversion.quality = 2;
        let table = conversion.sample().unwrap();
        assert!(
            (table[32][0] - 0.5f32.powf(2.2)).abs() < 0.0005,
            "{:?}",
            table[32]
        );
    }
    #[test]
    fn best_quality_cube_preserves_sdr_and_the_direct2d_pq_white_level() {
        let (_, device, _) = crate::direct2d::tests::setup();
        let context = |code| Some(device.create_dxgi_color_context(code).unwrap());
        let mut conversion = Conversion {
            source: context(0),
            destination: context(1),
            intents: [1; 2],
            quality: 2,
        };
        let cache = ColorCache::default();
        let sdr = cache.lookup(&conversion).unwrap();
        assert!((sdr[32][0] - 0.214041).abs() < 0.0005);
        conversion.source = context(12);
        let hdr = cache.lookup(&conversion).unwrap();
        assert!(!Rc::ptr_eq(&sdr, &hdr));
        let white = hdr.last().unwrap();
        for value in &white[..3] {
            assert!((*value - 125.).abs() < 0.08, "{white:?}");
        }
        let mid = hdr[32 * (65 * 65 + 65 + 1)];
        assert!((mid[0] - 1.153).abs() < 0.004, "{mid:?}");
        for code in [2, 3, 14, 20, 21] {
            let space = ColorProfileSource::Dxgi(code);
            assert_eq!(space.decode(16. / 255.), 0.);
            assert_eq!(
                space.decode(235. / 255.),
                if code == 14 { 125. } else { 1. }
            );
            assert!((space.encode(space.decode(0.5)) - 0.5).abs() < 0.0001);
        }
    }
}
