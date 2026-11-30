use crate::graphics::{Graphics, PixelFormat};
use serde::{Deserialize, Serialize};

use super::{
    Error, Handle, Response, Result, Session, Version, adapter_mode, draw::program_color,
    valid_adapter,
};

pub(super) const ENABLE_PRESENT_STATS: u32 = 0x4000;
const SOFTWARE: u32 = 0x20;
const HARDWARE: u32 = 0x40;
const MIXED: u32 = 0x80;
const PURE: u32 = 0x10;

const fn hal() -> u32 {
    1
}
const fn hardware() -> u32 {
    HARDWARE
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct CreationParameters {
    #[serde(default)]
    pub adapter: u32,
    #[serde(default = "hal")]
    pub device_type: u32,
    #[serde(default)]
    pub focus_window: Option<Handle>,
    #[serde(default = "hardware")]
    pub behavior_flags: u32,
}

impl Default for CreationParameters {
    fn default() -> Self {
        Self {
            adapter: 0,
            device_type: hal(),
            focus_window: None,
            behavior_flags: HARDWARE,
        }
    }
}
impl CreationParameters {
    pub(super) fn validate(self, version: Version) -> Result<()> {
        valid_adapter(self.adapter)?;
        validate_device_type(self.device_type)?;
        let vp = self.behavior_flags & (SOFTWARE | HARDWARE | MIXED);
        if !matches!(vp, SOFTWARE | HARDWARE | MIXED)
            || self.behavior_flags & PURE != 0 && vp != HARDWARE
        {
            return Err(Error::INVALID_CALL);
        }
        // A pure device suppresses state getters and cannot use the ordinary device contract.
        const FPU_PRESERVE: u32 = 0x2;
        const MULTITHREADED: u32 = 0x4;
        const NO_WINDOW_CHANGES: u32 = 0x800;
        let mut supported =
            SOFTWARE | HARDWARE | MIXED | FPU_PRESERVE | MULTITHREADED | NO_WINDOW_CHANGES;
        // Software vertex work already executes on the caller thread, and the browser has no PrintScreen hook.
        if version != Version::D3d8 {
            supported |= 0x2000;
        }
        if version.is_ex() {
            supported |= ENABLE_PRESENT_STATS | 0x8000;
        }
        if self.behavior_flags & !supported != 0 {
            return Err(Error::NOT_AVAILABLE);
        }
        Ok(())
    }
    pub(super) fn mixed(self) -> bool {
        self.behavior_flags & MIXED != 0
    }
    pub(super) fn software(self) -> bool {
        self.behavior_flags & SOFTWARE != 0
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum AdapterRequest {
    Identifier,
    ModeCount {
        format: Option<PixelFormat>,
    },
    EnumMode {
        format: Option<PixelFormat>,
        mode: u32,
    },
    CheckDeviceType {
        #[serde(default = "hal")]
        device_type: u32,
        display_format: PixelFormat,
        back_buffer_format: PixelFormat,
        windowed: bool,
    },
    CheckDepthStencilMatch {
        #[serde(default = "hal")]
        device_type: u32,
        display_format: PixelFormat,
        target_format: PixelFormat,
        depth_format: PixelFormat,
    },
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct AdapterIdentifier {
    pub driver: &'static str,
    pub description: &'static str,
    pub device_name: &'static str,
    pub vendor_id: u32,
    pub device_id: u32,
    pub luid: u64,
    pub device_identifier: [u8; 16],
}

impl Session {
    pub(super) fn display_mode(&self, graphics: &Graphics) -> super::AdapterMode {
        let mut mode = adapter_mode(graphics);
        if let Some(current) = self.fullscreen.and_then(|id| self.devices.get(id.0)) {
            mode.width = current.presentation.width;
            mode.height = current.presentation.height;
            mode.format = current.presentation.format;
        }
        mode
    }

    pub(super) fn update_display_owner(&mut self, device: Handle, windowed: bool) {
        if !windowed {
            self.fullscreen = Some(device);
        } else if self.fullscreen == Some(device) {
            self.fullscreen = None;
        }
    }

    pub(super) fn adapter_request(
        &self,
        graphics: &Graphics,
        factory: Handle,
        adapter: u32,
        request: AdapterRequest,
    ) -> Result<Response> {
        use AdapterRequest::*;
        let version = self.factory_version(factory)?;
        valid_adapter(adapter)?;
        let display = adapter_mode(graphics);
        let matches_mode = |format: Option<PixelFormat>| match (version, format) {
            (Version::D3d8, None) => Ok(true),
            (_, Some(format)) => Ok(format == display.format),
            _ => Err(Error::INVALID_CALL),
        };
        match request {
            Identifier => Ok(Response::AdapterIdentifier(AdapterIdentifier {
                driver: "ringdx",
                description: "RingDX WebGPU adapter",
                device_name: r"\\.\DISPLAY1",
                vendor_id: 0,
                device_id: 0,
                luid: crate::graphics::ADAPTER_LUID,
                // Native GUID byte order for the RingDX virtual adapter (UUIDv5).
                device_identifier: [
                    204, 236, 167, 90, 154, 58, 128, 90, 142, 237, 165, 59, 158, 137, 157, 160,
                ],
            })),
            ModeCount { format } => Ok(Response::Number(u32::from(matches_mode(format)?))),
            EnumMode { format, mode } => {
                if mode != 0 || !matches_mode(format)? {
                    return Err(Error::INVALID_CALL);
                }
                Ok(Response::Mode(display))
            }
            CheckDeviceType {
                device_type,
                display_format,
                back_buffer_format,
                windowed,
            } => {
                let compatible = if windowed {
                    program_color(back_buffer_format)
                        || matches!(
                            back_buffer_format,
                            PixelFormat::Rgb565 | PixelFormat::Rgb555 | PixelFormat::Argb1555
                        )
                } else {
                    matches!(
                        back_buffer_format,
                        PixelFormat::Argb8888 | PixelFormat::Xrgb8888
                    )
                };
                validate_device_type(device_type)?;
                if display_format != display.format || !compatible {
                    return Err(Error::NOT_AVAILABLE);
                }
                Ok(Response::Unit)
            }
            CheckDepthStencilMatch {
                device_type,
                display_format,
                target_format,
                depth_format,
            } => {
                validate_device_type(device_type)?;
                if display_format != display.format
                    || !program_color(target_format)
                    || !depth_format.is_depth()
                    || depth_format.is_lockable_plane()
                {
                    return Err(Error::NOT_AVAILABLE);
                }
                Ok(Response::Unit)
            }
        }
    }

    pub(super) fn set_software_processing(&mut self, owner: Handle, enabled: bool) -> Result<()> {
        let device = self.device_mut(owner)?;
        if !device.creation.mixed() {
            return Err(Error::INVALID_CALL);
        }
        device.software_processing = enabled;
        Ok(())
    }
}

fn validate_device_type(device_type: u32) -> Result<()> {
    match device_type {
        1 => Ok(()),
        2..=4 => Err(Error::NOT_AVAILABLE),
        _ => Err(Error::INVALID_CALL),
    }
}
