//! Direct2D lookup data is blue-fastest, with four channels per entry. The
//! fourth is padding for the RGB transform. The effect retains source alpha.
use super::*;
use crate::graphics::overlay::ColorLut;

#[derive(Clone)]
pub struct LookupTable3D(Device, pub(super) Rc<ColorLut>);

impl LookupTable3D {
    pub(crate) fn weak_native(&self) -> std::rc::Weak<dyn std::any::Any> {
        Rc::<ColorLut>::downgrade(&self.1)
    }
    pub fn device(&self) -> &Device {
        &self.0
    }
}

impl PartialEq for LookupTable3D {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.1, &other.1)
    }
}

impl Device {
    pub fn create_lookup_table_3d(
        &self,
        precision: u32,
        extents: [u32; 3],
        data: &[u8],
        strides: [u32; 2],
    ) -> Result<LookupTable3D> {
        self.lookup_from_rows(precision, extents, data.len(), strides, |offset, row| {
            row.copy_from_slice(&data[offset..offset + row.len()]);
            Ok(())
        })
    }

    // Keep byte offsets and precision conversion here. The guest boundary can
    // supply each row directly without allocating caller-defined stride gaps.
    pub(crate) fn lookup_from_rows(
        &self,
        precision: u32,
        extents: [u32; 3],
        len: usize,
        [row, plane]: [u32; 2],
        mut read: impl FnMut(usize, &mut [u8]) -> Result<()>,
    ) -> Result<LookupTable3D> {
        let bytes = match precision {
            1 | 2 => 4,
            3 | 4 => 8,
            5 => 16,
            _ => return Err(Error::INVALID_ARGUMENT),
        };
        if !extents.iter().all(|n| (1..=256).contains(n)) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let [w, h, d] = extents;
        let width = w * bytes;
        let slice = u64::from(h - 1) * u64::from(row) + u64::from(width);
        let end = u64::from(d - 1) * u64::from(plane) + slice;
        if row < width || u64::from(plane) < slice || end > len as u64 || end > u64::from(u32::MAX)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let mut pixels = Vec::new();
        pixels
            .try_reserve_exact((w * h * d) as usize)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        let mut scratch = [0; 256 * 16];
        let line = &mut scratch[..width as usize];
        for z in 0..d {
            for y in 0..h {
                read((z * plane + y * row) as usize, line)?;
                for entry in line.chunks_exact(bytes as usize) {
                    let mut pixel = [0., 0., 0., 1.];
                    for k in 0..3 {
                        let short = || u16::from_le_bytes([entry[k * 2], entry[k * 2 + 1]]);
                        pixel[k] = match precision {
                            1 => f32::from(entry[k]) / 255.,
                            2 => brush::linear(f32::from(entry[k]) / 255.),
                            3 => f32::from(short()) / 65535.,
                            4 => half::f16::from_bits(short()).to_f32(),
                            _ => f32::from_le_bytes(entry[k * 4..][..4].try_into().unwrap()),
                        };
                        if !pixel[k].is_finite() {
                            return Err(Error::INVALID_ARGUMENT);
                        }
                    }
                    pixels.push(pixel);
                }
            }
        }
        Ok(LookupTable3D(
            self.clone(),
            Rc::new(ColorLut {
                extents,
                pixels: pixels.into_boxed_slice(),
            }),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::direct2d::tests::setup;
    #[test]
    fn padded_rows_and_planes_are_validated_before_access() {
        let (_, device, _) = setup();
        for (precision, extents, strides, len) in [
            (0, [2; 3], [8, 16], 32),
            (1, [2, 0, 2], [8, 16], 32),
            (1, [1, 1, 257], [4, 4], 1028),
            (1, [2; 3], [7, 16], 32),
            (1, [2; 3], [8, 15], 32),
            (1, [2; 3], [10, 20], 37),
            (5, [256; 3], [u32::MAX; 2], usize::MAX),
        ] {
            assert_eq!(
                device
                    .lookup_from_rows(precision, extents, len, strides, |_, _| panic!())
                    .err(),
                Some(Error::INVALID_ARGUMENT)
            );
        }
        let mut bytes = [0xab; 38];
        for i in 0..4 {
            bytes[i * 10..i * 10 + 8].copy_from_slice(&[0, 255, 0, 0, 255, 0, 0, 0]);
        }
        let table = device
            .create_lookup_table_3d(1, [2; 3], &bytes, [10, 20])
            .unwrap();
        assert_eq!(table.1.pixels.len(), 8);
        for row in table.1.pixels.chunks_exact(2) {
            assert_eq!(row, [[0., 1., 0., 1.], [1., 0., 0., 1.]]);
        }
    }
    #[test]
    fn decode_srgb_and_float_precisions_once_without_clipping_hdr() {
        let (_, device, _) = setup();
        let sample = |p, data: &[u8]| {
            device
                .create_lookup_table_3d(p, [1; 3], data, [data.len() as u32; 2])
                .map(|t| t.1.pixels[0][0])
        };
        assert!((sample(2, &[128; 4]).unwrap() - 0.21586).abs() < 1e-5);
        assert_eq!(sample(3, &[255; 8]), Ok(1.));
        assert_eq!(
            sample(4, [0xc000u16; 4].map(u16::to_le_bytes).as_flattened()),
            Ok(-2.)
        );
        assert_eq!(
            sample(5, [4f32; 4].map(f32::to_le_bytes).as_flattened()),
            Ok(4.)
        );
        assert_eq!(sample(5, &[255; 16]), Err(Error::INVALID_ARGUMENT));
    }
}
