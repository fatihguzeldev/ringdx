use super::{Device, DeviceCreation, Error, Factory, PresentationParameters, SwapEffect, Version};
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
            4 if eight => SwapEffect::CopyVsync,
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
        70 => PixelFormat::Z16Lockable,
        82 => PixelFormat::Z32FloatLockable,
        84 => PixelFormat::Z32Lockable,
        85 => PixelFormat::Stencil8Lockable,
        75 => PixelFormat::Z24S8,
        80 => PixelFormat::Z16,
        _ => return None,
    })
}

pub(super) fn native_format(format: PixelFormat) -> u32 {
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
        PixelFormat::Z16Lockable => 70,
        PixelFormat::Z32FloatLockable => 82,
        PixelFormat::Z32Lockable => 84,
        PixelFormat::Stencil8Lockable => 85,
        PixelFormat::Z24S8 => 75,
        PixelFormat::Z16 => 80,
        PixelFormat::Xrgb8888Srgb
        | PixelFormat::Argb8888Srgb
        | PixelFormat::Abgr8888Srgb
        | PixelFormat::Rg8Unorm
        | PixelFormat::R8Unorm
        | PixelFormat::A8Unorm
        | PixelFormat::Compressed(_)
        | PixelFormat::PackedRgb(_)
        | PixelFormat::Typed(_)
        | PixelFormat::Video(_)
        | PixelFormat::Z32Float
        | PixelFormat::Z32FloatS8 => 0,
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

    pub fn write_base(self, bytes: &mut [u8]) -> Result<(), Error> {
        let out = bytes.get_mut(..16).ok_or(Error::INVALID_CALL)?;
        for (field, value) in out.chunks_exact_mut(4).zip([
            self.width,
            self.height,
            self.refresh_hz,
            native_format(self.format),
        ]) {
            field.copy_from_slice(&value.to_le_bytes());
        }
        Ok(())
    }
    pub(super) fn write_ex(
        self,
        bytes: Option<&mut [u8]>,
        rotation: Option<&mut u32>,
    ) -> Result<(), Error> {
        if let Some(bytes) = bytes {
            self.write(bytes)?;
        }
        if let Some(rotation) = rotation {
            *rotation = 1;
        } // D3DDISPLAYROTATION_IDENTITY
        Ok(())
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
    #[allow(clippy::too_many_arguments)]
    pub fn create_device_from_parameters(
        &self,
        thread: u64,
        process: u64,
        creation: DeviceCreation,
        pointers: PointerWidth,
        bytes: &mut [u8],
        client_size: [u32; 2],
        fullscreen: Option<&[u8]>,
    ) -> Result<Device, Error> {
        let layout = PresentLayout::new(self.version(), pointers);
        let desktop = self.display_mode(creation.adapter)?;
        let params = layout.decode(bytes, client_size, desktop.format)?;
        let mode = fullscreen.map(DisplayModeEx::decode).transpose()?;
        let device = self.create_device_on(thread, process, creation, params, mode)?;
        layout.write_created(bytes, &device.presentation_parameters())?;
        Ok(device)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ResetNotice {
    pub thread: u64,
    pub window: u64,
    pub old: PresentationParameters,
    pub requested: PresentationParameters,
}
enum ResetEntry<'a> {
    Base,
    Ex(Option<&'a [u8]>),
}

impl Device {
    pub fn get_display_mode_ex(
        &self,
        chain: usize,
        bytes: Option<&mut [u8]>,
        rotation: Option<&mut u32>,
    ) -> Result<(), Error> {
        if self.version() != Version::D3d9Ex {
            return Err(Error::INVALID_CALL);
        }
        self.swap_chain_display_mode(chain)?
            .write_ex(bytes, rotation)
    }
    /// The inherited Reset slot takes only D3DPRESENT_PARAMETERS, even on a 9Ex object.
    pub fn reset_base_from_parameters(
        &mut self,
        thread: u64,
        pointers: PointerWidth,
        bytes: &mut [u8],
        client_size: [u32; 2],
        notify: impl FnOnce(&mut Device, ResetNotice),
    ) -> Result<(), Error> {
        self.reset_parameters(
            thread,
            pointers,
            bytes,
            client_size,
            ResetEntry::Base,
            notify,
        )
    }

    /// The host delivers its synchronous window notifications while no resource is borrowed.
    pub fn reset_from_parameters(
        &mut self,
        thread: u64,
        pointers: PointerWidth,
        bytes: &mut [u8],
        client_size: [u32; 2],
        fullscreen: Option<&[u8]>,
        notify: impl FnOnce(&mut Device, ResetNotice),
    ) -> Result<(), Error> {
        let entry = if self.version() == Version::D3d9Ex || fullscreen.is_some() {
            ResetEntry::Ex(fullscreen)
        } else {
            ResetEntry::Base
        };
        self.reset_parameters(thread, pointers, bytes, client_size, entry, notify)
    }

    fn reset_parameters(
        &mut self,
        thread: u64,
        pointers: PointerWidth,
        bytes: &mut [u8],
        client_size: [u32; 2],
        entry: ResetEntry<'_>,
        notify: impl FnOnce(&mut Device, ResetNotice),
    ) -> Result<(), Error> {
        if self.thread != thread || self.resetting || self.scene || self.recording.is_some() {
            return Err(Error::INVALID_CALL);
        }
        let layout = PresentLayout::new(self.version(), pointers);
        let adapter = self.creation_parameters().adapter;
        let bytes = bytes.get_mut(..layout.size()).ok_or(Error::INVALID_CALL)?;
        let request = (|| {
            let desktop = self.factory().display_mode(adapter)?;
            let params = layout
                .decode(bytes, client_size, desktop.format)?
                .checked(&self.factory())?;
            let mode = match entry {
                ResetEntry::Base => None,
                ResetEntry::Ex(mode)
                    if self.version() == Version::D3d9Ex && (params.windowed || mode.is_some()) =>
                {
                    mode.map(DisplayModeEx::decode).transpose()?
                }
                ResetEntry::Ex(_) => return Err(Error::INVALID_CALL),
            };
            self.factory().fullscreen_mode(adapter, params, mode)?;
            Ok((params, mode))
        })();
        let (params, mode) = match request {
            Ok(p) => p,
            Err(e) => {
                self.record_failed_reset();
                if self.version() != Version::D3d8 {
                    layout.write_reset9(bytes)?;
                }
                return Err(e);
            }
        };
        let window = if params.window != 0 {
            params.window
        } else {
            self.creation_parameters().focus_window
        };
        let notice = ResetNotice {
            thread,
            window,
            old: self.presentation_parameters(),
            requested: params,
        };
        {
            struct ResetNotification<'a>(&'a mut Device);
            impl Drop for ResetNotification<'_> {
                fn drop(&mut self) {
                    self.0.resetting = false;
                }
            }
            self.resetting = true;
            let guard = ResetNotification(self);
            notify(guard.0, notice);
        }
        // Reentry can release or acquire a default-pool reference. Reset checks the live set here.
        let result = self.reset_with_mode(thread, params, mode);
        if self.version() == Version::D3d8 {
            if result.is_ok() {
                layout.write_created(bytes, &params)?;
            }
        } else {
            layout.write_reset9(bytes)?;
        }
        result
    }
}

#[derive(Clone, Copy)]
pub struct DisplayModeFilter {
    format: PixelFormat,
    ordering: u32,
}
impl DisplayModeFilter {
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() < 12 || word(bytes, 0) != 12 || word(bytes, 8) > 2 {
            return Err(Error::INVALID_CALL);
        }
        Ok(Self {
            format: pixel_format(word(bytes, 4)).ok_or(Error::INVALID_CALL)?,
            ordering: word(bytes, 8),
        })
    }
}
impl Factory {
    pub fn adapter_mode_count_ex(&self, adapter: u32, filter: DisplayModeFilter) -> u32 {
        if self.version() != Version::D3d9Ex || filter.ordering == 2 {
            return 0;
        }
        self.adapter_mode_count(adapter, Some(filter.format))
    }
    pub fn enum_adapter_mode_ex(
        &self,
        adapter: u32,
        filter: DisplayModeFilter,
        index: u32,
        bytes: &mut [u8],
    ) -> Result<(), Error> {
        if index >= self.adapter_mode_count_ex(adapter, filter) {
            return Err(Error::INVALID_CALL);
        }
        self.enum_adapter_mode(adapter, Some(filter.format), index)?
            .write(bytes)
    }
    pub fn get_display_mode_ex(
        &self,
        adapter: u32,
        bytes: &mut [u8],
        rotation: Option<&mut u32>,
    ) -> Result<(), Error> {
        if self.version() != Version::D3d9Ex {
            return Err(Error::INVALID_CALL);
        }
        self.display_mode(adapter)?.write_ex(Some(bytes), rotation)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn d3d8_copy_vsync_requires_one_backbuffer_and_observes_native_refresh_rules() {
        let mut bytes = [0; 64];
        bytes[20] = 4;
        bytes[8] = 22;
        bytes[28] = 1;
        let eight = Version::D3d8;
        let factory = Factory::new(eight);
        let layout = PresentLayout::new(eight, PointerWidth::Bits32);
        let mut p = layout
            .decode(&bytes, [20, 20], PixelFormat::Xrgb8888)
            .unwrap();
        assert_eq!(
            (p.swap_effect, p.refresh_periods(eight)),
            (SwapEffect::CopyVsync, 1)
        );
        p.back_buffer_count = 2;
        assert_eq!(p.checked(&factory), Err(Error::INVALID_CALL));
        p.back_buffer_count = 1;
        p.interval = 0x8000_0000;
        assert_eq!(p.checked(&factory), Err(Error::INVALID_CALL));
        p.windowed = false;
        assert_eq!(p.checked(&factory).unwrap().refresh_periods(eight), 1);
        p.interval = 4;
        assert_eq!(p.checked(&factory).unwrap().refresh_periods(eight), 3);
        assert_eq!(
            p.checked(&Factory::new(Version::D3d9)),
            Err(Error::INVALID_CALL)
        );
    }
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
    #[test]
    fn inherited_ex_reset_infers_a_fullscreen_mode_while_resetex_requires_a_displaymode() {
        let f = Factory::new(Version::D3d9Ex);
        let mode = f
            .enum_adapter_mode(0, Some(PixelFormat::Xrgb8888), 0)
            .unwrap();
        let mut device = f
            .create_device(
                1,
                1,
                PresentationParameters::windowed(2, 2, PixelFormat::Argb8888),
            )
            .unwrap();
        let mut raw = [0u8; 56];
        for (at, val) in [
            (0, mode.width),
            (4, mode.height),
            (8, native_format(mode.format)),
            (12, 1),
            (24, 1),
            (28, 42),
        ] {
            raw[at..at + 4].copy_from_slice(&val.to_le_bytes());
        }
        let mut missing = raw;
        assert_eq!(
            device.reset_from_parameters(
                1,
                PointerWidth::Bits32,
                &mut missing,
                [0, 0],
                None,
                |_, _| panic!()
            ),
            Err(Error::INVALID_CALL)
        );
        device
            .reset_base_from_parameters(1, PointerWidth::Bits32, &mut raw, [0, 0], |_, n| {
                assert!(!n.requested.windowed)
            })
            .unwrap();
        assert_eq!(word(&raw, 8), native_format(mode.format));
        assert_eq!(word(&raw, 0), 0);
        assert_eq!(device.presentation_parameters().width, mode.width);
    }
    #[test]
    fn reset_delivers_messages_on_the_creator_and_revalidates_released_surfaces() {
        let f = Factory::new(Version::D3d9);
        let create = DeviceCreation {
            adapter: 0,
            device_type: 1,
            focus_window: 85,
            behavior: 0x20,
        };
        let mut bytes = [0u8; 56];
        bytes[24] = 1;
        bytes[32] = 1;
        let mut device = f
            .create_device_from_parameters(
                7,
                2,
                create,
                PointerWidth::Bits32,
                &mut bytes,
                [30, 20],
                None,
            )
            .unwrap();
        assert_eq!(word(&bytes, 0), 30);
        bytes[0] = 40;
        let before = bytes;
        assert_eq!(
            device.reset_from_parameters(
                8,
                PointerWidth::Bits32,
                &mut bytes,
                [40, 20],
                None,
                |_, _| panic!("wrong thread")
            ),
            Err(Error::INVALID_CALL)
        );
        assert_eq!(bytes, before);
        let back = device.back_buffer(0).unwrap();
        device
            .reset_from_parameters(
                7,
                PointerWidth::Bits32,
                &mut bytes,
                [40, 20],
                None,
                |d, notice| {
                    assert_eq!((notice.thread, notice.window), (7, 85));
                    assert_eq!(d.reset(7, notice.requested), Err(Error::INVALID_CALL));
                    drop(back);
                },
            )
            .unwrap();
        assert_eq!(device.back_buffer(0).unwrap().image().width(), 40);
        assert_eq!(bytes[..16], [0; 16]);
        for state in [
            super::super::DeviceStatus::Ready,
            super::super::DeviceStatus::NotReset,
        ] {
            device.notify_status(state);
            bytes[0] = 24;
            bytes[24] = 42;
            assert_eq!(
                device.reset_from_parameters(
                    7,
                    PointerWidth::Bits32,
                    &mut bytes,
                    [40, 20],
                    None,
                    |_, _| panic!("invalid swap effect")
                ),
                Err(Error::INVALID_CALL)
            );
            assert_eq!(bytes[..16], [0; 16]);
            assert_eq!(
                device.test_cooperative_level(),
                Err(if state == super::super::DeviceStatus::Ready {
                    Error::DEVICE_LOST
                } else {
                    Error::DEVICE_NOT_RESET
                })
            );
        }
    }
}
