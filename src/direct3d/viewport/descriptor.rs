use super::*;

const SIZE: usize = 44;

impl ViewportObject {
    /// Encode D3DVIEWPORT (v1) or D3DVIEWPORT2 (v2/v3). The getter copies the
    /// caller's declared prefix, leaving the rest of its allocation untouched.
    pub fn write_descriptor(&self, layout: Version, output: &mut [u8]) -> Result<()> {
        if layout == Version::V7 {
            return Err(Direct3dError::NO_INTERFACE);
        }
        let size = descriptor_size(output)?;
        if !(4..=SIZE).contains(&size) || size > output.len() {
            return Err(Direct3dError::INVALID_PARAMETERS);
        }
        let viewport = self.configured()?;
        let v1 = layout == Version::V1;
        let w = viewport.width as f32;
        let h = viewport.height as f32;
        let [a, b, c, d] = match viewport.projection {
            ViewportProjection::Standard if v1 => [w / 2., h / 2., 1., 1.],
            ViewportProjection::Standard => [-1., 1., 2., 2.],
            ViewportProjection::Scale { x, y, max_x, max_y } if v1 => [
                if x == 0. { f32::INFINITY } else { x },
                if y == 0. { f32::INFINITY } else { y },
                max_x,
                max_y,
            ],
            ViewportProjection::Scale { x, y, .. } => {
                let cw = if x == 0. { 0. } else { w / x };
                let ch = if y == 0. { 0. } else { h / y };
                [-cw / 2., ch / 2., cw, ch]
            }
            ViewportProjection::Clip {
                left,
                top,
                width,
                height,
            } if v1 => [w / width, h / height, left + width, top],
            ViewportProjection::Clip {
                left,
                top,
                width,
                height,
            } => [left, top, width, height],
        };
        let (zmin, zmax) = if v1 {
            (0., 1.)
        } else {
            (viewport.min_depth, viewport.max_depth)
        };
        let words = [
            SIZE as u32,
            viewport.x,
            viewport.y,
            viewport.width,
            viewport.height,
            a.to_bits(),
            b.to_bits(),
            c.to_bits(),
            d.to_bits(),
            zmin.to_bits(),
            zmax.to_bits(),
        ];
        for (dst, word) in output[..size].chunks_mut(4).zip(words) {
            dst.copy_from_slice(&word.to_le_bytes()[..dst.len()]);
        }
        Ok(())
    }
}

fn descriptor_size(bytes: &[u8]) -> Result<usize> {
    let size = bytes
        .first_chunk::<4>()
        .ok_or(Direct3dError::INVALID_PARAMETERS)?;
    Ok(u32::from_le_bytes(*size) as usize)
}

impl Device {
    /// SetViewport and SetViewport2 use the same width on Win32 and Win64.
    pub fn set_viewport_descriptor(
        &self,
        object: &ViewportObject,
        layout: Version,
        bytes: &[u8],
    ) -> Result<()> {
        self.legacy()?;
        if layout == Version::V7 {
            return Err(Direct3dError::NO_INTERFACE);
        }
        if descriptor_size(bytes)? != SIZE || bytes.len() < SIZE {
            return Err(Direct3dError::INVALID_PARAMETERS);
        }
        if object.data.borrow().owner != Some(self.id) {
            return Err(Direct3dError::VIEWPORT_HAS_NO_DEVICE);
        }
        let [_, x, y, width, height, a, b, c, d, z0, z1] = std::array::from_fn(|i| {
            u32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap())
        });
        let [a, b, c, d] = [a, b, c, d].map(f32::from_bits);
        let (min_depth, max_depth, projection) = if layout == Version::V1 {
            (
                0.,
                1.,
                ViewportProjection::Scale {
                    x: a,
                    y: b,
                    max_x: c,
                    max_y: d,
                },
            )
        } else {
            (
                f32::from_bits(z0),
                f32::from_bits(z1),
                ViewportProjection::Clip {
                    left: a,
                    top: b,
                    width: c,
                    height: d,
                },
            )
        };
        let limit = self.target.descriptor();
        let right = x
            .checked_add(width)
            .ok_or(Direct3dError::INVALID_PARAMETERS)?;
        let bottom = y
            .checked_add(height)
            .ok_or(Direct3dError::INVALID_PARAMETERS)?;
        if (self.version != Version::V1 && (right > limit.width || bottom > limit.height))
            || ![a, b, c, d].into_iter().all(f32::is_finite)
            || !(0.0..=1.).contains(&min_depth)
            || !(min_depth..=1.).contains(&max_depth)
        {
            return Err(Direct3dError::INVALID_PARAMETERS);
        }
        object.data.borrow_mut().viewport = Some(Viewport {
            x,
            y,
            width,
            height,
            min_depth,
            max_depth,
            projection,
        });
        Ok(())
    }
}
