use super::{Device, Error, ImmediateContext, Result, UavClear};
use crate::{
    direct3d11::{
        AttachmentState, Texture2D, Texture3D, TextureBind, TextureResource, TextureStorage,
        queries,
        texture::{Allocation, ColorFamily},
    },
    graphics::{
        Image, PixelFormat, Renderer, TypedFormat,
        modern::{StorageTextureView, TextureDimension},
    },
};
use std::{ops::Range, rc::Rc};

pub(in crate::direct3d11) struct TypedView {
    allocation: Rc<Allocation>,
    pub(in crate::direct3d11) images: Rc<[Image]>,
    pub(super) dimension: TextureDimension,
    mip: u32,
    first_layer: u32,
}

impl TypedView {
    pub(super) fn is_offered(&self) -> bool {
        self.allocation.inaccessible() || self.images.iter().any(Image::is_offered)
    }

    pub(in crate::direct3d11) fn keyed_state(&self) -> Option<&Rc<crate::dxgi::KeyedState>> {
        self.allocation.keyed_state()
    }

    pub(in crate::direct3d11) fn covers(&self, image: &Image) -> bool {
        self.images.iter().any(|bound| bound.id() == image.id())
    }

    pub(in crate::direct3d11) fn packet(&self) -> StorageTextureView {
        StorageTextureView {
            images: self.images.clone(),
            dimension: self.dimension,
        }
    }

    pub(in crate::direct3d11) fn overlaps_resource(
        &self,
        view: &crate::direct3d11::texture::ViewState,
    ) -> bool {
        view.overlaps_subresources(
            &self.allocation,
            self.mip,
            self.first_layer..self.first_layer + self.images.len() as u32,
        )
    }

    pub(in crate::direct3d11) fn overlaps(&self, other: &Self) -> bool {
        self.allocation.same_backing(&other.allocation)
            && self.mip == other.mip
            && (self.dimension == TextureDimension::D3
                || self.first_layer < other.first_layer + other.images.len() as u32
                    && other.first_layer < self.first_layer + self.images.len() as u32)
    }

    pub(in crate::direct3d11) fn overlaps_attachment(&self, attachment: &AttachmentState) -> bool {
        let layers = if self.dimension == TextureDimension::D3 {
            0..u32::MAX
        } else {
            self.first_layer..self.first_layer + self.images.len() as u32
        };
        attachment.overlaps_allocation(&self.allocation, self.mip, &layers)
    }
}

#[derive(Clone)]
pub struct TextureUnorderedAccessView(pub(super) Device, pub(super) Rc<TypedView>);

impl TextureUnorderedAccessView {
    pub(in crate::direct3d11) fn discard_images(&self) -> &[Image] {
        &self.1.images
    }

    pub(in crate::direct3d11) fn weak_native(&self) -> crate::direct3d11::WeakNative {
        crate::direct3d11::weak_native(&self.1)
    }

    pub fn device(&self) -> Device {
        self.0.clone()
    }

    pub fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.1, &other.1)
    }

    pub fn resource(&self) -> TextureResource {
        let allocation = self.1.allocation.clone();
        if self.dimension() == TextureDimension::D3 {
            return TextureResource::Texture3D(Texture3D(self.0.clone(), allocation));
        }
        let texture = Texture2D {
            device: self.0.clone(),
            storage: TextureStorage::Owned(allocation),
        };
        if texture.is_one_dimensional() {
            TextureResource::Texture1D(texture)
        } else {
            TextureResource::Texture2D(texture)
        }
    }

    pub fn dimension(&self) -> TextureDimension {
        self.1.dimension
    }

    pub fn mip_slice(&self) -> u32 {
        self.1.mip
    }

    pub(in crate::direct3d11) fn dimensions(&self) -> (u32, u32) {
        let image = &self.1.images[0];
        (image.width(), image.height())
    }

    pub fn format(&self) -> PixelFormat {
        self.1.images[0].format()
    }

    pub fn first_layer(&self) -> u32 {
        self.1.first_layer
    }

    pub fn layers(&self) -> u32 {
        self.1.images.len() as u32
    }

    pub(in crate::direct3d11) fn overlaps(&self, other: &Self) -> bool {
        self.1.overlaps(&other.1)
    }
}

impl Device {
    pub fn create_texture_unordered_access_view(
        &self,
        texture: &Texture2D,
        mip: u32,
    ) -> Result<TextureUnorderedAccessView> {
        self.create_texture_unordered_access_view_at_layers(texture, mip, 0..texture.array_size())
    }

