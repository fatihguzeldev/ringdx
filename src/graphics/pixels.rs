use serde::{Deserialize, Serialize};

use super::GraphicsError;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PixelFormat {
    A1,
    Indexed8,
    Rgb555,
    Rgb565,
    Argb1555,
    Argb4444,
    Bgr24,
    Xrgb8888,
    Argb8888,
    Rgba8888,
    Depth16Lockable,
    Depth32Lockable,
    Depth32FloatLockable,
    Stencil8Lockable,
    Depth16,
    Depth24Stencil8,
    Depth32,
}

impl PixelFormat {
    /// Bytes occupied by one standalone pixel. Use row_bytes for packed rows.
    pub const fn bytes_per_pixel(self) -> u32 {
        match self {
            Self::A1 | Self::Indexed8 | Self::Stencil8Lockable => 1,
            Self::Rgb555
            | Self::Rgb565
            | Self::Argb1555
            | Self::Argb4444
            | Self::Depth16
            | Self::Depth16Lockable => 2,
            Self::Bgr24 => 3,
            Self::Xrgb8888
            | Self::Argb8888
            | Self::Rgba8888
            | Self::Depth24Stencil8
            | Self::Depth32
            | Self::Depth32Lockable
            | Self::Depth32FloatLockable => 4,
        }
    }

    pub const fn row_bytes(self, width: u32) -> Option<u32> {
        if matches!(self, Self::A1) {
            Some(width.div_ceil(8))
        } else {
            width.checked_mul(self.bytes_per_pixel())
        }
    }

    pub const fn is_lockable_plane(self) -> bool {
        matches!(
            self,
            Self::Depth16Lockable
                | Self::Depth32Lockable
                | Self::Depth32FloatLockable
                | Self::Stencil8Lockable
        )
    }
    pub const fn is_depth(self) -> bool {
        self.is_lockable_plane()
            || matches!(self, Self::Depth16 | Self::Depth24Stencil8 | Self::Depth32)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    pub fn width(self) -> u32 {
        if self.right > self.left {
            self.right.abs_diff(self.left)
        } else {
            0
        }
    }

    pub fn height(self) -> u32 {
        if self.bottom > self.top {
            self.bottom.abs_diff(self.top)
        } else {
            0
        }
    }

    pub fn is_empty(self) -> bool {
        self.left >= self.right || self.top >= self.bottom
    }

    pub fn intersect(self, other: Self) -> Option<Self> {
        let intersection = Self {
            left: self.left.max(other.left),
            top: self.top.max(other.top),
            right: self.right.min(other.right),
            bottom: self.bottom.min(other.bottom),
        };
        (!intersection.is_empty()).then_some(intersection)
    }

    pub fn contains(self, other: Self) -> bool {
        !other.is_empty()
            && self.left <= other.left
            && self.top <= other.top
            && self.right >= other.right
            && self.bottom >= other.bottom
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct TextureDesc {
    pub width: u32,
    pub height: u32,
    pub format: PixelFormat,
}

impl TextureDesc {
    pub fn rect(self) -> Rect {
        Rect::new(0, 0, self.width as i32, self.height as i32)
    }

    pub fn pitch(self) -> Result<u32, GraphicsError> {
        self.format
            .row_bytes(self.width)
            .and_then(|row| row.checked_next_multiple_of(4))
            .ok_or(GraphicsError::InvalidPitch)
    }

    pub fn byte_len(self) -> Result<usize, GraphicsError> {
        usize::try_from(u64::from(self.pitch()?) * u64::from(self.height))
            .map_err(|_| GraphicsError::InvalidData)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PixelData {
    #[serde(with = "serde_bytes")]
    pub bytes: Vec<u8>,
    pub pitch: u32,
}

impl PixelData {
    pub fn zeroed(desc: TextureDesc) -> Result<Self, GraphicsError> {
        let len = desc.byte_len()?;
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(len)
            .map_err(|_| GraphicsError::OutOfMemory)?;
        bytes.resize(len, 0);
        Ok(Self {
            bytes,
            pitch: desc.pitch()?,
        })
    }

    pub fn validate(
        &self,
        width: u32,
        height: u32,
        format: PixelFormat,
    ) -> Result<(), GraphicsError> {
        let row = format.row_bytes(width).ok_or(GraphicsError::InvalidPitch)?;
        if self.pitch < row {
            return Err(GraphicsError::InvalidPitch);
        }
        let len = u64::from(height.saturating_sub(1)) * u64::from(self.pitch) + u64::from(row);
        if height == 0 || width == 0 || len > self.bytes.len() as u64 {
            return Err(GraphicsError::InvalidData);
        }
        Ok(())
    }

    pub(super) fn write_rect(&mut self, rect: Rect, format: PixelFormat, source: &Self) {
        self.copy_rect(
            source,
            format,
            Rect::new(0, 0, rect.width() as i32, rect.height() as i32),
            (rect.left as u32, rect.top as u32),
        );
    }

    pub(crate) fn copy_rect(
        &mut self,
        source: &Self,
        format: PixelFormat,
        rect: Rect,
        target: (u32, u32),
    ) {
        if format == PixelFormat::A1 {
            for y in 0..rect.height() {
                for x in 0..rect.width() {
                    self.set_bit(
                        target.0 + x,
                        target.1 + y,
                        source.bit(rect.left as u32 + x, rect.top as u32 + y),
                    );
                }
            }
            return;
        }
        let unit = format.bytes_per_pixel() as usize;
        let row_bytes = rect.width() as usize * unit;
        for y in 0..rect.height() as usize {
            let read = (rect.top as usize + y) * source.pitch as usize + rect.left as usize * unit;
            let write = (target.1 as usize + y) * self.pitch as usize + target.0 as usize * unit;
            self.bytes[write..write + row_bytes]
                .copy_from_slice(&source.bytes[read..read + row_bytes]);
        }
    }

    pub(crate) fn bit(&self, x: u32, y: u32) -> bool {
        let byte = y as usize * self.pitch as usize + (x / 8) as usize;
        self.bytes[byte] & (0x80 >> (x % 8)) != 0
    }

    pub(crate) fn set_bit(&mut self, x: u32, y: u32, value: bool) {
        let byte = y as usize * self.pitch as usize + (x / 8) as usize;
        let mask = 0x80 >> (x % 8);
        self.bytes[byte] = (self.bytes[byte] & !mask) | if value { mask } else { 0 };
    }
}
