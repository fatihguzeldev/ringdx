//! The legacy target takes sRGB inputs even when interpolating in scRGB.
//! A device context takes straight colors already in the requested space.
use super::*;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GradientInterpolation {
    #[default]
    Straight,
    Premultiplied,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GradientOptions {
    pub pre_interpolation: ColorSpace,
    pub post_interpolation: ColorSpace,
    pub buffer_precision: u32,
    pub interpolation: GradientInterpolation,
}

#[derive(Clone, Copy)]
pub(super) enum Encoding {
    Legacy(GradientGamma),
    Context(GradientOptions),
}

impl Encoding {
    pub(super) fn options(self) -> GradientOptions {
        match self {
            Self::Context(options) => options,
            Self::Legacy(gamma) => GradientOptions {
                pre_interpolation: match gamma {
                    GradientGamma::Linear => ColorSpace::ScRgb,
                    GradientGamma::Srgb => ColorSpace::Srgb,
                },
                post_interpolation: ColorSpace::Srgb,
                buffer_precision: 1,
                interpolation: GradientInterpolation::Straight,
            },
        }
    }

    pub(super) fn input(self, mut c: Color) -> Color {
        if let Self::Legacy(gamma) = self {
            c = c.map(|v| v.clamp(0., 1.));
            if gamma == GradientGamma::Linear {
                for value in &mut c[..3] {
                    *value = linear(*value);
                }
            }
        }
        c
    }

    pub(super) fn prepare(self, color: Color) -> Color {
        let c = self.input(color);
        if self.options().interpolation == GradientInterpolation::Premultiplied {
            premultiply(c, 1.)
        } else {
            c
        }
    }

    pub(super) fn finish(self, mut color: Color) -> Color {
        let options = self.options();
        let alpha = color[3];
        for c in &mut color[..3] {
            if options.interpolation == GradientInterpolation::Premultiplied {
                *c = if alpha > 0. { *c / alpha } else { 0. };
            }
            if options.pre_interpolation != options.post_interpolation {
                let v = c.clamp(0., 1.);
                *c = if options.post_interpolation == ColorSpace::Srgb {
                    srgb(v)
                } else {
                    linear(v)
                };
            }
        }
        color
    }
}

impl Device {
    pub fn create_gradient_stops_with_options(
        &self,
        stops: &[GradientStop],
        options: GradientOptions,
        extend: GradientExtend,
    ) -> Result<GradientStops> {
        if options.pre_interpolation == ColorSpace::Custom
            || options.post_interpolation == ColorSpace::Custom
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        match options.buffer_precision {
            1 | 4 => self.gradient_stops(stops, Encoding::Context(options), extend),
            2 | 3 | 5 => Err(Error::UNSUPPORTED),
            _ => Err(Error::INVALID_ARGUMENT),
        }
    }
}