    pub fn create_texture_unordered_access_view_at_layers(
        &self,
        texture: &Texture2D,
        mip: u32,
        layers: Range<u32>,
    ) -> Result<TextureUnorderedAccessView> {
        self.create_texture_unordered_access_view_with_format(texture, mip, layers, None)
    }

    pub fn create_texture_unordered_access_view_with_format(
        &self,
        texture: &Texture2D,
        mip: u32,
        layers: Range<u32>,
        format: Option<PixelFormat>,
    ) -> Result<TextureUnorderedAccessView> {
        if !self.same_object(&texture.device) || layers.end > texture.array_size() {
            return Err(Error::INVALID_ARGUMENT);
        }
        let TextureStorage::Owned(allocation) = &texture.storage else {
            return Err(Error::INVALID_ARGUMENT);
        };
        let dimension = match texture.dimension() {
            TextureDimension::D1
            | TextureDimension::D1Array
            | TextureDimension::D2
            | TextureDimension::D2Array => texture.dimension(),
            TextureDimension::Cube | TextureDimension::CubeArray => TextureDimension::D2Array,
            _ => return Err(Error::INVALID_ARGUMENT),
        };
        self.create_texture_uav(allocation, dimension, mip, layers, format)
    }

    pub fn create_volume_unordered_access_view(
        &self,
        texture: &Texture3D,
        mip: u32,
        first_slice: u32,
        slices: u32,
    ) -> Result<TextureUnorderedAccessView> {
        self.create_volume_unordered_access_view_with_format(
            texture,
            mip,
            first_slice,
            slices,
            None,
        )
    }

    pub(in crate::direct3d11) fn create_volume_unordered_access_view_with_format(
        &self,
        texture: &Texture3D,
        mip: u32,
        first_slice: u32,
        slices: u32,
        format: Option<PixelFormat>,
    ) -> Result<TextureUnorderedAccessView> {
        if !self.same_object(&texture.0) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let layers = texture.slice_range(mip, first_slice, slices)?;
        self.create_texture_uav(&texture.1, TextureDimension::D3, mip, layers, format)
    }

    fn create_texture_uav(
        &self,
        allocation: &Rc<Allocation>,
        dimension: TextureDimension,
        mip: u32,
        layers: Range<u32>,
        format: Option<PixelFormat>,
    ) -> Result<TextureUnorderedAccessView> {
        self.check_compute()?;
        if !allocation.desc.bind.contains(TextureBind::UNORDERED_ACCESS)
            || layers.is_empty()
            || mip >= allocation.desc.mip_levels
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let storage = allocation.desc.format;
        if matches!(storage, PixelFormat::Video(_)) {
            let requested = format.ok_or(Error::INVALID_ARGUMENT)?;
            let (plane, format) = allocation
                .video_view_format(requested, crate::graphics::VideoView::UnorderedAccess)?;
            if self.2.formats.texture_roles(format) & queries::FORMAT_TYPED_UAV == 0 {
                return Err(Error::UNSUPPORTED);
            }
            let first_layer = layers.start;
            let images = allocation.video_view_images(plane, format, mip..mip + 1, layers)?;
            return Ok(TextureUnorderedAccessView(
                self.clone(),
                Rc::new(TypedView {
                    allocation: allocation.clone(),
                    images,
                    dimension,
                    mip,
                    first_layer,
                }),
            ));
        }
        let format = match (allocation.typeless_color, format) {
            (None, None) => storage,
            (None, Some(format)) if storage == format => format,
            (Some(_), Some(format)) if ColorFamily::copy_compatible(storage, format) => format,
            _ => return Err(Error::INVALID_ARGUMENT),
        };
        if self.2.formats.texture_roles(format) & queries::FORMAT_TYPED_UAV == 0 {
            return Err(Error::UNSUPPORTED);
        }
        let first_layer = layers.start;
        let mut images = Vec::new();
        images
            .try_reserve_exact(layers.len())
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        for layer in layers {
            let image = allocation
                .subresource(mip, layer)
                .ok_or(Error::INVALID_ARGUMENT)?;
            images.push(
                image
                    .reinterpret(format)
                    .map_err(|_| Error::INVALID_ARGUMENT)?,
            );
        }
        Ok(TextureUnorderedAccessView(
            self.clone(),
            Rc::new(TypedView {
                allocation: allocation.clone(),
                images: images.into(),
                dimension,
                mip,
                first_layer,
            }),
        ))
    }
}

