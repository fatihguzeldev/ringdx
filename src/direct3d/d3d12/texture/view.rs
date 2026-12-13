use super::{Color, Error, Image, PixelFormat, Result, Texture};
use crate::graphics::modern::{ColorFamily, TextureAspect, dxgi_format};
use crate::shaders::dxbc::TextureDimension as Dim;
use std::rc::Rc;

#[derive(Clone, Copy, PartialEq)]
pub(crate) struct SampleRange {
    pub components: crate::graphics::modern::ComponentMapping,
    pub format: PixelFormat,
    pub dimension: Dim,
    pub aspect: TextureAspect,
    pub mip: u32,
    pub levels: u32,
    pub layer: u32,
    pub layers: u32,
    pub min_lod: f32,
}

impl Color {
    pub(in crate::direct3d::d3d12) fn view_image(&self, format: PixelFormat) -> Result<Image> {
        self.image
            .reinterpret(format)
            .map_err(|_| Error::INVALID_ARGUMENT)
    }
}

impl SampleRange {
    // Retain original planes for ownership and barriers. Only the image
    // handles used for shader access carry the typed interpretation.
    pub(in crate::direct3d::d3d12) fn images(&self, planes: &[Rc<Color>]) -> Result<Rc<[Image]>> {
        planes.iter().map(|p| p.view_image(self.format)).collect()
    }
}

impl Texture {
    /// D3D12 numbers all depth subresources first, then the stencil plane.
    pub(crate) fn plane_index(&self, index: u32) -> Result<(u32, TextureAspect)> {
        let count = self.subresource_count();
        if index < count {
            Ok((
                index,
                if self.format().is_depth() {
                    TextureAspect::Depth
                } else {
                    TextureAspect::Color
                },
            ))
        } else if self.format().has_stencil() && index - count < count {
            Ok((index - count, TextureAspect::Stencil))
        } else {
            Err(Error::INVALID_ARGUMENT)
        }
    }

    pub(crate) fn view_format(&self, format: u32) -> Result<PixelFormat> {
        let resource = self.dxgi_format();
        if format == self.attachment_format() || format == 0 && resource == self.attachment_format()
        {
            return Ok(self.format());
        }
        if self.format().is_depth() {
            return Err(Error::INVALID_ARGUMENT);
        }
        ColorFamily::from_dxgi(resource)
            .and_then(|family| family.typed_view(format))
            .ok_or(Error::INVALID_ARGUMENT)
    }

    pub(crate) fn aspect(&self, format: u32) -> Result<TextureAspect> {
        let resource = self.dxgi_format();
        if !self.format().is_depth() {
            self.view_format(format)?;
            return Ok(TextureAspect::Color);
        }
        match (resource, format) {
            (19, 21) | (39, 41) | (44, 46) | (53, 56) => Ok(TextureAspect::Depth),
            (19, 22) | (44, 47) => Ok(TextureAspect::Stencil),
            _ => Err(Error::INVALID_ARGUMENT),
        }
    }
    pub(crate) fn full_range(&self) -> SampleRange {
        let shape = self.layout();
        let dimension = match (shape.dimension, self.sample_count() > 1, shape.layers > 1) {
            (2, _, false) => Dim::D1,
            (2, _, true) => Dim::D1Array,
            (4, _, _) => Dim::D3,
            (_, true, true) => Dim::D2MsArray,
            (_, true, false) => Dim::D2Ms,
            (_, false, true) => Dim::D2Array,
            (_, false, false) => Dim::D2,
        };
        SampleRange {
            components: Default::default(),
            format: self.format(),
            dimension,
            aspect: if self.format().is_depth() {
                TextureAspect::Depth
            } else {
                TextureAspect::Color
            },
            mip: 0,
            levels: shape.mips,
            layer: 0,
            layers: shape.layers,
            min_lod: 0.,
        }
    }

