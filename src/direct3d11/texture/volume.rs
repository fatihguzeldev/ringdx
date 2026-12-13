use super::{
    Allocation, Device, Error, FeatureLevel, ImmediateContext, Result, Rows, Texture2DDesc,
    TextureBind, TextureData, TextureUsage, allocate_image, image_error, write_rows,
};
use crate::graphics::{Image, PixelFormat, Rect, Renderer, modern::TextureDimension};
use std::{ops::Range, rc::Rc};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Texture3DDesc {
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub mip_levels: u32,
    pub format: PixelFormat,
    pub bind: TextureBind,
    pub usage: TextureUsage,
}

#[derive(Clone, Copy, Debug)]
pub struct VolumeData<'a> {
    pub bytes: &'a [u8],
    pub row_pitch: u32,
    pub slice_pitch: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextureBox {
    pub rect: Rect,
    pub front: u32,
    pub back: u32,
}

#[derive(Clone)]
pub struct Texture3D(
    pub(in crate::direct3d11) Device,
    pub(in crate::direct3d11) Rc<Allocation>,
);

impl Texture3D {
    pub(in crate::direct3d11) fn weak_native(&self) -> crate::direct3d11::WeakNative {
        crate::direct3d11::weak_native(&self.1)
    }

    pub fn desc(&self) -> Texture3DDesc {
        let allocation = &self.1;
        let desc = allocation.desc;
        Texture3DDesc {
            width: desc.width,
            height: desc.height,
            depth: allocation.layers,
            mip_levels: desc.mip_levels,
            format: desc.format,
            bind: desc.bind,
            usage: desc.usage,
        }
    }

    pub fn device(&self) -> Device {
        self.0.clone()
    }

    pub fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.1, &other.1)
    }

    pub(super) fn mip_images(&self, mip: u32) -> Result<&[Image]> {
        if mip >= self.1.desc.mip_levels {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(&self.1.levels[self.1.mip_range(mip..mip + 1)])
    }

    pub(in crate::direct3d11) fn prepare_update<'a>(
        &self,
        device: &Device,
        mip: u32,
        region: Option<TextureBox>,
        data: VolumeData<'a>,
    ) -> Result<Option<(TextureBox, Slices<'a>)>> {
        device.dxgi_device().check_live()?;
        if !device.same_object(&self.0)
            || !matches!(
                self.1.desc.usage,
                TextureUsage::Default | TextureUsage::Staging(_)
            )
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        if self.1.inaccessible() {
            return Err(Error::INVALID_CALL);
        }
        let planes = self.mip_images(mip)?;
        let bounds = planes[0].bounds();
        let depth = planes.len() as u32;
        let region = region.unwrap_or(TextureBox {
            rect: bounds,
            front: 0,
            back: depth,
        });
        let TextureBox { rect, front, back } = region;
        if rect.left >= rect.right || rect.top >= rect.bottom || front >= back {
            return Ok(None);
        }
        if rect.right > bounds.right || rect.bottom > bounds.bottom || back > depth {
            return Err(Error::INVALID_ARGUMENT);
        }
        planes[0].region_layout(rect).map_err(image_error)?;
        let slices = data.checked(
            rect.right - rect.left,
            rect.bottom - rect.top,
            back - front,
            self.1.desc.format,
        )?;
        Ok(Some((region, slices)))
    }

    pub(in crate::direct3d11) fn slice_range(
        &self,
        mip: u32,
        first: u32,
        size: u32,
    ) -> Result<Range<u32>> {
        if mip >= self.1.desc.mip_levels {
            return Err(Error::INVALID_ARGUMENT);
        }
        let depth = self.1.layers_at(mip);
        let end = if size == u32::MAX {
            depth
        } else {
            first.checked_add(size).ok_or(Error::INVALID_ARGUMENT)?
        };
        if first >= end || end > depth {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(first..end)
    }
}

