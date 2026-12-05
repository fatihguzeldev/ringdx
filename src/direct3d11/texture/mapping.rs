use super::depth::reorder_depth_bytes;
use super::{
    Device, Error, ImmediateContext, Result, Texture2D, Texture3D, TextureUsage, image_error,
};
use crate::{
    direct3d11::MapMode,
    graphics::{Image, ImageMapping, PixelFormat, RenderError, Renderer, VideoFormat},
};

pub struct TextureMapping {
    device: Device,
    native: TextureMappingStorage,
    mode: MapMode,
    row_pitch: u32,
    format: PixelFormat,
}

enum TextureMappingStorage {
    Direct(ImageMapping),
    Video {
        planes: Vec<VideoPlaneMapping>,
        bytes: Vec<u8>,
    },
}

struct VideoPlaneMapping {
    image: ImageMapping,
    offset: usize,
    pitch: usize,
    image_pitch: usize,
    row_bytes: usize,
    rows: usize,
}

pub struct VolumeMapping {
    device: Device,
    planes: Vec<ImageMapping>,
    bytes: Vec<u8>,
    mode: MapMode,
    row_pitch: u32,
    slice_pitch: u32,
}

impl VolumeMapping {
    pub fn row_pitch(&self) -> u32 {
        self.row_pitch
    }

    pub fn slice_pitch(&self) -> u32 {
        self.slice_pitch
    }

    pub fn bytes(&self) -> Option<&[u8]> {
        matches!(self.mode, MapMode::Read | MapMode::ReadWrite).then_some(self.bytes.as_slice())
    }

    pub fn bytes_mut(&mut self) -> Option<&mut [u8]> {
        (self.mode != MapMode::Read).then_some(self.bytes.as_mut_slice())
    }

    pub fn unmap(self) -> Result<()> {
        self.device.dxgi_device().check_live()?;
        if self.mode != MapMode::Read {
            publish_volume_map(self.planes, &self.bytes, self.slice_pitch)?;
        }
        Ok(())
    }
}

pub(in crate::direct3d11) struct DeferredVolumeMapping {
    texture: Texture3D,
    pub(in crate::direct3d11) bytes: Vec<u8>,
    pub(in crate::direct3d11) pitches: [u32; 2],
}

impl DeferredVolumeMapping {
    pub(in crate::direct3d11) fn new(
        device: &Device,
        texture: &Texture3D,
        mip: u32,
        mode: MapMode,
    ) -> Result<Self> {
        device.dxgi_device().check_live()?;
        if !device.same_object(&texture.0)
            || texture.desc().usage != TextureUsage::Dynamic
            || mip != 0
            || mode != MapMode::WriteDiscard
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let (pitches, length) = volume_layout(texture.mip_images(0)?)?;
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(length)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        bytes.resize(length, 0);
        Ok(Self {
            texture: texture.clone(),
            bytes,
            pitches,
        })
    }

    pub(in crate::direct3d11) fn texture(&self) -> &Texture3D {
        &self.texture
    }

    pub(in crate::direct3d11) fn execute(
        &self,
        context: &ImmediateContext,
        renderer: &mut impl Renderer,
    ) -> Result<()> {
        context.0.dxgi_device().check_renderer(renderer)?;
        let images = self.texture.mip_images(0)?;
        if images.iter().any(Image::leased) {
            return Err(Error::INVALID_CALL);
        }
        context.flush(renderer)?;
        publish_volume_map(
            lock_volume_planes(images, true)?,
            &self.bytes,
            self.pitches[1],
        )?;
        context.context_state().texture_mapped(&images[0]);
        Ok(())
    }
}

fn volume_layout(images: &[Image]) -> Result<([u32; 2], usize)> {
    let first = &images[0];
    let row = first.pitch();
    let slice = row
        .checked_mul(first.format().rows(first.height()))
        .ok_or(Error::OUT_OF_MEMORY)?;
    let length = (slice as usize)
        .checked_mul(images.len())
        .ok_or(Error::OUT_OF_MEMORY)?;
    Ok(([row, slice], length))
}

fn lock_volume_planes(images: &[Image], discard: bool) -> Result<Vec<ImageMapping>> {
    let mut planes = Vec::new();
    planes
        .try_reserve_exact(images.len())
        .map_err(|_| Error::OUT_OF_MEMORY)?;
    for image in images {
        planes.push(
            image
                .lock_region(image.bounds(), discard)
                .map_err(image_error)?,
        );
    }
    Ok(planes)
}

fn publish_volume_map(planes: Vec<ImageMapping>, bytes: &[u8], slice_pitch: u32) -> Result<()> {
    for (mut plane, bytes) in planes
        .into_iter()
        .zip(bytes.chunks_exact(slice_pitch as usize))
    {
        plane.bytes_mut().copy_from_slice(bytes);
        plane.commit().map_err(image_error)?;
    }
    Ok(())
}

