use super::{
    Allocation, Device, Error, FeatureLevel, ImmediateContext, Result, Rows, Texture2DDesc,
    TextureBind, TextureData, TextureUsage, allocate_image, image_error, write_rows,
};
use crate::graphics::{PixelFormat, Rect, Renderer, modern::TextureDimension};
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
        mut desc: Texture3DDesc,
        initial: Option<&[VolumeData<'_>]>,
    ) -> Result<Texture3D> {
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
        use crate::direct3d11::queries::{
            FORMAT_RENDER_TARGET, FORMAT_TEXTURE3D, FORMAT_TYPED_UAV,
        };
        let roles = self.2.formats.texture_roles(desc.format);
        let render_target = desc.bind.contains(TextureBind::RENDER_TARGET);
        let uav = desc.bind.contains(TextureBind::UNORDERED_ACCESS);
        if render_target && desc.usage != TextureUsage::Default {
            return Err(Error::INVALID_ARGUMENT);
        }
        let typed_format = matches!(desc.format, PixelFormat::Typed(format)
            if super::typed_available(self.feature_level(), format)
                && roles & FORMAT_TEXTURE3D != 0);
        let uav_supported = typed_format
            && desc.usage == TextureUsage::Default
            && self
                .feature_level()
                .is_none_or(|level| level >= FeatureLevel::Level11_0)
            && roles & FORMAT_TYPED_UAV != 0;
        let rtv_supported = roles & (FORMAT_TEXTURE3D | FORMAT_RENDER_TARGET)
            == (FORMAT_TEXTURE3D | FORMAT_RENDER_TARGET)
            && self
                .feature_level()
                .is_none_or(|level| level >= FeatureLevel::Level10_0);
        let bind_supported = desc.bind.0 != 0
            && (TextureBind::SHADER_RESOURCE
                | TextureBind::RENDER_TARGET
                | TextureBind::UNORDERED_ACCESS)
                .contains(desc.bind)
            && (!uav || uav_supported)
            && (!render_target || rtv_supported);
        if extent > limit
            || !bind_supported
            || !desc.format.rgba8_target() && !block_format && !typed_format
            || matches!(desc.format, PixelFormat::A8Unorm | PixelFormat::Rg8Unorm)
        {
            return Err(Error::UNSUPPORTED);
        }
        let mut allocation = Allocation {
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
            min_lod: Default::default(),
            shared: None,
            dimension: TextureDimension::D3,
            layers: desc.depth,
        };
        allocation
            .levels
            .try_reserve_exact(allocation.mip_offset(desc.mip_levels))
            .map_err(|_| Error::OUT_OF_MEMORY)?;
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
        Ok(Texture3D(self.clone(), Rc::new(allocation)))
    }
}

impl ImmediateContext {
    pub fn update_texture_3d(
        &self,
        renderer: &mut impl Renderer,
        texture: &Texture3D,
        mip: u32,
        region: Option<TextureBox>,
        data: VolumeData<'_>,
    ) -> Result<()> {
        self.0.dxgi_device().check_renderer(renderer)?;
        let allocation = &texture.1;
        if !self.0.same_object(&texture.0)
            || allocation.desc.usage != TextureUsage::Default
            || mip >= allocation.desc.mip_levels
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let depth = allocation.layers_at(mip);
        let levels = &allocation.levels[allocation.mip_range(mip..mip + 1)];
        let bounds = levels[0].bounds();
        let TextureBox { rect, front, back } = region.unwrap_or(TextureBox {
            rect: bounds,
            front: 0,
            back: depth,
        });
        if rect.left >= rect.right || rect.top >= rect.bottom || front >= back {
            return Ok(());
        }
        if rect.right > bounds.right || rect.bottom > bounds.bottom || back > depth {
            return Err(Error::INVALID_ARGUMENT);
        }
        let width = rect.right - rect.left;
        let height = rect.bottom - rect.top;
        let data = data.checked(width, height, back - front, allocation.desc.format)?;
        let levels = &levels[front as usize..back as usize];
        let gpu = self.active_predication()?.is_some()
            || levels.iter().any(|level| !level.cpu_is_current());
        for level in levels {
            level.region_layout(rect).map_err(image_error)?;
            if level.leased() {
                return Err(Error::INVALID_CALL);
            }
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

struct Slices<'a> {
    data: VolumeData<'a>,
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
            data: self,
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