impl Device {
    pub fn create_texture_3d(
        &self,
        desc: Texture3DDesc,
        initial: Option<&[VolumeData<'_>]>,
    ) -> Result<Texture3D> {
        let mut allocation = self.prepare_texture_3d(desc, initial)?;
        let desc = allocation.desc;
        for mip in 0..desc.mip_levels {
            let width = (desc.width >> mip).max(1);
            let height = (desc.height >> mip).max(1);
            let depth = allocation.layers_at(mip);
            let data = initial
                .map(|data| data[mip as usize].checked(width, height, depth, desc.format))
                .transpose()?;
            for z in 0..depth {
                allocation.levels.push(allocate_image(
                    width,
                    height,
                    desc.format,
                    data.as_ref().map(|data| data.slice(z)),
                )?);
            }
        }
        self.0.charge_images(&allocation.levels)?;
        Ok(Texture3D(self.clone(), Rc::new(allocation)))
    }

    pub(super) fn prepare_texture_3d(
        &self,
        mut desc: Texture3DDesc,
        initial: Option<&[VolumeData<'_>]>,
    ) -> Result<Allocation> {
        self.dxgi_device().check_live()?;
        let dims = [desc.width, desc.height, desc.depth];
        if dims.contains(&0) || desc.usage == TextureUsage::Immutable && initial.is_none() {
            return Err(Error::INVALID_ARGUMENT);
        }
        let extent = desc.width.max(desc.height).max(desc.depth);
        let full_chain = u32::BITS - extent.leading_zeros();
        if desc.mip_levels == 0 {
            desc.mip_levels = full_chain;
        }
        if desc.mip_levels > full_chain
            || initial.is_some_and(|data| data.len() != desc.mip_levels as usize)
            || matches!(desc.usage, TextureUsage::Staging(_)) && desc.bind.0 != 0
            || desc.usage == TextureUsage::Dynamic
                && (desc.mip_levels != 1 || desc.bind != TextureBind::SHADER_RESOURCE)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let mut limit = self.context_state().limits.texture_3d.min(2048);
        if let Some(level) = self.feature_level() {
            limit = limit.min(level.minimum_limits().texture_3d);
            if level <= FeatureLevel::Level9_3 && !dims.into_iter().all(u32::is_power_of_two) {
                return Err(Error::INVALID_ARGUMENT);
            }
        }
        let block_format = matches!(desc.format, PixelFormat::Compressed(format)
            if super::compressed_available(self.feature_level(), format)
                && self.feature_level().is_none_or(|level| level >= FeatureLevel::Level10_0)
                && desc.width.is_multiple_of(4)
                && desc.height.is_multiple_of(4));
        use crate::direct3d11::queries::{FORMAT_RENDER_TARGET, FORMAT_TEXTURE3D};
        let roles = self.2.formats.texture_roles(desc.format);
        let render_target = desc.bind.contains(TextureBind::RENDER_TARGET);
        let uav = desc.bind.contains(TextureBind::UNORDERED_ACCESS);
        if render_target && desc.usage != TextureUsage::Default {
            return Err(Error::INVALID_ARGUMENT);
        }
        let typed_format = matches!(desc.format, PixelFormat::Typed(format)
            if super::typed_available(self.feature_level(), format)
                && roles & FORMAT_TEXTURE3D != 0);
        let packed_rgb = matches!(desc.format, PixelFormat::PackedRgb(_))
            && self
                .feature_level()
                .is_none_or(|level| level >= FeatureLevel::Level10_0)
            && desc.width.is_multiple_of(2)
            && TextureBind::SHADER_RESOURCE.contains(desc.bind)
            && roles & FORMAT_TEXTURE3D != 0;
        let uav_supported = roles & FORMAT_TEXTURE3D != 0
            && desc.usage == TextureUsage::Default
            && self.supports_texture_unordered_access(desc.format);
        let rtv_supported = roles & (FORMAT_TEXTURE3D | FORMAT_RENDER_TARGET)
            == (FORMAT_TEXTURE3D | FORMAT_RENDER_TARGET)
            && self
                .feature_level()
                .is_none_or(|level| level >= FeatureLevel::Level10_0);
        let bind_supported = (TextureBind::SHADER_RESOURCE
            | TextureBind::RENDER_TARGET
            | TextureBind::UNORDERED_ACCESS)
            .contains(desc.bind)
            && (!uav || uav_supported)
            && (!render_target || rtv_supported);
        if extent > limit
            || !bind_supported
            || !desc.format.rgba8_target() && !block_format && !typed_format && !packed_rgb
            || matches!(desc.format, PixelFormat::A8Unorm | PixelFormat::Rg8Unorm)
                && self
                    .feature_level()
                    .is_some_and(|level| level <= FeatureLevel::Level9_3)
        {
            return Err(Error::UNSUPPORTED);
        }
        let mut allocation = Allocation {
            on12: Default::default(),
            desc: Texture2DDesc {
                width: desc.width,
                height: desc.height,
                mip_levels: desc.mip_levels,
                format: desc.format,
                bind: desc.bind,
                usage: desc.usage,
            },
            levels: Vec::new(),
            typeless_depth: None,
            typeless_color: None,
            sample_pattern: super::SamplePattern::Default,
            guest_generate_mips: None,
            guest_resource_clamp: false,
            layout: super::TextureLayout::Undefined,
            default_cpu_access: None,
            gdi_compatible: false,
            min_lod: Default::default(),
            shared: None,
            shared_handle: None,
            shared_access: crate::direct3d11::SharedResourceAccess::READ_WRITE,
            dimension: TextureDimension::D3,
            layers: desc.depth,
        };
        allocation
            .levels
            .try_reserve_exact(allocation.mip_offset(desc.mip_levels))
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        Ok(allocation)
    }
}

impl ImmediateContext {
    pub fn copy_texture_3d(
        &self,
        renderer: &mut impl Renderer,
        dest: &Texture3D,
        source: &Texture3D,
    ) -> Result<()> {
        self.check_submission(renderer)?;
        self.check_volume_copy(dest, source)?;
        let a = dest.desc();
        let b = source.desc();
        if dest.same_object(source)
            || [a.depth, a.mip_levels] != [b.depth, b.mip_levels]
            || !crate::graphics::compressed::integer_copy_pair(b.format, a.format)
                && [a.width, a.height] != [b.width, b.height]
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.copy_volume_planes(
            renderer,
            (&dest.1.levels, &source.1.levels),
            None,
            [0, 0],
            false,
            false,
        )
    }

    pub fn copy_texture_region_3d(
        &self,
        renderer: &mut impl Renderer,
        dest: (&Texture3D, u32, [u32; 3]),
        source: (&Texture3D, u32, Option<TextureBox>),
    ) -> Result<()> {
        self.copy_texture_region_3d_impl(renderer, dest, source, false)
    }

    pub(in crate::direct3d11) fn copy_texture_region_3d_impl(
        &self,
        renderer: &mut impl Renderer,
        (dest, dest_mip, [x, y, z]): (&Texture3D, u32, [u32; 3]),
        (source, source_mip, region): (&Texture3D, u32, Option<TextureBox>),
        allow_overlap: bool,
    ) -> Result<()> {
        self.check_submission(renderer)?;
        self.check_volume_copy(dest, source)?;
        let same_subresource = dest.same_object(source) && dest_mip == source_mip;
        if !allow_overlap && same_subresource {
            return Err(Error::INVALID_ARGUMENT);
        }
        if self
            .0
            .feature_level()
            .is_some_and(|level| level <= FeatureLevel::Level9_3)
            && (source.desc().mip_levels > 1 || dest.desc().mip_levels > 1)
        {
            return Err(Error::UNSUPPORTED);
        }
        let source = source.mip_images(source_mip)?;
        let dest = dest.mip_images(dest_mip)?;
        let region = region.unwrap_or(TextureBox {
            rect: source[0].bounds(),
            front: 0,
            back: source.len() as u32,
        });
        if region.front >= region.back
            || region.rect.left >= region.rect.right
            || region.rect.top >= region.rect.bottom
        {
            return Ok(());
        }
        let end = z
            .checked_add(region.back - region.front)
            .ok_or(Error::INVALID_ARGUMENT)?;
        let source = source
            .get(region.front as usize..region.back as usize)
            .ok_or(Error::INVALID_ARGUMENT)?;
        let dest = dest
            .get(z as usize..end as usize)
            .ok_or(Error::INVALID_ARGUMENT)?;
        self.copy_volume_planes(
            renderer,
            (dest, source),
            Some(region.rect),
            [x, y],
            allow_overlap,
            same_subresource && region.front < z && z < region.back,
        )
    }

    pub(in crate::direct3d11) fn check_volume_copy(
        &self,
        dest: &Texture3D,
        source: &Texture3D,
    ) -> Result<()> {
        self.0.dxgi_device().check_live()?;
        if !self.0.same_object(&dest.0)
            || !self.0.same_object(&source.0)
            || dest.desc().usage == TextureUsage::Immutable
            || !super::transfer::texture_formats_copy_compatible(
                self.0.feature_level(),
                source.desc().format,
                dest.desc().format,
            )
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        if source.1.inaccessible() || dest.1.inaccessible() {
            return Err(Error::INVALID_CALL);
        }
        if self.0.feature_level() == Some(FeatureLevel::Level9_1) {
            return Err(Error::UNSUPPORTED);
        }
        Ok(())
    }

    fn copy_volume_planes(
        &self,
        renderer: &mut impl Renderer,
        (dest, source): (&[Image], &[Image]),
        rect: Option<Rect>,
        origin: [u32; 2],
        allow_overlap: bool,
        reverse: bool,
    ) -> Result<()> {
        for (dest, source) in dest.iter().zip(source) {
            if let Some(rect) = rect {
                super::transfer::validate_copy(dest, source, rect, origin, allow_overlap)?;
            } else {
                super::transfer::validate_whole_copy(dest, source)?;
            }
        }
        for index in 0..source.len() {
            let index = if reverse {
                source.len() - 1 - index
            } else {
                index
            };
            let (dest, source) = (&dest[index], &source[index]);
            self.copy_image(
                renderer,
                dest,
                source,
                rect.unwrap_or_else(|| source.bounds()),
                origin,
            )?;
        }
        Ok(())
    }

    pub fn update_texture_3d(
        &self,
        renderer: &mut impl Renderer,
        texture: &Texture3D,
        mip: u32,
        region: Option<TextureBox>,
        data: VolumeData<'_>,
    ) -> Result<()> {
        self.check_submission(renderer)?;
        let Some((TextureBox { rect, front, back }, data)) =
            texture.prepare_update(&self.0, mip, region, data)?
        else {
            return Ok(());
        };
        let width = rect.right - rect.left;
        let height = rect.bottom - rect.top;
        let levels = &texture.mip_images(mip)?[front as usize..back as usize];
        let gpu = self.active_predication()?.is_some()
            || levels.iter().any(|level| !level.cpu_is_current());
        if levels.iter().any(Image::leased) {
            return Err(Error::INVALID_CALL);
        }
        if !gpu {
            self.flush(renderer)?;
        }
        for (z, level) in levels.iter().enumerate() {
            let rows = Rows::new(width, height, level.format(), data.slice(z as u32))?;
            if gpu {
                self.update_image(renderer, level, rect, &rows)?;
            } else {
                write_rows(level, rect, &rows)?;
            }
        }
        Ok(())
    }
}

pub(in crate::direct3d11) struct Slices<'a> {
    pub(in crate::direct3d11) data: VolumeData<'a>,
    plane_bytes: usize,
}

impl<'a> VolumeData<'a> {
    fn checked(
        self,
        width: u32,
        height: u32,
        depth: u32,
        format: PixelFormat,
    ) -> Result<Slices<'a>> {
        let plane_bytes = super::row_data_len(width, height, format, self.row_pitch)?;
        let slice_pitch = self.slice_pitch as usize;
        let required = (depth as usize - 1)
            .checked_mul(slice_pitch)
            .and_then(|offset| offset.checked_add(plane_bytes))
            .ok_or(Error::INVALID_ARGUMENT)?;
        if depth > 1 && slice_pitch < plane_bytes || self.bytes.len() < required {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(Slices {
            data: VolumeData {
                bytes: &self.bytes[..required],
                ..self
            },
            plane_bytes,
        })
    }
}

impl<'a> Slices<'a> {
    fn slice(&self, z: u32) -> TextureData<'a> {
        let start = z as usize * self.data.slice_pitch as usize;
        TextureData {
            bytes: &self.data.bytes[start..start + self.plane_bytes],
            row_pitch: self.data.row_pitch,
        }
    }
}

#[cfg(test)]
#[test]
fn volume_upload_lands_each_slice_at_its_reported_pitch() {
    let bytes = [
        1, 2, 3, 4, 0xff, 0xff, 5, 6, 7, 8, 0xee, 0xee, 0xee, 0xee, 9, 10, 11, 12, 0xff, 0xff, 13,
        14, 15, 16,
    ];
    let format = PixelFormat::Abgr8888;
    let data = VolumeData {
        bytes: &bytes,
        row_pitch: 6,
        slice_pitch: 14,
    };
    let slices = data.checked(1, 2, 2, format).unwrap();
    let image = allocate_image(1, 2, format, Some(slices.slice(1))).unwrap();
    assert_eq!(
        image.try_read(|v| v.to_vec()).unwrap(),
        [9, 10, 11, 12, 13, 14, 15, 16]
    );
    assert!(
        VolumeData {
            slice_pitch: 9,
            ..data
        }
        .checked(1, 2, 2, format)
        .is_err()
    );
    assert!(
        VolumeData {
            bytes: &bytes[..23],
            ..data
        }
        .checked(1, 2, 2, format)
        .is_err()
    );
}
