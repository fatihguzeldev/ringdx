#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum CompressedFormat {
    Bc1Unorm = 71,
    Bc1UnormSrgb = 72,
    Bc2Unorm = 74,
    Bc2UnormSrgb = 75,
    Bc3Unorm = 77,
    Bc3UnormSrgb = 78,
    Bc4Unorm = 80,
    Bc4Snorm = 81,
    Bc5Unorm = 83,
    Bc5Snorm = 84,
    Bc6hUf16 = 95,
    Bc6hSf16 = 96,
    Bc7Unorm = 98,
    Bc7UnormSrgb = 99,
}

impl CompressedFormat {
    pub const fn block_bytes(self) -> u32 {
        match self {
            Self::Bc1Unorm | Self::Bc1UnormSrgb | Self::Bc4Unorm | Self::Bc4Snorm => 8,
            _ => 16,
        }
    }

    pub const fn lacks_alpha(self) -> bool {
        matches!(
            self,
            Self::Bc4Unorm
                | Self::Bc4Snorm
                | Self::Bc5Unorm
                | Self::Bc5Snorm
                | Self::Bc6hUf16
                | Self::Bc6hSf16
        )
    }

    pub const fn is_srgb(self) -> bool {
        matches!(
            self,
            Self::Bc1UnormSrgb | Self::Bc2UnormSrgb | Self::Bc3UnormSrgb | Self::Bc7UnormSrgb
        )
    }
}
