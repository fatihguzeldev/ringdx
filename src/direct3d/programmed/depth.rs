use super::{Device, Error, Pool, Result, Surface, SurfaceKind, Version};
use crate::graphics::{PixelFormat as F, Rect, Renderer};

fn unpack_depth(pixel: &[u8], format: F) -> f64 {
    match format {
        F::Z16 | F::Z16Lockable => {
            f64::from(u16::from_le_bytes(pixel.try_into().unwrap())) / 65535.0
        }
        F::Z24S8 => f64::from(u32::from_le_bytes(pixel.try_into().unwrap()) >> 8) / 16777215.0,
        F::Z32Lockable => {
            f64::from(u32::from_le_bytes(pixel.try_into().unwrap())) / f64::from(u32::MAX)
        }
        F::Z32FloatLockable => {
            f64::from(f32::from_le_bytes(pixel.try_into().unwrap()).clamp(0.0, 1.0))
        }
        _ => unreachable!(),
    }
}

fn write_depth(pixel: &mut [u8], format: F, z: f64) {
    match format {
        F::Z16 | F::Z16Lockable => {
            pixel.copy_from_slice(&((z * 65535.0).round() as u16).to_le_bytes())
        }
        F::Z32Lockable => {
            pixel.copy_from_slice(&((z * f64::from(u32::MAX)).round() as u32).to_le_bytes())
        }
        F::Z32FloatLockable => pixel.copy_from_slice(&(z as f32).to_le_bytes()),
        F::Z24S8 => {
            pixel[1..].copy_from_slice(&((z * 16777215.0).round() as u32).to_le_bytes()[..3])
        }
        _ => unreachable!(),
    }
}

impl Device {
    pub(super) async fn transfer_depth(
        &self,
        renderer: &mut impl Renderer,
        from: &Surface,
        source: Rect,
        to: &Surface,
        target: Rect,
    ) -> Result<()> {
        let src = from.image();
        let dst = to.image();
        let (sf, df) = (src.format(), dst.format());
        let (plane, attachment) = if sf.lockable_plane() {
            (from, to)
        } else {
            (to, from)
        };
        let stencil = plane.image.format() == F::Stencil8Lockable;
        if self.version() != Version::D3d9Ex
            || !plane.image.format().lockable_plane()
            || plane.kind() != SurfaceKind::Plain
            || plane.pool() != Pool::SystemMemory
            || attachment.kind() != SurfaceKind::Depth
            || !super::caps::depth_target(attachment.image.format())
            || attachment.pool() != Pool::Default
            || stencil && attachment.image.format() != F::Z24S8
        {
            return Err(Error::INVALID_CALL);
        }
        let (w, h) = (source.right - source.left, source.bottom - source.top);
        let sb = sf.bytes_per_pixel() as usize;
        let db = df.bytes_per_pixel() as usize;
        if sf.lockable_plane() {
            let mut words = Vec::new();
            words
                .try_reserve_exact(w as usize * h as usize)
                .map_err(|_| Error::OUT_OF_MEMORY)?;
            src.try_read(|data| {
                for y in source.top..source.bottom {
                    let start = y as usize * src.pitch() as usize + source.left as usize * sb;
                    for p in data[start..start + w as usize * sb].chunks_exact(sb) {
                        words.push(if stencil {
                            u32::from(p[0])
                        } else {
                            (unpack_depth(p, sf) as f32).to_bits()
                        });
                    }
                }
            })?;
            match renderer.write_depth_plane(dst, target, stencil, &words) {
                Ok(()) => return Ok(()),
                Err(crate::graphics::RenderError::Unsupported) if dst.cpu_is_current() => (),
                Err(e) => return Err(e.into()),
            }
        } else if !src.cpu_is_current() {
            let revisions = (src.revision(), dst.revision());
            renderer.synchronize_image(src).await?;
            self.live()?;
            if revisions != (src.revision(), dst.revision()) || dst.leased() || src.leased() {
                return Err(Error::WAS_STILL_DRAWING);
            }
        }
        src.try_read(|data| {
            dst.write_region(target, |out| {
                for row in 0..h as usize {
                    let s = (source.top as usize + row) * src.pitch() as usize
                        + source.left as usize * sb;
                    let d = (target.top as usize + row) * dst.pitch() as usize
                        + target.left as usize * db;
                    for (i, o) in data[s..s + w as usize * sb]
                        .chunks_exact(sb)
                        .zip(out[d..d + w as usize * db].chunks_exact_mut(db))
                    {
                        if stencil {
                            o[0] = i[0];
                        } else {
                            write_depth(o, df, unpack_depth(i, sf));
                        }
                    }
                }
            })
        })??;
        Ok(())
    }
}
