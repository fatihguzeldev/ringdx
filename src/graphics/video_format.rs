use super::{PackedRgbFormat, PixelFormat, Rect, TypedFormat as T};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum VideoFormat {
    Ayuv = 100,
    Y410 = 101,
    Y416 = 102,
    Nv12 = 103,
    P010 = 104,
    P016 = 105,
    Yuy2 = 107,
    Y210 = 108,
    Y216 = 109,
    Nv11 = 110,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum VideoView {
    Sampled,
    RenderTarget,
    UnorderedAccess,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VideoPlane {
    pub format: PixelFormat,
    pub horizontal_divisor: u32,
    pub vertical_divisor: u32,
}

impl VideoPlane {
    pub fn extent(self, width: u32, height: u32) -> [u32; 2] {
        [
            width / self.horizontal_divisor,
            height / self.vertical_divisor,
        ]
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn normalized(self) -> PixelFormat {
        let format = match self.format {
            PixelFormat::Typed(T::R8Uint) => T::R8Unorm,
            PixelFormat::Typed(T::Rg8Uint) => T::Rg8Unorm,
            PixelFormat::Typed(T::R16Uint) => T::R16Unorm,
            PixelFormat::Typed(T::Rg16Uint) => T::Rg16Unorm,
            PixelFormat::Typed(T::Rgba8Uint) => T::Rgba8Unorm,
            PixelFormat::Typed(T::Rgba16Uint) => T::Rgba16Unorm,
            PixelFormat::Typed(T::R32Uint) => T::Rgb10A2Unorm,
            _ => unreachable!("VideoFormat only constructs unsigned video planes"),
        };
        PixelFormat::Typed(format)
    }

    pub(crate) fn rectangle(self, rect: Rect) -> Option<Rect> {
        let x = self.horizontal_divisor;
        let y = self.vertical_divisor;
        (rect.left.is_multiple_of(x)
            && rect.right.is_multiple_of(x)
            && rect.top.is_multiple_of(y)
            && rect.bottom.is_multiple_of(y))
        .then_some(Rect {
            left: rect.left / x,
            top: rect.top / y,
            right: rect.right / x,
            bottom: rect.bottom / y,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PlaneData {
    pub offset: u32,
    pub pitch: u32,
}

impl VideoFormat {
    pub const ALL: [Self; 10] = [
        Self::Ayuv,
        Self::Y410,
        Self::Y416,
        Self::Nv12,
        Self::P010,
        Self::P016,
        Self::Yuy2,
        Self::Y210,
        Self::Y216,
        Self::Nv11,
    ];

    pub fn from_dxgi(raw: u32) -> Option<Self> {
        Self::ALL.into_iter().find(|format| *format as u32 == raw)
    }

    pub fn plane_count(self) -> usize {
        if matches!(self, Self::Nv12 | Self::P010 | Self::P016 | Self::Nv11) {
            2
        } else {
            1
        }
    }

    pub fn plane(self, index: usize) -> Option<VideoPlane> {
        let (format, horizontal_divisor, vertical_divisor) = match (self, index) {
            (Self::Ayuv, 0) => (T::Rgba8Uint, 1, 1),
            (Self::Y410, 0) => (T::R32Uint, 1, 1),
            (Self::Y416, 0) => (T::Rgba16Uint, 1, 1),
            (Self::Yuy2, 0) => (T::Rgba8Uint, 2, 1),
            (Self::Y210 | Self::Y216, 0) => (T::Rgba16Uint, 2, 1),
            (Self::Nv12 | Self::Nv11, 0) => (T::R8Uint, 1, 1),
            (Self::Nv12, 1) => (T::Rg8Uint, 2, 2),
            (Self::Nv11, 1) => (T::Rg8Uint, 4, 1),
            (Self::P010 | Self::P016, 0) => (T::R16Uint, 1, 1),
            (Self::P010 | Self::P016, 1) => (T::Rg16Uint, 2, 2),
            _ => return None,
        };
        Some(VideoPlane {
            format: PixelFormat::Typed(format),
            horizontal_divisor,
            vertical_divisor,
        })
    }

    pub fn extent_valid(self, width: u32, height: u32) -> bool {
        width != 0
            && height != 0
            && (0..self.plane_count()).all(|index| {
                let plane = self.plane(index).unwrap();
                width.is_multiple_of(plane.horizontal_divisor)
                    && height.is_multiple_of(plane.vertical_divisor)
            })
    }

    pub fn supports_view(self, kind: VideoView) -> bool {
        kind != VideoView::RenderTarget || self == Self::Ayuv || self.plane_count() == 2
    }

    pub fn supports_mips(self) -> bool {
        matches!(self, Self::Ayuv | Self::Y416)
    }

    pub fn plane_for_view(
        self,
        view: PixelFormat,
        kind: VideoView,
    ) -> Option<(usize, PixelFormat)> {
        if !self.supports_view(kind) {
            return None;
        }
        let view = match view {
            PixelFormat::Abgr8888 => PixelFormat::Typed(T::Rgba8Unorm),
            PixelFormat::R8Unorm => PixelFormat::Typed(T::R8Unorm),
            PixelFormat::Rg8Unorm => PixelFormat::Typed(T::Rg8Unorm),
            other => other,
        };
        let plane = match (self, view) {
            (Self::Ayuv | Self::Yuy2, PixelFormat::Typed(T::Rgba8Unorm | T::Rgba8Uint))
            | (Self::Y410, PixelFormat::Typed(T::Rgb10A2Unorm | T::Rgb10A2Uint))
            | (
                Self::Y416 | Self::Y210 | Self::Y216,
                PixelFormat::Typed(T::Rgba16Unorm | T::Rgba16Uint),
            )
            | (Self::Nv12 | Self::Nv11, PixelFormat::Typed(T::R8Unorm | T::R8Uint))
            | (Self::P010 | Self::P016, PixelFormat::Typed(T::R16Unorm | T::R16Uint)) => 0,
            (Self::Nv12 | Self::Nv11, PixelFormat::Typed(T::Rg8Unorm | T::Rg8Uint))
            | (Self::P010 | Self::P016, PixelFormat::Typed(T::Rg16Unorm | T::Rg16Uint)) => 1,
            (Self::Ayuv | Self::Y410 | Self::Yuy2, PixelFormat::Typed(T::R32Uint))
                if kind == VideoView::UnorderedAccess =>
            {
                0
            }
            (Self::P010 | Self::P016, PixelFormat::Typed(T::R32Uint))
                if kind == VideoView::UnorderedAccess =>
            {
                1
            }
            (Self::Yuy2, PixelFormat::PackedRgb(PackedRgbFormat::R8G8B8G8Unorm))
                if kind == VideoView::Sampled =>
            {
                0
            }
            _ => return None,
        };
        Some((plane, view))
    }

    pub(crate) fn row_pitch(self, width: u32) -> Option<u32> {
        let plane = self.plane(0)?;
        plane.format.row_bytes(width / plane.horizontal_divisor)
    }

    pub(crate) fn plane_data(self, index: usize, height: u32, pitch: u32) -> Option<PlaneData> {
        self.plane(index)?;
        if index == 0 {
            Some(PlaneData { offset: 0, pitch })
        } else {
            Some(PlaneData {
                offset: pitch.checked_mul(height)?,
                pitch: if self == Self::Nv11 { pitch / 2 } else { pitch },
            })
        }
    }

    pub(crate) fn data_size(self, width: u32, height: u32, pitch: u32) -> Option<u32> {
        let min_pitch = self.row_pitch(width)?;
        if !self.extent_valid(width, height) || pitch < min_pitch {
            return None;
        }
        if self == Self::Nv11 {
            if !pitch.is_multiple_of(2) {
                return None;
            }
            pitch.checked_mul(height)?.checked_mul(2)
        } else if self.plane_count() == 2 {
            pitch.checked_mul(height.checked_add(height / 2)?)
        } else {
            pitch.checked_mul(height - 1)?.checked_add(min_pitch)
        }
    }
}
