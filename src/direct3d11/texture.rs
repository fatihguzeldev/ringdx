use super::{Device, Error, FeatureLevel, ImmediateContext, Result, Texture2D, TextureStorage};
use crate::{
    dxgi,
    graphics::{Image, ImageError, PixelFormat, Rect, Renderer},
};
use std::{ops::BitOr, rc::Rc};

mod depth;
mod transfer;
mod view;
pub use depth::DepthStencilView;
pub use view::ShaderResourceView;
pub(super) use view::ViewState;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextureBind(pub u32);

impl TextureBind {
    pub const SHADER_RESOURCE: Self = Self(0x8);
    pub const RENDER_TARGET: Self = Self(0x20);
    pub const DEPTH_STENCIL: Self = Self(0x40);

    pub fn contains(self, flags: Self) -> bool {
        self.0 & flags.0 == flags.0
    }
}

impl BitOr for TextureBind {
    type Output = Self;

    fn bitor(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextureUsage {
    Default,
    Immutable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Texture2DDesc {
    pub width: u32,
    pub height: u32,
    pub mip_levels: u32,
    pub format: PixelFormat,
    pub bind: TextureBind,
    pub usage: TextureUsage,
}

#[derive(Clone, Copy, Debug)]
pub struct TextureData<'a> {
    pub bytes: &'a [u8],
    pub row_pitch: u32,
}

pub(super) struct Allocation {
    pub(super) desc: Texture2DDesc,
    pub(super) levels: Vec<Image>,
}

impl Texture2D {
    pub fn desc(&self) -> Texture2DDesc {
        if let TextureStorage::Owned(owned) = &self.storage {
            return owned.desc;
        }
        let (width, height) = self.dimensions();
        Texture2DDesc {
            width,
            height,
            mip_levels: 1,
            format: self.format(),
            bind: if self.is_writable() {
                TextureBind::RENDER_TARGET
            } else {
                TextureBind(0)
            },
            usage: TextureUsage::Default,
        }
    }
}

impl Device {
    pub fn create_texture_2d(
        &self,
        mut desc: Texture2DDesc,
        initial: Option<&[TextureData<'_>]>,
    ) -> Result<Texture2D> {
        self.dxgi_device().check_live()?;
        if desc.width == 0 || desc.height == 0 {
            return Err(Error::INVALID_ARGUMENT);
        }
        let full_chain = u32::BITS - desc.width.max(desc.height).leading_zeros();
        if desc.mip_levels == 0 {
            desc.mip_levels = full_chain;
        }
        if desc.mip_levels > full_chain
            || initial.is_some_and(|levels| levels.len() != desc.mip_levels as usize)
            || desc.usage == TextureUsage::Immutable
                && (initial.is_none() || desc.bind.contains(TextureBind::RENDER_TARGET))
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let mut max_extent = self.context_state().limits.texture_2d;
        if let Some(level) = self.feature_level() {
            max_extent = max_extent.min(level.minimum_limits().texture_2d);
            if level <= FeatureLevel::Level9_3
                && (desc.bind.0 == 0
                    || desc.mip_levels > 1
                        && (!desc.width.is_power_of_two() || !desc.height.is_power_of_two()))
            {
                return Err(Error::INVALID_ARGUMENT);
            }
        }
        if desc.width > max_extent || desc.height > max_extent {
            return Err(Error::UNSUPPORTED);
        }
        match desc.format {
            PixelFormat::Argb8888 | PixelFormat::Abgr8888
                if (TextureBind::SHADER_RESOURCE | TextureBind::RENDER_TARGET)
                    .contains(desc.bind) => {}
            PixelFormat::Z16 | PixelFormat::Z24S8
                if desc.bind == TextureBind::DEPTH_STENCIL
                    && desc.usage == TextureUsage::Default
                    && desc.mip_levels == 1
                    && initial.is_none() => {}
            _ => return Err(Error::UNSUPPORTED),
        }

        let mut levels = Vec::new();
        levels
            .try_reserve_exact(desc.mip_levels as usize)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        for mip in 0..desc.mip_levels {
            let width = (desc.width >> mip).max(1);
            let height = (desc.height >> mip).max(1);
            let image =
                match initial {
                    Some(data) => Rows::new(width, height, desc.format, data[mip as usize])?
                        .image(width, height, desc.format)?,
                    None => Image::gpu_surface(width, height, desc.format).map_err(image_error)?,
                };
            levels.push(image);
        }
        Ok(Texture2D {
            device: self.clone(),
            storage: TextureStorage::Owned(Rc::new(Allocation { desc, levels })),
        })
    }
}

impl ImmediateContext {
    pub fn update_texture_2d(
        &self,
        renderer: &mut impl Renderer,
        texture: &Texture2D,
        mip: u32,
        region: Option<Rect>,
        data: TextureData<'_>,
    ) -> Result<()> {
        self.0.dxgi_device().check_renderer(renderer)?;
        if !self.0.same_object(&texture.device)
            || texture.desc().usage != TextureUsage::Default
            || texture.format().is_depth()
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        if !matches!(texture.storage, TextureStorage::Owned(_)) {
            return Err(Error::UNSUPPORTED);
        }
        let image = texture
            .storage
            .levels()
            .get(mip as usize)
            .ok_or(Error::INVALID_ARGUMENT)?;
        let bounds = image.bounds();
        let region = region.unwrap_or(bounds);
        if region.left >= region.right || region.top >= region.bottom {
            return Ok(());
        }
        if region.right > bounds.right || region.bottom > bounds.bottom {
            return Err(Error::INVALID_ARGUMENT);
        }
        let width = region.right - region.left;
        let height = region.bottom - region.top;
        let rows = Rows::new(width, height, image.format(), data)?;
        // Resident GPU uploads and earlier shader reads must retire in command order.
        self.flush(renderer)?;
        if !image.cpu_is_current() {
            let source = rows.image(width, height, image.format())?;
            return renderer
                .copy_rect(&source, source.bounds(), image, region.left, region.top)
                .map_err(|error| self.0.render_error(error));
        }
        let pitch = image.pitch() as usize;
        let offset = region.top as usize * pitch
            + region.left as usize * image.format().bytes_per_pixel() as usize;
        image
            .write_region(region, |bytes| rows.copy_into(&mut bytes[offset..], pitch))
            .map_err(image_error)
    }
}

struct Rows<'a> {
    data: TextureData<'a>,
    row_bytes: usize,
    height: usize,
}

impl<'a> Rows<'a> {
    fn new(width: u32, height: u32, format: PixelFormat, data: TextureData<'a>) -> Result<Self> {
        let row_bytes = width
            .checked_mul(format.bytes_per_pixel())
            .ok_or(Error::INVALID_ARGUMENT)? as usize;
        let required = (height as usize - 1)
            .checked_mul(data.row_pitch as usize)
            .and_then(|last_row| last_row.checked_add(row_bytes))
            .ok_or(Error::INVALID_ARGUMENT)?;
        if (data.row_pitch as usize) < row_bytes || data.bytes.len() < required {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(Self {
            data,
            row_bytes,
            height: height as usize,
        })
    }

    fn copy_into(&self, dest: &mut [u8], pitch: usize) {
        for row in 0..self.height {
            let from = row * self.data.row_pitch as usize;
            let to = row * pitch;
            dest[to..to + self.row_bytes]
                .copy_from_slice(&self.data.bytes[from..from + self.row_bytes]);
        }
    }

    fn image(&self, width: u32, height: u32, format: PixelFormat) -> Result<Image> {
        let pitch = self
            .row_bytes
            .checked_next_multiple_of(4)
            .filter(|&value| value <= u32::MAX as usize)
            .ok_or(Error::INVALID_ARGUMENT)?;
        let len = pitch
            .checked_mul(self.height)
            .ok_or(Error::INVALID_ARGUMENT)?;
        let mut contents = Vec::new();
        contents
            .try_reserve_exact(len)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        contents.resize(len, 0);
        self.copy_into(&mut contents, pitch);
        Image::from_bytes(width, height, format, pitch as u32, contents).map_err(image_error)
    }
}

fn image_error(error: ImageError) -> Error {
    match error {
        ImageError::InvalidLayout => Error::INVALID_ARGUMENT,
        other => dxgi::Error::from(other).into(),
    }
}