impl TextureMapping {
    pub fn row_pitch(&self) -> u32 {
        self.row_pitch
    }

    pub fn bytes(&self) -> Option<&[u8]> {
        matches!(self.mode, MapMode::Read | MapMode::ReadWrite).then(|| match &self.native {
            TextureMappingStorage::Direct(mapping) => mapping.bytes(),
            TextureMappingStorage::Video { bytes, .. } => bytes.as_slice(),
        })
    }

    pub fn bytes_mut(&mut self) -> Option<&mut [u8]> {
        (self.mode != MapMode::Read).then(|| match &mut self.native {
            TextureMappingStorage::Direct(mapping) => mapping.bytes_mut(),
            TextureMappingStorage::Video { bytes, .. } => bytes.as_mut_slice(),
        })
    }

    pub fn unmap(self) -> Result<()> {
        self.device.dxgi_device().check_live()?;
        if self.mode == MapMode::Read {
            return Ok(());
        }
        match self.native {
            TextureMappingStorage::Direct(mut mapping) => {
                reorder_depth_bytes(self.format, mapping.bytes_mut(), true);
                mapping.commit().map_err(image_error)
            }
            TextureMappingStorage::Video { planes, bytes } => {
                for mut plane in planes {
                    let output = plane.image.bytes_mut();
                    for row in 0..plane.rows {
                        let from = plane.offset + row * plane.pitch;
                        let to = row * plane.image_pitch;
                        output[to..to + plane.row_bytes]
                            .copy_from_slice(&bytes[from..from + plane.row_bytes]);
                    }
                    plane.image.commit().map_err(image_error)?;
                }
                Ok(())
            }
        }
    }
}

