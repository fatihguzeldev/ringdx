//! An ordered, unprotected single-stream video operation. Images retain their
//! native allocation and pitch. A processor never turns these into CPU samples.
use super::{Image, PixelFormat, Rect, RenderError, TypedFormat as T};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VideoSupport {
    pub rgb: bool,
    pub nv12: bool,
    pub p010: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum VideoField {
    #[default]
    Progressive,
    Top,
    Bottom,
}

#[derive(Clone, Copy, Debug)]
pub struct VideoTransform {
    pub source: Rect,
    pub destination: Rect,
    pub field: VideoField,
    pub bt709: bool,
    pub limited: bool,
    pub alpha: f32,
    pub background: [f32; 4],
    pub frame: u64,
}

#[derive(Clone)]
pub struct VideoProcess {
    pub luma_or_rgb: Image,
    pub chroma: Option<Image>,
    pub output: Image,
    pub transform: VideoTransform,
}

impl VideoProcess {
    pub fn validate(&self, support: VideoSupport) -> Result<(), RenderError> {
        let t = self.transform;
        let luma = &self.luma_or_rgb;
        let output = &self.output;
        if [Some(luma), self.chroma.as_ref(), Some(output)]
            .into_iter()
            .flatten()
            .any(|image| image.leased() || image.is_offered())
        {
            return Err(RenderError::InvalidCall);
        }
        let valid = |image: &Image, rect: Rect| {
            image.sample_count() == 1
                && rect.right > rect.left
                && rect.bottom > rect.top
                && rect.right <= image.width()
                && rect.bottom <= image.height()
        };
        let rgb = |format| matches!(format, PixelFormat::Argb8888 | PixelFormat::Abgr8888);
        if !valid(luma, t.source)
            || !valid(output, t.destination)
            || luma.id() == output.id()
            || !(0.0..=1.0).contains(&t.alpha)
            || !t.background.into_iter().all(f32::is_finite)
            || t.field != VideoField::Progressive && (t.source.top | t.source.bottom) & 1 != 0
        {
            return Err(RenderError::InvalidCall);
        }
        let supported = if let Some(c) = &self.chroma {
            if c.id() == output.id()
                || c.sample_count() != 1
                || c.width().checked_mul(2) != Some(luma.width())
                || c.height().checked_mul(2) != Some(luma.height())
            {
                return Err(RenderError::InvalidCall);
            }
            match (luma.format(), c.format()) {
                (PixelFormat::Typed(T::R8Unorm), PixelFormat::Typed(T::Rg8Unorm)) => support.nv12,
                (PixelFormat::Typed(T::R16Uint), PixelFormat::Typed(T::Rg16Uint)) => support.p010,
                _ => false,
            }
        } else {
            rgb(luma.format()) && support.rgb
        };
        if !rgb(output.format()) || !supported {
            return Err(RenderError::Unsupported);
        }
        Ok(())
    }
}

/// Plane layout returned by the whole-access-unit codec worker. The supplied
/// bytes remain observable in their original layout by the host. Only the
/// private sampled copy interleaves planar U and V.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ChromaLayout {
    I420,
    Nv12,
}

impl ChromaLayout {
    fn split(
        [width, height]: [u32; 2],
        pitch: u32,
        len: usize,
    ) -> Result<usize, super::ImageError> {
        use super::ImageError;
        let size = (pitch as usize)
            .checked_mul(height as usize)
            .ok_or(ImageError::InvalidLayout)?;
        if width == 0
            || height == 0
            || (width | height | pitch) & 1 != 0
            || pitch < width
            || size.checked_add(size / 2) != Some(len)
        {
            return Err(ImageError::InvalidLayout);
        }
        Ok(size)
    }

    fn chroma(self, bytes: &[u8]) -> Result<Vec<u8>, super::ImageError> {
        let mut uv = Vec::new();
        uv.try_reserve_exact(bytes.len())
            .map_err(|_| super::ImageError::OutOfMemory)?;
        match self {
            Self::Nv12 => uv.extend_from_slice(bytes),
            Self::I420 => {
                let (u, v) = bytes.split_at(bytes.len() / 2);
                for (&a, &b) in u.iter().zip(v) {
                    uv.extend_from_slice(&[a, b]);
                }
            }
        }
        Ok(uv)
    }

    /// Interleave the chroma of a private decoder copy for a D3D11 NV12
    /// texture upload. Keep the luma and original row stride unchanged.
    pub fn convert_to_nv12(
        self,
        extent: [u32; 2],
        pitch: u32,
        data: &mut [u8],
    ) -> Result<(), super::ImageError> {
        let size = Self::split(extent, pitch, data.len())?;
        if self == Self::I420 {
            let uv = self.chroma(&data[size..])?;
            data[size..].copy_from_slice(&uv);
        }
        Ok(())
    }
}

impl VideoProcess {
    pub fn import_420(
        [width, height]: [u32; 2],
        pitch: u32,
        layout: ChromaLayout,
        mut data: Vec<u8>,
        output: Image,
        transform: VideoTransform,
    ) -> Result<Self, super::ImageError> {
        let size = ChromaLayout::split([width, height], pitch, data.len())?;
        let chroma = layout.chroma(&data[size..])?;
        data.truncate(size);
        Ok(Self {
            luma_or_rgb: Image::from_bytes(
                width,
                height,
                PixelFormat::Typed(T::R8Unorm),
                pitch,
                data,
            )?,
            chroma: Some(Image::from_bytes(
                width / 2,
                height / 2,
                PixelFormat::Typed(T::Rg8Unorm),
                pitch,
                chroma,
            )?),
            output,
            transform,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn codec_import_preserves_pitch_and_never_consumes_a_truncated_chroma_plane() {
        let output = Image::new(2, 2, PixelFormat::Argb8888).unwrap();
        let create = |layout, data| {
            VideoProcess::import_420(
                [2, 2],
                4,
                layout,
                data,
                output.clone(),
                VideoTransform {
                    source: output.bounds(),
                    destination: output.bounds(),
                    field: VideoField::Progressive,
                    bt709: false,
                    limited: true,
                    alpha: 1.,
                    background: [0.; 4],
                    frame: 77,
                },
            )
        };
        assert!(create(ChromaLayout::Nv12, vec![0; 11]).is_err());
        for (layout, uv) in [
            (ChromaLayout::I420, [31, 0, 51, 0]),
            (ChromaLayout::Nv12, [31, 51, 0, 0]),
        ] {
            let mut data = vec![1, 2, 0, 0, 3, 4, 0, 0];
            data.extend(uv);
            let op = create(layout, data.clone()).unwrap();
            let old = data.clone();
            assert!(layout.convert_to_nv12([2, 2], 4, &mut data[..11]).is_err());
            assert_eq!(data, old);
            layout.convert_to_nv12([2, 2], 4, &mut data).unwrap();
            assert_eq!(&data[..8], &old[..8]);
            assert_eq!(&data[8..], &[31, 51, 0, 0]);
            assert_eq!(op.luma_or_rgb.pitch(), 4);
            let c = op.chroma.unwrap();
            assert_eq!(c.pitch(), 4);
            c.try_read(|p| assert_eq!(p, [31, 51, 0, 0])).unwrap();
        }
    }
}
