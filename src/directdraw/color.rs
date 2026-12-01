use super::{Error, GammaRamp, Role, Surface};
use std::rc::Rc;

const BRIGHTNESS: u32 = 1;
const CONTRAST: u32 = 2;
const HUE: u32 = 4;
const SATURATION: u32 = 8;
const GAMMA: u32 = 32;
const COLOR_ENABLE: u32 = 64;
const SUPPORTED: u32 = BRIGHTNESS | CONTRAST | HUE | SATURATION | GAMMA | COLOR_ENABLE;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct ColorControl {
    brightness: i32,
    contrast: i32,
    hue: i32,
    saturation: i32,
    gamma: i32,
    color_enable: i32,
}

impl Default for ColorControl {
    fn default() -> Self {
        Self {
            brightness: 750,
            contrast: 10000,
            hue: 0,
            saturation: 10000,
            gamma: 1,
            color_enable: 1,
        }
    }
}

impl ColorControl {
    // Rotate chroma about the luma axis, then apply contrast around mid-gray.
    // Signed fixed point keeps CPU and fragment output identical at rounding boundaries.
    pub(super) fn matrix(self) -> [[i32; 4]; 3] {
        let luma = [0.299, 0.587, 0.114];
        let sat = f64::from(self.saturation * self.color_enable) / 10000.;
        let contrast = f64::from(self.contrast) / 10000.;
        let (sin, cos) = f64::from(self.hue).to_radians().sin_cos();
        let mut rows = [[0; 4]; 3];
        for input in 0..3 {
            let y = luma[input];
            let u = ([0., 0., 1.][input] - y) / 1.772;
            let v = ([1., 0., 0.][input] - y) / 1.402;
            let (u, v) = (sat * (cos * u - sin * v), sat * (sin * u + cos * v));
            let (r, b) = (y + 1.402 * v, y + 1.772 * u);
            let g = (y - luma[0] * r - luma[2] * b) / luma[1];
            for (row, factor) in rows.iter_mut().zip([r, g, b]) {
                row[input] = (factor * contrast * 4096.).round() as i32;
            }
        }
        let offset = 127.5 * (1. - contrast) + 255. * f64::from(self.brightness - 750) / 10000.;
        for row in &mut rows {
            row[3] = (offset * 4096.).round() as i32;
        }
        rows
    }

    pub(super) fn ramp(self, original: &Rc<GammaRamp>) -> Rc<GammaRamp> {
        if self.gamma == 1 {
            return original.clone();
        }
        let power = 1. / f64::from(self.gamma);
        let indices: [usize; 256] =
            std::array::from_fn(|i| (255. * (i as f64 / 255.).powf(power)).round() as usize);
        Rc::new(std::array::from_fn(|channel| {
            std::array::from_fn(|i| original[channel][indices[i]])
        }))
    }
}
impl Surface {
    fn check_color(&self, data: &[u8]) -> Result<(), Error> {
        if self.descriptor().role != Role::Primary {
            return Err(Error::InvalidCaps);
        }
        if data.len() < 40 || data[..4] != 40u32.to_le_bytes() {
            return Err(Error::InvalidParams);
        }
        Ok(())
    }
    pub fn get_color_controls(&self, data: &mut [u8]) -> Result<(), Error> {
        self.check_color(data)?;
        let v = self.creator().inner.color.get();
        for (dst, value) in data[..40].chunks_exact_mut(4).zip([
            40,
            SUPPORTED as i32,
            v.brightness,
            v.contrast,
            v.hue,
            v.saturation,
            0,
            v.gamma,
            v.color_enable,
            0,
        ]) {
            dst.copy_from_slice(&value.to_le_bytes());
        }
        Ok(())
    }
    pub fn set_color_controls(&self, data: &[u8]) -> Result<(), Error> {
        self.check_color(data)?;
        let get = |offset: usize| i32::from_le_bytes(data[offset..offset + 4].try_into().unwrap());
        let flags = get(4) as u32;
        if flags & !SUPPORTED != 0 {
            return Err(Error::Unsupported);
        }
        let dd = self.creator();
        let mut pending = dd.inner.color.get();
        for (bit, at, field, min, max) in [
            (BRIGHTNESS, 8, &mut pending.brightness, 0, 10000),
            (CONTRAST, 12, &mut pending.contrast, 0, 20000),
            (HUE, 16, &mut pending.hue, -180, 180),
            (SATURATION, 20, &mut pending.saturation, 0, 20000),
            (GAMMA, 28, &mut pending.gamma, 1, 500),
            (COLOR_ENABLE, 32, &mut pending.color_enable, 0, 1),
        ] {
            if flags & bit != 0 {
                let value = get(at);
                if !(min..=max).contains(&value) {
                    return Err(Error::InvalidParams);
                }
                *field = value;
            }
        }
        if dd.inner.color.replace(pending) != pending {
            dd.inner.color_matrix.set(pending.matrix());
            *dd.inner.display_ramp.borrow_mut() = pending.ramp(&dd.inner.gamma.borrow());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::directdraw::{CooperativeLevel, DirectDraw, SurfaceDesc, Version};
    use crate::graphics::PixelFormat;
    #[test]
    fn monochrome_and_rejected_changes_preserve_the_source_and_guest_state() {
        let dd = DirectDraw::new(Version::V7);
        dd.set_cooperative_level(CooperativeLevel::Normal { window: None })
            .unwrap();
        let s = dd
            .create_surface(SurfaceDesc::primary(1, 1, PixelFormat::Xrgb8888))
            .unwrap();
        s.read_image()
            .unwrap()
            .replace_bytes(&[0, 0, 255, 0])
            .unwrap();
        let mut data = [0u8; 40];
        data[..4].copy_from_slice(&40u32.to_le_bytes());
        data[4..8].copy_from_slice(&COLOR_ENABLE.to_le_bytes());
        s.set_color_controls(&data).unwrap();
        assert_eq!(
            s.display_frame().unwrap().rgba8().unwrap(),
            [76, 76, 76, 255]
        );
        data[4..8].copy_from_slice(&(COLOR_ENABLE | HUE).to_le_bytes());
        data[16..20].copy_from_slice(&181i32.to_le_bytes());
        data[32] = 1;
        assert_eq!(s.set_color_controls(&data), Err(Error::InvalidParams));
        s.get_color_controls(&mut data).unwrap();
        assert_eq!(&data[32..36], &[0; 4]);
        assert_eq!(s.read_image().unwrap().try_read(|bytes| bytes[2]), Ok(255));
    }
}