    pub(crate) fn sample_range(&self, mut range: SampleRange) -> Result<SampleRange> {
        let shape = self.layout();
        let cube = matches!(range.dimension, Dim::Cube | Dim::CubeArray);
        let base = self.full_range();
        if range.format != base.format
            && self.view_format(dxgi_format(range.format).ok_or(Error::INVALID_ARGUMENT)?)?
                != range.format
            || self.format().is_depth() == (range.aspect == TextureAspect::Color)
            || range.aspect == TextureAspect::Stencil
                && !matches!(self.attachment_format(), 20 | 45)
            || range.mip >= shape.mips
            || !range.min_lod.is_finite()
            || range.min_lod < 0.
            || !(range.dimension == base.dimension
                || matches!(
                    (base.dimension, range.dimension),
                    (Dim::D1, Dim::D1Array) | (Dim::D2, Dim::D2Array) | (Dim::D2Ms, Dim::D2MsArray)
                )
                || cube
                    && base.dimension == Dim::D2Array
                    && shape.width == shape.height
                    && range.layers.is_multiple_of(6)
                    && range.layer.is_multiple_of(6))
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        if range.dimension == Dim::D3 && range.layers == u32::MAX {
            range.layers = shape
                .depth(range.mip)
                .checked_sub(range.layer)
                .ok_or(Error::INVALID_ARGUMENT)?;
        }
        if range.levels == u32::MAX {
            range.levels = shape.mips - range.mip
        }
        if range.levels == 0
            || range.layers == 0
            || range.levels > shape.mips - range.mip
            || range
                .layer
                .checked_add(range.layers)
                .is_none_or(|v| v > shape.depth(range.mip))
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(range)
    }

