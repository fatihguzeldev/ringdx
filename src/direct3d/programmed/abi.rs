use super::{Device, Error, Factory, PresentationParameters, SwapEffect, Version};
use crate::graphics::{PixelFormat, PointerWidth};

/// Layout of the caller's D3DPRESENT_PARAMETERS, including native HWND alignment.
#[derive(Clone, Copy)]
pub struct PresentLayout {
    version: Version,
    pointers: PointerWidth,
}

impl PresentLayout {
    pub fn new(version: Version, pointers: PointerWidth) -> Self {
        Self { version, pointers }
    }

    pub fn size(self) -> usize {
        match (self.version, self.pointers) {
            (Version::D3d8, PointerWidth::Bits32) => 52,
            (Version::D3d8, PointerWidth::Bits64) | (_, PointerWidth::Bits32) => 56,
            (_, PointerWidth::Bits64) => 64,
        }
    }

    fn window_offset(self) -> usize {
        match (self.version, self.pointers) {
            (Version::D3d8, _) => 24,
            (_, PointerWidth::Bits32) => 28,
            (_, PointerWidth::Bits64) => 32,
        }
    }

    pub fn decode(
        self,
        bytes: &[u8],
        client_size: [u32; 2],
        desktop_format: PixelFormat,
    ) -> Result<PresentationParameters, Error> {
        let bytes = bytes.get(..self.size()).ok_or(Error::INVALID_CALL)?;
        let hwnd = self.window_offset();
        let (window, tail) = match self.pointers {
            PointerWidth::Bits32 => (u64::from(word(bytes, hwnd)), hwnd + 4),
            PointerWidth::Bits64 => (
                u64::from_le_bytes(bytes[hwnd..hwnd + 8].try_into().unwrap()),
                hwnd + 8,
            ),
        };
        let eight = self.version == Version::D3d8;
        let windowed = word(bytes, tail) != 0;
        let dimension = |at, default| match word(bytes, at) {
            0 if windowed => default,
            value => value,
        };
        let format = match word(bytes, 8) {
            0 if windowed && !eight => desktop_format,
            value => pixel_format(value).ok_or(Error::NOT_AVAILABLE)?,
        };
        let swap_effect = match word(bytes, if eight { 20 } else { 24 }) {
            1 => SwapEffect::Discard,
            2 => SwapEffect::Flip,
            3 => SwapEffect::Copy,
            5 if self.version == Version::D3d9Ex => SwapEffect::FlipEx,
            _ => return Err(Error::INVALID_CALL),
        };
        let auto_depth = if word(bytes, tail + 4) != 0 {
            Some(pixel_format(word(bytes, tail + 8)).ok_or(Error::NOT_AVAILABLE)?)
        } else {
            None
        };
        Ok(PresentationParameters {
            width: dimension(0, client_size[0]),
            height: dimension(4, client_size[1]),
            format,
            back_buffer_count: word(bytes, 12).max(1),
            multisample: word(bytes, 16),
            quality: if eight { 0 } else { word(bytes, 20) },
            swap_effect,
            window,
            windowed,
            auto_depth,
            flags: word(bytes, tail + 12),
            refresh_hz: word(bytes, tail + 16),
            interval: word(bytes, tail + 20),
        })
    }

    /// Write only the fields that a successful constructor can normalize.
    pub fn write_created(
        self,
        bytes: &mut [u8],
        accepted: &PresentationParameters,
    ) -> Result<(), Error> {
        let bytes = bytes.get_mut(..self.size()).ok_or(Error::INVALID_CALL)?;
        for (offset, value) in [
            (0, accepted.width),
            (4, accepted.height),
            (8, native_format(accepted.format)),
            (12, accepted.back_buffer_count),
        ] {
            if word(bytes, offset) == 0 {
                bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
            }
        }
        Ok(())
    }

    /// Reset's in/out contract differs from device creation in D3D9.
    pub fn write_reset9(self, bytes: &mut [u8]) -> Result<(), Error> {
        if self.version == Version::D3d8 {
            return Err(Error::INVALID_CALL);
        }
        let bytes = bytes.get_mut(..self.size()).ok_or(Error::INVALID_CALL)?;
        let tail = self.window_offset()
            + if self.pointers == PointerWidth::Bits32 {
                4
            } else {
                8
            };
        let windowed = word(bytes, tail) != 0;
        bytes[..8].fill(0);
        if windowed {
            bytes[8..12].fill(0);
        }
        bytes[12..16].fill(0);
        Ok(())
    }
}