impl ImmediateContext {
    pub(in crate::direct3d11) fn check_clear_texture_uav(
        &self,
        view: &TextureUnorderedAccessView,
        clear: UavClear,
    ) -> Result<()> {
        self.check_compute()?;
        if !self.0.same_object(&view.0)
            || matches!((clear, view.format()), (UavClear::Float(_), PixelFormat::Typed(format)) if format.is_integer())
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        if view.1.images.iter().any(Image::leased) {
            return Err(Error::INVALID_CALL);
        }
        Ok(())
    }

    pub fn clear_texture_unordered_access_view_uint(
        &self,
        renderer: &mut impl Renderer,
        view: &TextureUnorderedAccessView,
        values: [u32; 4],
    ) -> Result<()> {
        self.clear_texture_uav(renderer, view, UavClear::Uint(values))
    }

    pub fn clear_texture_unordered_access_view_float(
        &self,
        renderer: &mut impl Renderer,
        view: &TextureUnorderedAccessView,
        values: [f32; 4],
    ) -> Result<()> {
        self.clear_texture_uav(renderer, view, UavClear::Float(values))
    }

    pub(in crate::direct3d11) fn clear_texture_uav(
        &self,
        renderer: &mut impl Renderer,
        view: &TextureUnorderedAccessView,
        clear: UavClear,
    ) -> Result<()> {
        self.check_submission(renderer)?;
        self.check_clear_texture_uav(view, clear)?;
        self.clear_texture_uav_rects(renderer, view, clear, &[])
    }

    pub(in crate::direct3d11) fn clear_texture_uav_rects(
        &self,
        renderer: &mut impl Renderer,
        view: &TextureUnorderedAccessView,
        clear: UavClear,
        rects: &[crate::graphics::Rect],
    ) -> Result<()> {
        self.check_submission(renderer)?;
        self.check_compute()?;
        if !self.0.same_object(&view.0) {
            return Err(Error::INVALID_ARGUMENT);
        }
        if view.1.images.iter().any(Image::leased) {
            return Err(Error::INVALID_CALL);
        }
        view.1
            .allocation
            .check_keyed_access(self.0.context_state(), true)?;
        let mut values = clear.words();
        let format = match view.format() {
            PixelFormat::Typed(format) => format,
            PixelFormat::Abgr8888 => TypedFormat::Rgba8Unorm,
            PixelFormat::Rg8Unorm => TypedFormat::Rg8Unorm,
            PixelFormat::R8Unorm => TypedFormat::R8Unorm,
            PixelFormat::A8Unorm => {
                values[0] = values[3];
                TypedFormat::R8Unorm
            }
            _ => return Err(Error::UNSUPPORTED),
        };
        let layout = format.buffer_view().ok_or(Error::UNSUPPORTED)?;
        let (pattern, words) = layout.clear_pattern(values, matches!(clear, UavClear::Float(_)));
        let predicate = self.active_predication()?;
        renderer
            .clear_modern_texture_pattern_rects(
                &view.1.images,
                &pattern[..words],
                predicate.as_ref(),
                rects,
            )
            .map_err(|error| self.0.render_error(error))
    }

    pub fn set_compute_texture_unordered_access_view(
        &self,
        slot: u32,
        view: Option<&TextureUnorderedAccessView>,
    ) -> Result<()> {
        self.check_compute()?;
        let slot = slot as usize;
        if slot >= self.uav_slots() || view.is_some_and(|view| !self.0.same_object(&view.0)) {
            return Err(Error::INVALID_ARGUMENT);
        }
        if view.is_some_and(|view| view.1.is_offered()) {
            return Err(Error::INVALID_CALL);
        }
        let mut state = self.context_state().bindings.borrow_mut();
        if let Some(view) = view {
            state.compute.texture_outputs.reserve_slot(slot)?;
            if state.om.unbind_texture(&view.1) {
                state.discard_prepared();
            }
            for previous in state.compute.texture_outputs.iter_mut() {
                if previous
                    .as_ref()
                    .is_some_and(|previous| previous.overlaps(&view.1))
                {
                    *previous = None;
                }
            }
            state.unbind_for_compute_write(&view.1);
        }
        state.compute.outputs.set(slot, None);
        state
            .compute
            .texture_outputs
            .set(slot, view.map(|view| view.1.clone()));
        Ok(())
    }

    pub fn compute_texture_unordered_access_view(
        &self,
        slot: u32,
    ) -> Option<TextureUnorderedAccessView> {
        let state = self.context_state().bindings.borrow();
        let view = state.compute.texture_outputs.get(slot as usize)?.clone()?;
        Some(TextureUnorderedAccessView(self.0.clone(), view))
    }
}
