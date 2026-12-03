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
        &self,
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
        if let Some(level) = self.feature_level() {
            use crate::direct3d11::queries::{
                FORMAT_CPU_LOCKABLE, FORMAT_MIP, FORMAT_RENDER_TARGET, FORMAT_SHADER_LOAD,
                FORMAT_TEXTURE2D, FORMAT_TYPED_UAV,
            };

            let mut required = FORMAT_TEXTURE2D;
            if matches!(desc.usage, TextureUsage::Staging(_)) {
                required |= FORMAT_CPU_LOCKABLE;
            }
            if desc.mip_levels > 1 {
                required |= FORMAT_MIP;
            }
            for (bind, role) in [
                (TextureBind::SHADER_RESOURCE, FORMAT_SHADER_LOAD),
                (TextureBind::RENDER_TARGET, FORMAT_RENDER_TARGET),
                (TextureBind::UNORDERED_ACCESS, FORMAT_TYPED_UAV),
            ] {
                if desc.bind.contains(bind) {
                    required |= role;
                }
            }
            if self.2.formats.supports(Some(level), format as u32) & required != required {
                return Err(Error::UNSUPPORTED);
            }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        direct3d11::{
            CpuAccess, FeatureLevel, MapMode, SharedResourceAccess, SharedTextures,
            creation::Profile, queries::FormatSupport,
        },
        dxgi::{AdapterDesc, Factory},
        graphics::{
            Clear, DeviceLoss, Draw, RenderError, Renderer, TypedFormat, modern::TextureSupport,
        },
    };
    use std::{
        future::Future,
        pin::pin,
        task::{Context, Poll, Waker},
    };

    #[derive(Default)]
    struct Backend(DeviceLoss);

    impl Renderer for Backend {
        fn device_loss(&self) -> Option<DeviceLoss> {
            Some(self.0.clone())
        }
        fn modern_texture_support(&self, format: PixelFormat) -> TextureSupport {
            if format != PixelFormat::Video(VideoFormat::Nv12) {
                return TextureSupport::default();
            }
            TextureSupport {
                texture_2d: true,
                shader_load: true,
                typed_uav_store: true,
                cpu_lockable: true,
                ..Default::default()
            }
        }
        fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
        fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
        fn submit_pending(&mut self) -> std::result::Result<(), RenderError> {
            Ok(())
        }
    }

    fn ready<T>(future: impl Future<Output = T>) -> T {
        let mut task = Context::from_waker(Waker::noop());
        match pin!(future).poll(&mut task) {
            Poll::Ready(value) => value,
            Poll::Pending => panic!("CPU-backed fixture unexpectedly blocked"),
        }
    }

    #[test]
    fn video_textures_require_the_requested_profile_roles() {
        let backend = Backend::default();
        let factory = Factory::new(vec![AdapterDesc::new(1)]).unwrap();
        let adapter = factory.enum_adapter(0).unwrap();
        let formats = FormatSupport::for_renderer(&backend);
        let desc = Texture2DDesc {
            width: 2,
            height: 2,
            mip_levels: 1,
            format: PixelFormat::Video(VideoFormat::Nv12),
            bind: TextureBind::UNORDERED_ACCESS,
            usage: TextureUsage::Default,
        };
        for level in [FeatureLevel::Level10_1, FeatureLevel::Level11_0] {
            let profile = Profile::for_renderer(&backend, formats, Some(level));
            let device = Device::with_profile(adapter.clone(), &backend, profile);
            assert_eq!(
                device.create_texture_2d(desc, None).err(),
                (level == FeatureLevel::Level10_1).then_some(Error::UNSUPPORTED),
            );
            for bind in [TextureBind::SHADER_RESOURCE, TextureBind::DECODER] {
                device
                    .create_texture_2d(Texture2DDesc { bind, ..desc }, None)
                    .unwrap();
            }
            let staging = Texture2DDesc {
                bind: TextureBind(0),
                usage: TextureUsage::Staging(CpuAccess::Read),
                ..desc
            };
            device.create_texture_2d(staging, None).unwrap();
            let unsupported_staging = Texture2DDesc {
                format: PixelFormat::Video(VideoFormat::P010),
                ..staging
            };
            assert_eq!(
                device.create_texture_2d(unsupported_staging, None).err(),
                Some(Error::UNSUPPORTED),
            );
            assert_eq!(
                device
                    .create_texture_2d(Texture2DDesc { width: 1, ..desc }, None)
                    .err(),
                Some(Error::INVALID_ARGUMENT),
            );
            assert_eq!(
                device
                    .create_texture_2d(
                        Texture2DDesc {
                            bind: TextureBind::RENDER_TARGET,
                            ..desc
                        },
                        None,
                    )
                    .err(),
                Some(Error::UNSUPPORTED),
            );
        }
    }

    #[test]
    fn video_formats_use_the_declared_dxgi_row_and_slice_layout() {
        for (format, pitch, length) in [
            (VideoFormat::Ayuv, 32, 128),
            (VideoFormat::Y410, 32, 128),
            (VideoFormat::Y416, 64, 256),
            (VideoFormat::Nv12, 8, 48),
            (VideoFormat::P010, 16, 96),
            (VideoFormat::P016, 16, 96),
            (VideoFormat::Yuy2, 16, 64),
            (VideoFormat::Y210, 32, 128),
            (VideoFormat::Y216, 32, 128),
            (VideoFormat::Nv11, 8, 64),
        ] {
            assert_eq!(VideoFormat::from_dxgi(format as u32), Some(format));
            assert_eq!(format.row_pitch(8), Some(pitch));
            assert_eq!(format.data_size(8, 4, pitch), Some(length));
            assert_eq!(format.data_size(8, 4, pitch - 1), None);
        }
        let packed = VideoFormat::Yuy2
            .plane_for_view(
                PixelFormat::PackedRgb(crate::graphics::PackedRgbFormat::R8G8B8G8Unorm),
                VideoView::Sampled,
            )
            .unwrap();
        let img = Image::new(4, 4, PixelFormat::Typed(TypedFormat::Rgba8Uint)).unwrap();
        let alias = img.reinterpret_video(packed.1).unwrap();
        assert_eq!(alias.id(), img.id());
        assert_eq!(
            (alias.width(), alias.height(), alias.pitch()),
            (8, 4, img.pitch())
        );
    }

    #[test]
    fn nt_shared_nv11_array_copies_and_maps_both_planes_in_guest_layout() {
        let mut backend = Backend::default();
        let factory = Factory::new(vec![AdapterDesc::new(1)]).unwrap();
        let adapter = factory.enum_adapter(0).unwrap();
        let creator = Device::new(adapter.clone(), &backend);
        let consumer = Device::new(adapter, &backend);
        let desc = Texture2DDesc {
            width: 8,
            height: 4,
            mip_levels: 1,
            format: PixelFormat::Video(VideoFormat::Nv11),
            bind: TextureBind::SHADER_RESOURCE,
            usage: TextureUsage::Default,
        };
        let initial = [0; 64];
        let mut texture = creator
            .create_texture_2d_array(
                desc,
                2,
                Some(
                    &[TextureData {
                        bytes: &initial,
                        row_pitch: 8,
                    }; 2],
                ),
            )
            .unwrap();
        let shares = SharedTextures::default();
        shares.enable_nt_sharing(&mut texture).unwrap();
        let handle = shares
            .create_resource_handle(&texture, SharedResourceAccess::READ_WRITE, None)
            .unwrap();
        let alias = shares
            .open_resource_handle(&consumer, handle.token())
            .unwrap();
        assert_eq!(alias.desc(), desc);
        let owner = texture.keyed_mutex().unwrap();
        owner.try_acquire(0).unwrap();
        let pattern = std::array::from_fn::<_, 64, _>(|index| (index + 10) as u8);
        creator
            .immediate_context()
            .update_texture_2d_at_layer(
                &mut backend,
                &texture,
                0,
                1,
                None,
                TextureData {
                    bytes: &pattern,
                    row_pitch: 8,
                },
            )
            .unwrap();
        owner.release(&mut backend, 1).unwrap();
        alias.keyed_mutex().unwrap().try_acquire(1).unwrap();
        let context = consumer.immediate_context();
        let stage = consumer
            .create_texture_2d(
                Texture2DDesc {
                    bind: TextureBind(0),
                    usage: TextureUsage::Staging(CpuAccess::Read),
                    ..desc
                },
                None,
            )
            .unwrap();
        context
            .copy_texture_region_at_layer(
                &mut backend,
                (&stage, 0, 0, [0, 0]),
                (&alias, 0, 1, None),
            )
            .unwrap();
        let mapping =
            ready(context.map_texture_2d(&mut backend, &stage, 0, 0, MapMode::Read)).unwrap();
        let bytes = mapping.bytes().unwrap();
        assert_eq!(mapping.row_pitch(), 8);
        assert_eq!(&bytes[..48], &pattern[..48]);
        assert_eq!(&bytes[48..], &[0; 16]);
    }
}