fn word(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

pub(super) fn pixel_format(value: u32) -> Option<PixelFormat> {
    Some(match value {
        20 => PixelFormat::Bgr24,
        21 => PixelFormat::Argb8888,
        22 => PixelFormat::Xrgb8888,
        23 => PixelFormat::Rgb565,
        24 => PixelFormat::Rgb555,
        32 => PixelFormat::Abgr8888,
        41 => PixelFormat::Index8,
        60 => PixelFormat::V8U8,
        61 => PixelFormat::L6V5U5,
        75 => PixelFormat::Z24S8,
        80 => PixelFormat::Z16,
        _ => return None,
    })
}

fn native_format(format: PixelFormat) -> u32 {
    match format {
        PixelFormat::Bgr24 => 20,
        PixelFormat::Argb8888 => 21,
        PixelFormat::Xrgb8888 => 22,
        PixelFormat::Rgb565 => 23,
        PixelFormat::Rgb555 => 24,
        PixelFormat::Abgr8888 => 32,
        PixelFormat::Index8 => 41,
        PixelFormat::V8U8 => 60,
        PixelFormat::L6V5U5 => 61,
        PixelFormat::Z24S8 => 75,
        PixelFormat::Z16 => 80,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DisplayModeEx {
    pub width: u32,
    pub height: u32,
    pub refresh_hz: u32,
    pub format: PixelFormat,
    pub scanline_ordering: u32,
}

impl DisplayModeEx {
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let bytes = bytes.get(..24).ok_or(Error::INVALID_CALL)?;
        if word(bytes, 0) != 24 {
            return Err(Error::INVALID_CALL);
        }
        Ok(Self {
            width: word(bytes, 4),
            height: word(bytes, 8),
            refresh_hz: word(bytes, 12),
            format: pixel_format(word(bytes, 16)).ok_or(Error::NOT_AVAILABLE)?,
            scanline_ordering: word(bytes, 20),
        })
    }

    pub fn write(self, bytes: &mut [u8]) -> Result<(), Error> {
        let bytes = bytes.get_mut(..24).ok_or(Error::INVALID_CALL)?;
        if word(bytes, 0) != 24 {
            return Err(Error::INVALID_CALL);
        }
        for (out, value) in bytes[4..].chunks_exact_mut(4).zip([
            self.width,
            self.height,
            self.refresh_hz,
            native_format(self.format),
            self.scanline_ordering,
        ]) {
            out.copy_from_slice(&value.to_le_bytes());
        }
        Ok(())
    }
}

impl Factory {
    pub fn create_device_from_parameters(
        &self,
        thread: u64,
        process: u64,
        pointers: PointerWidth,
        bytes: &mut [u8],
        client_size: [u32; 2],
        desktop_format: PixelFormat,
    ) -> Result<Device, Error> {
        let layout = PresentLayout::new(self.version(), pointers);
        let params = layout.decode(bytes, client_size, desktop_format)?;
        let device = self.create_device(thread, process, params)?;
        layout.write_created(bytes, &device.presentation_parameters())?;
        Ok(device)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guest_present_fields_preserve_handle_width_padding_and_writeback_bounds() {
        for (version, width, size, hwnd, tail) in [
            (Version::D3d8, PointerWidth::Bits32, 52, 24, 28),
            (Version::D3d8, PointerWidth::Bits64, 56, 24, 32),
            (Version::D3d9, PointerWidth::Bits32, 56, 28, 32),
            (Version::D3d9Ex, PointerWidth::Bits64, 64, 32, 40),
        ] {
            let layout = PresentLayout::new(version, width);
            let mut bytes = [0u8; 70];
            bytes[size..].fill(0xfa);
            bytes[if version == Version::D3d8 { 20 } else { 24 }] = 1;
            bytes[8] = 22;
            bytes[tail] = 1;
            bytes[hwnd] = 5;
            if width == PointerWidth::Bits64 {
                bytes[hwnd + 4] = 1;
            }
            assert_eq!(layout.size(), size);
            let params = layout
                .decode(&bytes, [120, 55], PixelFormat::Xrgb8888)
                .unwrap();
            assert_eq!(
                params.window,
                if width == PointerWidth::Bits64 {
                    (1 << 32) + 5
                } else {
                    5
                }
            );
            assert_eq!(
                (params.width, params.height, params.back_buffer_count),
                (120, 55, 1)
            );
            let original = bytes;
            assert!(
                layout
                    .write_created(&mut bytes[..size - 1], &params)
                    .is_err()
            );
            assert_eq!(original, bytes);
            layout.write_created(&mut bytes, &params).unwrap();
            assert_eq!(word(&bytes, 12), 1);
            if version != Version::D3d8 {
                layout.write_reset9(&mut bytes).unwrap();
                assert_eq!(&bytes[..16], &[0; 16]);
            }
            assert_eq!(&original[16..], &bytes[16..]);
        }
    }
}
