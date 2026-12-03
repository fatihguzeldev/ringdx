use super::{
    Allocation, Device, Error, Result, Rows, Texture2DDesc, TextureBind, TextureData,
    TextureUpdates, TextureUsage, allocate_image,
};
use crate::graphics::{
    Image, PixelFormat, Rect, VideoFormat, VideoView,
    modern::{SamplePattern, TextureDimension},
};
use std::ops::Range;

impl Device {
    pub(super) fn validate_video_texture(
        desc: Texture2DDesc,
        format: VideoFormat,
        dimension: TextureDimension,
        samples: u32,
        pattern: SamplePattern,
    ) -> Result<()> {
        let allowed = TextureBind::SHADER_RESOURCE
            | TextureBind::RENDER_TARGET
            | TextureBind::UNORDERED_ACCESS
            | TextureBind::DECODER;
        if !matches!(dimension, TextureDimension::D2 | TextureDimension::D2Array)
            || samples != 1
            || pattern != SamplePattern::Default
            || !format.extent_valid(desc.width, desc.height)
            || desc.mip_levels > 1 && !format.supports_mips()
            || !allowed.contains(desc.bind)
            || desc.bind.contains(TextureBind::RENDER_TARGET)
                && !format.supports_view(VideoView::RenderTarget)
            || desc.bind.contains(TextureBind::DECODER) && desc.usage != TextureUsage::Default
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(())
    }
}

impl Allocation {
    pub(super) fn video_texture_updates<'image, 'data>(
        &'image self,
        format: VideoFormat,
        mip: u32,
        layer: u32,
        region: Option<Rect>,
        data: TextureData<'data>,
    ) -> Result<TextureUpdates<'image, 'data>> {
        if mip >= self.desc.mip_levels || layer >= self.layers {
            return Err(Error::INVALID_ARGUMENT);
        }
        let bounds = Rect {
            left: 0,
            top: 0,
            right: (self.desc.width >> mip).max(1),
            bottom: (self.desc.height >> mip).max(1),
        };
        let region = region.unwrap_or(bounds);
        if region.left >= region.right || region.top >= region.bottom {
            return Ok([None, None]);
        }
        if region.right > bounds.right || region.bottom > bounds.bottom {
            return Err(Error::INVALID_ARGUMENT);
        }
        let width = region.right - region.left;
        let height = region.bottom - region.top;
        let needed = format
            .data_size(width, height, data.row_pitch)
            .ok_or(Error::INVALID_ARGUMENT)?;
        if data.bytes.len() < needed as usize {
            return Err(Error::INVALID_ARGUMENT);
        }
        let mut updates = [None, None];
        for (index, slot) in updates.iter_mut().enumerate().take(format.plane_count()) {
            let image = &self
                .video_plane_images(index, mip, layer..layer + 1)
                .unwrap()[0];
            let plane = format.plane(index).unwrap();
            let rect = plane.rectangle(region).ok_or(Error::INVALID_ARGUMENT)?;
            let source = format.plane_data(index, height, data.row_pitch).unwrap();
            let [w, h] = plane.extent(width, height);
            let rows = Rows::new(
                w,
                h,
                plane.format,
                TextureData {
                    bytes: &data.bytes[source.offset as usize..],
                    row_pitch: source.pitch,
                },
            )?;
            *slot = Some((image, rect, rows));
        }
        Ok(updates)
    }

    pub(in crate::direct3d11) fn video_view_format(
        &self,
        requested: PixelFormat,
        kind: VideoView,
    ) -> Result<(usize, PixelFormat)> {
        let PixelFormat::Video(video) = self.desc.format else {
            return Err(Error::INVALID_ARGUMENT);
        };
        video
            .plane_for_view(requested, kind)
            .ok_or(Error::INVALID_ARGUMENT)
    }

    pub(in crate::direct3d11) fn video_view_images(
        &self,
        plane: usize,
        format: PixelFormat,
        mips: Range<u32>,
        layers: Range<u32>,
    ) -> Result<std::rc::Rc<[Image]>> {
        let mut selected = Vec::new();
        selected
            .try_reserve_exact(mips.len() * layers.len())
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        for mip in mips {
            let images = self
                .video_plane_images(plane, mip, layers.clone())
                .ok_or(Error::INVALID_ARGUMENT)?;
            for image in images {
                selected.push(
                    image
                        .reinterpret_video(format)
                        .map_err(super::image_error)?,
                );
            }
        }
        Ok(selected.into())
    }

    pub(super) fn allocate_video_planes(
        &mut self,
        format: VideoFormat,
        initial: Option<&[TextureData<'_>]>,
    ) -> Result<()> {
        for index in 0..format.plane_count() {
            let plane = format.plane(index).unwrap();
            for mip in 0..self.desc.mip_levels {
                let width = (self.desc.width >> mip).max(1);
                let height = (self.desc.height >> mip).max(1);
                let [plane_width, plane_height] = plane.extent(width, height);
                for layer in 0..self.layers {
                    let data = initial
                        .map(|levels| {
                            let source = levels[(layer * self.desc.mip_levels + mip) as usize];
                            let needed = format
                                .data_size(width, height, source.row_pitch)
                                .ok_or(Error::INVALID_ARGUMENT)?;
                            if source.bytes.len() < needed as usize {
                                return Err(Error::INVALID_ARGUMENT);
                            }
                            let layout =
                                format.plane_data(index, height, source.row_pitch).unwrap();
                            Ok(TextureData {
                                bytes: &source.bytes[layout.offset as usize..],
                                row_pitch: layout.pitch,
                            })
                        })
                        .transpose()?;
                    let image = allocate_image(plane_width, plane_height, plane.format, data)?;
                    #[cfg(target_arch = "wasm32")]
                    image.mark_color_typeless();
                    self.levels.push(image);
                }
            }
        }
        Ok(())
    }

    pub(in crate::direct3d11) fn video_plane_images(
        &self,
        index: usize,
        mip: u32,
        layers: Range<u32>,
    ) -> Option<&[Image]> {
        let PixelFormat::Video(format) = self.desc.format else {
            return None;
        };
        format.plane(index)?;
        if mip >= self.desc.mip_levels || layers.is_empty() || layers.end > self.layers {
            return None;
        }
        let base = index * (self.desc.mip_levels * self.layers) as usize + self.mip_offset(mip);
        self.levels
            .get(base + layers.start as usize..base + layers.end as usize)
    }
}
