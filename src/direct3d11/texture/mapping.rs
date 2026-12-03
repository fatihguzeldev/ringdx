use super::depth::reorder_depth_bytes;
use super::{
    Device, Error, ImmediateContext, Result, Texture2D, Texture3D, TextureUsage, image_error,
};
use crate::{
    direct3d11::MapMode,
    graphics::{Image, ImageMapping, PixelFormat, Renderer},
};

pub struct TextureMapping {
    device: Device,
    native: ImageMapping,
    mode: MapMode,
    row_pitch: u32,
    format: PixelFormat,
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
        matches!(self.mode, MapMode::Read | MapMode::ReadWrite).then(|| self.native.bytes())
    }

    pub fn bytes_mut(&mut self) -> Option<&mut [u8]> {
        (self.mode != MapMode::Read).then(|| self.native.bytes_mut())
    }

    pub fn unmap(mut self) -> Result<()> {
        self.device.dxgi_device().check_live()?;
        if self.mode == MapMode::Read {
            return Ok(());
        }
        reorder_depth_bytes(self.format, self.native.bytes_mut(), true);
        self.native.commit().map_err(image_error)
    }
}

impl ImmediateContext {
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
            for image in images.iter().filter(|image| !image.cpu_is_current()) {
                if do_not_wait {
                    return Err(Error::WAS_STILL_DRAWING);
                }
                renderer
                    .synchronize_image(image)
                    .await
                    .map_err(|error| self.0.render_error(error))?;
                self.0.dxgi_device().check_live()?;
            }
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
            _ => false,
        };
        if !allowed || !self.0.same_object(&texture.device) {
            return Err(Error::INVALID_ARGUMENT);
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
        } else if !image.cpu_is_current() {
            if do_not_wait {
                return Err(Error::WAS_STILL_DRAWING);
            }
            renderer
                .synchronize_image(image)
                .await
                .map_err(|error| self.0.render_error(error))?;
            self.0.dxgi_device().check_live()?;
        }
        let mut native = image
            .lock_region(image.bounds(), discard)
            .map_err(image_error)?;
        let format = image.format();
        reorder_depth_bytes(format, native.bytes_mut(), false);
        self.context_state().texture_mapped(image);
        Ok(TextureMapping {
            device: self.0.clone(),
            native,
            mode,
            row_pitch: image.pitch(),
            format,
        })
    }
}