    pub(in crate::direct3d::d3d12) fn sample_planes(
        &self,
        view: SampleRange,
    ) -> Result<Rc<[Rc<Color>]>> {
        let shape = self.layout();
        let mut planes = Vec::new();
        for mip in view.mip..view.mip + view.levels {
            if shape.dimension == 4 {
                for z in view.layer..(view.layer + view.layers).min(shape.depth(mip)) {
                    planes.push(self.slice(mip, z)?.color);
                }
            } else {
                for layer in view.layer..view.layer + view.layers {
                    planes.push(self.subresource(mip + shape.mips * layer)?.color);
                }
            }
        }
        Ok(planes.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        direct3d::d3d12::{
            Devices, ResourceState as S, state::GroupStates, texture::layout::Layout,
        },
        dxgi,
        graphics::{Clear, Draw, PixelFormat, RenderError, Renderer, modern::TextureSupport},
    };
    struct Gpu;
    impl Renderer for Gpu {
        fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
        fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
        fn modern_texture_support(&self, _: PixelFormat) -> TextureSupport {
            TextureSupport {
                texture_2d: true,
                depth_stencil: true,
                texture_3d: true,
                texture_cube: true,
                mip: true,
                ..Default::default()
            }
        }
    }

    #[test]
    fn imported_typeless_views_share_images_and_keep_their_own_formats() {
        use crate::graphics::{TypedFormat, modern::Sampling};
        let adapter = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(2)])
            .unwrap()
            .enum_adapter(0)
            .unwrap();
        let d = Devices::default().create(1, adapter, &Gpu).unwrap();
        let shape = Layout {
            dimension: 3,
            width: 8,
            height: 8,
            mips: 2,
            layers: 2,
            format: 28,
        };
        let typed = d.create_texture_layout(shape, 1, 0, S::COMMON).unwrap();
        let images: Vec<_> = typed.interop_images().cloned().collect();
        let typeless = d
            .import_interop_images(
                Layout {
                    format: 27,
                    ..shape
                },
                Sampling::SINGLE,
                0,
                &images,
            )
            .unwrap();
        for format in [
            PixelFormat::Abgr8888Srgb,
            PixelFormat::Typed(TypedFormat::Rgba8Uint),
        ] {
            let view = typeless
                .sample_range(SampleRange {
                    format,
                    ..typeless.full_range()
                })
                .unwrap();
            let planes = typeless.sample_planes(view).unwrap();
            let sampled = view.images(&planes).unwrap();
            assert_eq!(sampled.len(), images.len());
            for (image, original) in sampled.iter().zip(&images) {
                assert_eq!(image.id(), original.id());
                assert_eq!(image.format(), format);
                assert_eq!(original.format(), PixelFormat::Abgr8888);
            }
            assert!(typed.sample_range(view).is_err());
        }
    }

    #[test]
    fn array_addressing_is_layer_major_and_shader_planes_are_mip_major() {
        let adapter = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(1)])
            .unwrap()
            .enum_adapter(0)
            .unwrap();
        let d = Devices::default().create(1, adapter, &Gpu).unwrap();
        let shape = Layout {
            dimension: 3,
            width: 8,
            height: 8,
            mips: 0,
            layers: 6,
            format: 28,
        };
        let t = d.create_texture_layout(shape, 1, 0, S::COMMON).unwrap();
        assert_eq!(t.subresource_count(), 24);
        let view = t
            .sample_range(SampleRange {
                dimension: Dim::Cube,
                mip: 2,
                levels: u32::MAX,
                ..t.full_range()
            })
            .unwrap();
        let planes = t.sample_planes(view).unwrap();
        assert_eq!(planes.len(), 12);
        for (n, plane) in planes.iter().enumerate() {
            let index = (n % 6) * 4 + 2 + n / 6;
            assert!(Rc::ptr_eq(
                plane,
                &t.subresource(index as u32).unwrap().color
            ));
            assert_eq!(plane.image.width(), if n < 6 { 2 } else { 1 });
        }
        for invalid in [
            SampleRange { layer: 1, ..view },
            SampleRange { layers: 5, ..view },
            SampleRange { levels: 3, ..view },
        ] {
            assert!(t.sample_range(invalid).is_err());
        }
        assert!(t.subresource(24).is_err());
        let weak = t.weak();
        drop(t);
        assert!(weak.upgrade().is_err());
        assert_eq!(planes[0].image.width(), 2);
    }

    #[test]
    fn volume_slices_share_barriers_only_inside_the_same_mip() {
        let adapter = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(1)])
            .unwrap()
            .enum_adapter(0)
            .unwrap();
        let d = Devices::default().create(1, adapter, &Gpu).unwrap();
        let t = d
            .create_texture_layout(
                Layout {
                    dimension: 4,
                    width: 8,
                    height: 8,
                    mips: 0,
                    layers: 4,
                    format: 28,
                },
                1,
                0,
                S::COMMON,
            )
            .unwrap();
        let a = t.slice(0, 0).unwrap();
        let b = t.slice(0, 3).unwrap();
        let c = t.slice(1, 1).unwrap();
        assert_ne!(a.color.image.id(), b.color.image.id());
        assert!(t.slice(1, 2).is_err());
        let mut states = GroupStates::default();
        states.access(&a.color.tracking, S::COPY_DEST).unwrap();
        assert!(states.access(&b.color.tracking, S::COPY_SOURCE).is_err());
        states.access(&c.color.tracking, S::COPY_SOURCE).unwrap();
        assert_eq!(t.sample_planes(t.full_range()).unwrap().len(), 8);
    }

    #[test]
    fn typeless_depth_planes_retain_resource_and_attachment_formats() {
        let adapter = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(1)])
            .unwrap()
            .enum_adapter(0)
            .unwrap();
        let d = Devices::default().create(1, adapter, &Gpu).unwrap();
        let t = d
            .create_texture_layout(
                Layout {
                    dimension: 3,
                    width: 16,
                    height: 16,
                    mips: 1,
                    layers: 1,
                    format: 44,
                },
                1,
                2,
                S::DEPTH_READ | S::PIXEL_SHADER_RESOURCE,
            )
            .unwrap();
        assert_eq!((t.dxgi_format(), t.attachment_format()), (44, 45));
        assert_eq!(t.aspect(46).unwrap(), TextureAspect::Depth);
        assert_eq!(t.aspect(47).unwrap(), TextureAspect::Stencil);
        for invalid in [0, 28, 44, 45, 56] {
            assert!(t.aspect(invalid).is_err());
        }
    }
}
