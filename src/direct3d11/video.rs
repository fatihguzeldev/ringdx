use super::{Device, Error, ImmediateContext, Result, Texture2D, TextureStorage, TextureUsage};
use crate::graphics::{
    Image, PixelFormat, Renderer, TypedFormat, VideoFormat, VideoProcess, VideoSupport,
    VideoTransform,
};

impl Device {
    pub fn video_support(&self) -> VideoSupport {
        self.2.video
    }
}

#[derive(Clone)]
pub struct VideoView {
    pub(super) texture: Texture2D,
    // A swap-chain view must follow the rotating logical back buffer.
    fixed_image: Option<Image>,
    chroma: Option<Image>,
    output: bool,
}

impl Texture2D {
    pub fn video_view(&self, output: bool, mip: u32, layer: u32) -> Result<VideoView> {
        self.device.dxgi_device().check_live()?;
        let support = self.device.video_support();
        use crate::graphics::modern::TextureDimension;
        if self.sample_count() != 1
            || !matches!(self.desc().usage, TextureUsage::Default)
            || output && !self.desc().bind.contains(super::TextureBind::RENDER_TARGET)
            || !matches!(
                self.dimension(),
                TextureDimension::D2 | TextureDimension::D2Array
            )
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let (fixed_image, chroma) = match self.format() {
            PixelFormat::Argb8888 | PixelFormat::Abgr8888 if support.rgb => {
                let selected = self
                    .storage
                    .subresource(mip, layer)
                    .ok_or(Error::INVALID_ARGUMENT)?;
                (
                    (!matches!(self.storage, TextureStorage::BackBuffer(_)))
                        .then(|| selected.clone()),
                    None,
                )
            }
            PixelFormat::Video(format)
                if !output
                    && match format {
                        VideoFormat::Nv12 => support.nv12,
                        VideoFormat::P010 => support.p010,
                        _ => false,
                    } =>
            {
                let TextureStorage::Owned(allocation) = &self.storage else {
                    return Err(Error::INVALID_ARGUMENT);
                };
                let end = layer.checked_add(1).ok_or(Error::INVALID_ARGUMENT)?;
                let plane = |index, normalized| {
                    let image = &allocation
                        .video_plane_images(index, mip, layer..end)
                        .ok_or(Error::INVALID_ARGUMENT)?[0];
                    if format == VideoFormat::Nv12 {
                        image
                            .reinterpret_video(PixelFormat::Typed(normalized))
                            .map_err(|_| Error::INVALID_ARGUMENT)
                    } else {
                        Ok(image.clone())
                    }
                };
                (
                    Some(plane(0, TypedFormat::R8Unorm)?),
                    Some(plane(1, TypedFormat::Rg8Unorm)?),
                )
            }
            _ => return Err(Error::UNSUPPORTED),
        };
        Ok(VideoView {
            texture: self.clone(),
            fixed_image,
            chroma,
            output,
        })
    }
}

impl VideoView {
    fn image(&self) -> &Image {
        self.fixed_image
            .as_ref()
            .unwrap_or_else(|| self.texture.image())
    }
    pub fn extent(&self) -> [u32; 2] {
        [self.image().width(), self.image().height()]
    }
}

impl ImmediateContext {
    pub fn process_video(
        &self,
        renderer: &mut impl Renderer,
        input: &VideoView,
        output: &VideoView,
        transform: VideoTransform,
    ) -> Result<()> {
        if !output.output
            || input.output
            || !self.0.same_object(&input.texture.device)
            || !self.0.same_object(&output.texture.device)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let op = VideoProcess {
            luma_or_rgb: input.image().clone(),
            chroma: input.chroma.clone(),
            output: output.image().clone(),
            transform,
        };
        op.validate(self.0.video_support())
            .map_err(|e| self.0.render_error(e))?;
        self.check_submission(renderer)?;
        input.texture.check_keyed_access(false)?;
        output.texture.check_keyed_access(true)?;
        renderer
            .process_video(&op)
            .map_err(|e| self.0.render_error(e))
    }
}
