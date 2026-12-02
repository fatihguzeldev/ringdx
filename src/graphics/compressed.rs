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

use super::{Image, ImageError, PixelFormat, Rect, TypedFormat};

pub(crate) fn integer_copy_pair(a: PixelFormat, b: PixelFormat) -> bool {
    use CompressedFormat::*;
    use TypedFormat::*;
    let (blocks, pixels) = match (a, b) {
        (PixelFormat::Compressed(blocks), PixelFormat::Typed(pixels))
        | (PixelFormat::Typed(pixels), PixelFormat::Compressed(blocks)) => (blocks, pixels),
        _ => return false,
    };
    match blocks {
        Bc1Unorm | Bc1UnormSrgb | Bc4Unorm | Bc4Snorm => {
            matches!(pixels, Rgba16Uint | Rgba16Sint | Rg32Uint | Rg32Sint)
        }
        Bc2Unorm | Bc2UnormSrgb | Bc3Unorm | Bc3UnormSrgb | Bc5Unorm | Bc5Snorm | Bc6hUf16
        | Bc6hSf16 => {
            matches!(pixels, Rgba32Uint | Rgba32Sint)
        }
        _ => false,
    }
}

pub(crate) fn copy_rect_in_blocks(image: &Image, rect: Rect) -> Rect {
    let format = image.format();
    let block = format.block_extent();
    Rect {
        left: rect.left / block,
        right: rect.right.div_ceil(block),
        top: format.rows(rect.top),
        bottom: format.rows(rect.bottom),
    }
}

pub(crate) fn integer_copy_dest(
    source: &Image,
    region: Rect,
    dest: &Image,
    [x, y]: [u32; 2],
) -> Result<Rect, ImageError> {
    source.region_layout(region)?;
    let raw = copy_rect_in_blocks(source, region);
    let compressed_dest = matches!(dest.format(), PixelFormat::Compressed(_));
    let dimension = |raw: u32, origin: u32, size: u32| {
        let scale: u32 = if compressed_dest { 4 } else { 1 };
        let original_size = raw.checked_mul(scale).ok_or(ImageError::InvalidLayout)?;
        let edge = origin
            .checked_add(original_size)
            .ok_or(ImageError::InvalidLayout)?;
        let clipped = edge.min(size);
        if origin >= clipped || (clipped - origin).div_ceil(scale) != raw {
            return Err(ImageError::InvalidLayout);
        }
        Ok(clipped)
    };
    let target = Rect {
        left: x,
        right: dimension(raw.right - raw.left, x, dest.width())?,
        top: y,
        bottom: dimension(raw.bottom - raw.top, y, dest.height())?,
    };
    dest.region_layout(target)?;
    Ok(target)
}

pub(crate) fn whole_integer_copy_matches(source: &Image, dest: &Image) -> bool {
    let [from, to] = [source, dest].map(|image| copy_rect_in_blocks(image, image.bounds()));
    from == to
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_copies_validate_integer_compatibility_and_partial_edge_mips() {
        let compressed = PixelFormat::Compressed(CompressedFormat::Bc1Unorm);
        let integer = PixelFormat::Typed(TypedFormat::Rg32Uint);
        assert!(integer_copy_pair(compressed, integer));
        assert!(integer_copy_pair(integer, compressed));
        assert!(!integer_copy_pair(
            compressed,
            PixelFormat::Typed(TypedFormat::Rg32Float)
        ));
        assert!(!integer_copy_pair(
            compressed,
            PixelFormat::Typed(TypedFormat::Rgba32Uint)
        ));
        let blocks = Image::gpu_surface(6, 2, compressed).unwrap();
        let integers = Image::gpu_surface(2, 1, integer).unwrap();
        assert!(whole_integer_copy_matches(&integers, &blocks));
        assert_eq!(
            integer_copy_dest(&integers, integers.bounds(), &blocks, [0, 0]).unwrap(),
            blocks.bounds()
        );
        let from = Rect {
            left: 4,
            right: 6,
            top: 0,
            bottom: 2,
        };
        let to = Rect {
            left: 1,
            right: 2,
            top: 0,
            bottom: 1,
        };
        assert_eq!(
            integer_copy_dest(&blocks, from, &integers, [1, 0]).unwrap(),
            to
        );
        assert_eq!(
            integer_copy_dest(&integers, to, &blocks, [4, 0]).unwrap(),
            from
        );
        assert!(integer_copy_dest(&integers, to, &blocks, [1, 0]).is_err());
        assert!(integer_copy_dest(&integers, integers.bounds(), &blocks, [4, 0]).is_err());
        assert!(integer_copy_dest(&blocks, from, &integers, [2, 0]).is_err());
    }

    #[test]
    fn block_decoder_validates_as_webgpu_compute() {
        let code = concat!(
            include_str!("../webgpu/blocks/decode.wgsl"),
            include_str!("../webgpu/blocks/bc6h.wgsl"),
        );
        let module = naga::front::wgsl::parse_str(code)
            .unwrap_or_else(|error| panic!("{}", error.emit_to_string(code)));
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::SHADER_FLOAT16_IN_FLOAT32,
        )
        .validate(&module)
        .unwrap();
    }
}
