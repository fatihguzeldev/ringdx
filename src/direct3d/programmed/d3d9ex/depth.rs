use super::super::{Error, Handle, Result, Session, Usage};
use crate::graphics::{Command, Graphics, PixelData, PixelFormat, Rect};

impl Session {
    pub(in crate::direct3d::programmed) fn update_depth_plane(
        &self,
        graphics: &mut Graphics,
        owner: Handle,
        source: Handle,
        source_rect: Rect,
        target: Handle,
        target_rect: Rect,
    ) -> Result<()> {
        if !self.device(owner)?.version.is_ex() {
            return Err(Error::INVALID_CALL);
        }
        let source = self.image(source, owner)?.level(0)?;
        let target_image = self.image(target, owner)?.level(0)?;
        if std::rc::Rc::ptr_eq(source, target_image) {
            return Err(Error::INVALID_CALL);
        }
        let mut source_level = source.borrow_mut();
        let mut target_level = target_image.borrow_mut();
        let source_format = source_level.desc.format;
        let target_format = target_level.desc.format;
        let read = target_format.is_lockable_plane();
        let (packed, plane) = if read {
            (source_format, target_format)
        } else {
            (target_format, source_format)
        };
        if !plane.is_lockable_plane()
            || !packed.is_depth()
            || packed.is_lockable_plane()
            || plane == PixelFormat::Stencil8Lockable && packed != PixelFormat::Depth24Stencil8
            || source_level.locked()
            || target_level.locked()
            || !source_level.desc.rect().contains(source_rect)
            || !target_level.desc.rect().contains(target_rect)
        {
            return Err(Error::INVALID_CALL);
        }
        if read {
            let gpu = source_level.gpu.as_ref().ok_or(Error::INVALID_CALL)?;
            if gpu.sample_count() != 1 {
                return Err(Error::INVALID_CALL);
            }
            let input = graphics.pixels(gpu).ok_or_else(|| Error::Readback {
                texture: gpu.clone(),
            })?;
            let output = target_level.cpu_storage()?;
            for y in 0..source_rect.height() {
                for x in 0..source_rect.width() {
                    let value = word(
                        input,
                        source_format,
                        source_rect.left as u32 + x,
                        source_rect.top as u32 + y,
                    );
                    let value = if plane == PixelFormat::Stencil8Lockable {
                        value & 255
                    } else {
                        encode(plane, decode(source_format, value))
                    };
                    let at = offset(
                        output,
                        target_format,
                        target_rect.left as u32 + x,
                        target_rect.top as u32 + y,
                    );
                    let bytes_per_pixel = target_format.bytes_per_pixel() as usize;
                    output.bytes[at..at + bytes_per_pixel]
                        .copy_from_slice(&value.to_le_bytes()[..bytes_per_pixel]);
                }
            }
        } else {
            let gpu = target_level.gpu.as_ref().ok_or(Error::INVALID_CALL)?;
            if gpu.sample_count() != 1
                || !self
                    .resource(target, owner)?
                    .usage
                    .has(Usage::DEPTH_STENCIL)
            {
                return Err(Error::INVALID_CALL);
            }
            let input = source_level.cpu_storage()?;
            let stencil = plane == PixelFormat::Stencil8Lockable;
            let mut values = Vec::new();
            values
                .try_reserve_exact(source_rect.width() as usize * source_rect.height() as usize)
                .map_err(|_| Error::OUT_OF_VIDEO_MEMORY)?;
            for y in 0..source_rect.height() {
                for x in 0..source_rect.width() {
                    let value = word(
                        input,
                        source_format,
                        source_rect.left as u32 + x,
                        source_rect.top as u32 + y,
                    );
                    values.push(if stencil {
                        value
                    } else {
                        (decode(source_format, value) as f32).to_bits()
                    });
                }
            }
            graphics.record(Command::DepthUpload {
                target: gpu.clone(),
                rect: target_rect,
                stencil,
                values,
            });
        }
        Ok(())
    }
}

fn offset(pixels: &PixelData, format: PixelFormat, x: u32, y: u32) -> usize {
    y as usize * pixels.pitch as usize + x as usize * format.bytes_per_pixel() as usize
}
fn word(pixels: &PixelData, format: PixelFormat, x: u32, y: u32) -> u32 {
    let at = offset(pixels, format, x, y);
    let bytes_per_pixel = format.bytes_per_pixel() as usize;
    let mut bytes = [0; 4];
    bytes[..bytes_per_pixel].copy_from_slice(&pixels.bytes[at..at + bytes_per_pixel]);
    u32::from_le_bytes(bytes)
}
fn decode(format: PixelFormat, value: u32) -> f64 {
    match format {
        PixelFormat::Depth16 | PixelFormat::Depth16Lockable => f64::from(value) / 65535.,
        PixelFormat::Depth24Stencil8 => f64::from(value >> 8) / 16777215.,
        PixelFormat::Depth32Lockable => f64::from(value) / f64::from(u32::MAX),
        _ => f64::from(f32::from_bits(value)).clamp(0., 1.),
    }
}
fn encode(format: PixelFormat, depth: f64) -> u32 {
    match format {
        PixelFormat::Depth16Lockable => (depth * 65535.).round() as u32,
        PixelFormat::Depth32Lockable => (depth * f64::from(u32::MAX)).round() as u32,
        _ => (depth as f32).to_bits(),
    }
}