impl ImmediateContext {
    async fn synchronize_map_images<'a>(
        &self,
        renderer: &mut impl Renderer,
        images: impl Iterator<Item = &'a Image>,
        do_not_wait: bool,
    ) -> Result<()> {
        let mut pending = false;
        for image in images.filter(|image| !image.cpu_is_current()) {
            if do_not_wait {
                match renderer.try_synchronize_image(image) {
                    Err(RenderError::WouldBlock) => pending = true,
                    result => result.map_err(|error| self.0.render_error(error))?,
                }
            } else {
                renderer
                    .synchronize_image(image)
                    .await
                    .map_err(|error| self.0.render_error(error))?;
                self.0.dxgi_device().check_live()?;
            }
        }
        if pending {
            Err(Error::WAS_STILL_DRAWING)
        } else {
            Ok(())
        }
    }

    pub async fn map_texture_3d(
        &self,
        renderer: &mut impl Renderer,
        texture: &Texture3D,
        mip: u32,
        mode: MapMode,
    ) -> Result<VolumeMapping> {
        self.map_texture_3d_with_flags(renderer, texture, mip, mode, false)
            .await
    }

    pub(in crate::direct3d11) async fn map_texture_3d_with_flags(
        &self,
        renderer: &mut impl Renderer,
        texture: &Texture3D,
        mip: u32,
        mode: MapMode,
        do_not_wait: bool,
    ) -> Result<VolumeMapping> {
        self.0.dxgi_device().check_renderer(renderer)?;
        let allowed = match texture.desc().usage {
            TextureUsage::Dynamic => mode == MapMode::WriteDiscard,
            TextureUsage::Staging(access) => access.permits(mode),
            TextureUsage::Default => texture
                .1
                .default_cpu_access
                .is_some_and(|access| access.permits(mode)),
            _ => false,
        };
        if !allowed || !self.0.same_object(&texture.0) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let images = texture.mip_images(mip)?;
        if images.iter().any(|image| image.leased()) {
            return Err(Error::INVALID_CALL);
        }
        let discard = mode == MapMode::WriteDiscard;
        if discard {
            self.flush(renderer)?;
        } else {
            self.synchronize_map_images(renderer, images.iter(), do_not_wait)
                .await?;
        }
        let ([row_pitch, slice_pitch], length) = volume_layout(images)?;
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(length)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        let planes = lock_volume_planes(images, discard)?;
        for plane in &planes {
            bytes.extend_from_slice(plane.bytes());
        }
        self.context_state().texture_mapped(&images[0]);
        Ok(VolumeMapping {
            device: self.0.clone(),
            planes,
            bytes,
            mode,
            row_pitch,
            slice_pitch,
        })
    }

    pub async fn map_texture_2d(
        &self,
        renderer: &mut impl Renderer,
        texture: &Texture2D,
        mip: u32,
        layer: u32,
        mode: MapMode,
    ) -> Result<TextureMapping> {
        self.map_texture_2d_with_flags(renderer, texture, mip, layer, mode, false)
            .await
    }

    pub(in crate::direct3d11) async fn map_texture_2d_with_flags(
        &self,
        renderer: &mut impl Renderer,
        texture: &Texture2D,
        mip: u32,
        layer: u32,
        mode: MapMode,
        do_not_wait: bool,
    ) -> Result<TextureMapping> {
        self.0.dxgi_device().check_renderer(renderer)?;
        let allowed = match texture.desc().usage {
            TextureUsage::Dynamic => mode == MapMode::WriteDiscard,
            TextureUsage::Staging(access) => access.permits(mode),
            TextureUsage::Default => {
                matches!(&texture.storage, super::TextureStorage::Owned(allocation)
                if allocation.default_cpu_access.is_some_and(|access| access.permits(mode)))
            }
            _ => false,
        };
        if !allowed || !self.0.same_object(&texture.device) {
            return Err(Error::INVALID_ARGUMENT);
        }
        if let PixelFormat::Video(format) = texture.format() {
            return self
                .map_video_texture(renderer, texture, (mip, layer), mode, do_not_wait, format)
                .await;
        }
        let image = texture
            .storage
            .subresource(mip, layer)
            .ok_or(Error::INVALID_ARGUMENT)?;
        if image.leased() {
            return Err(Error::INVALID_CALL);
        }
        let discard = mode == MapMode::WriteDiscard;
        if discard {
            self.flush(renderer)?;
        } else {
            self.synchronize_map_images(renderer, std::iter::once(image), do_not_wait)
                .await?;
        }
        let mut native = image
            .lock_region(image.bounds(), discard)
            .map_err(image_error)?;
        let format = image.format();
        reorder_depth_bytes(format, native.bytes_mut(), false);
        self.context_state().texture_mapped(image);
        Ok(TextureMapping {
            device: self.0.clone(),
            native: TextureMappingStorage::Direct(native),
            mode,
            row_pitch: image.pitch(),
            format,
        })
    }

    async fn map_video_texture(
        &self,
        renderer: &mut impl Renderer,
        texture: &Texture2D,
        (mip, layer): (u32, u32),
        mode: MapMode,
        do_not_wait: bool,
        format: VideoFormat,
    ) -> Result<TextureMapping> {
        let super::TextureStorage::Owned(owned) = &texture.storage else {
            return Err(Error::INVALID_ARGUMENT);
        };
        if layer >= owned.layers || mip >= owned.desc.mip_levels {
            return Err(Error::INVALID_ARGUMENT);
        }
        let image = |index| {
            &owned
                .video_plane_images(index, mip, layer..layer + 1)
                .unwrap()[0]
        };
        let indices = || 0..format.plane_count();
        if indices().any(|i| image(i).leased()) {
            return Err(Error::INVALID_CALL);
        }
        let discard = mode == MapMode::WriteDiscard;
        if discard {
            self.flush(renderer)?;
        } else {
            self.synchronize_map_images(renderer, indices().map(image), do_not_wait)
                .await?;
        }
        let width = (owned.desc.width >> mip).max(1);
        let height = (owned.desc.height >> mip).max(1);
        let row_pitch = image(0).pitch();
        let len = if format.plane_count() == 1 {
            row_pitch.checked_mul(height)
        } else {
            format.data_size(width, height, row_pitch)
        }
        .ok_or(Error::OUT_OF_MEMORY)? as usize;
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(len)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        bytes.resize(len, 0);
        let mut planes = Vec::new();
        planes
            .try_reserve_exact(format.plane_count())
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        for index in indices() {
            let plane = image(index);
            let mapping = plane
                .lock_region(plane.bounds(), discard)
                .map_err(image_error)?;
            let layout = format.plane_data(index, height, row_pitch).unwrap();
            let row_bytes = plane.format().row_bytes(plane.width()).unwrap() as usize;
            let image_pitch = plane.pitch() as usize;
            let pitch = layout.pitch as usize;
            let offset = layout.offset as usize;
            let rows = plane.height() as usize;
            for row in 0..rows {
                let from = row * image_pitch;
                let to = offset + row * pitch;
                bytes[to..to + row_bytes].copy_from_slice(&mapping.bytes()[from..from + row_bytes]);
            }
            planes.push(VideoPlaneMapping {
                image: mapping,
                offset,
                pitch,
                image_pitch,
                row_bytes,
                rows,
            });
        }
        for plane in indices().map(image) {
            self.context_state().texture_mapped(plane);
        }
        Ok(TextureMapping {
            device: self.0.clone(),
            native: TextureMappingStorage::Video { planes, bytes },
            mode,
            row_pitch,
            format: PixelFormat::Video(format),
        })
    }
}
