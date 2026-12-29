use super::super::{Renderer, Result, image, software, typed};
use crate::{
    graphics::{
        Image, PixelFormat, RenderError, TypedFormat, WeakImage,
        modern::{Dispatch, Draw, StorageTexture, StorageTextureView},
    },
    shaders::dxbc::{
        AtomicTexturePages, PIXEL_STORAGE_TEXTURE_BASE, PackedTextureStore,
        STORAGE_TEXTURE_METADATA, StorageTextureFormat, StorageTextureUse, TextureComponent,
        TextureDimension,
    },
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
use wgpu::{
    StorageTextureAccess as Access, TextureFormat as W, TextureFormatFeatureFlags as Flags,
    util::DeviceExt,
};

mod atlas;
mod atomic;
pub(super) use atomic::RawCopyCache as RawAtomicTransferCache;
pub(super) use atomic::TransferCache as AtomicTransferCache;

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(in crate::webgpu) struct Format(W, StorageTextureFormat);

const ADDITIONAL_LOAD_SET: [PixelFormat; 15] = {
    use crate::graphics::TypedFormat as F;
    use PixelFormat::{Abgr8888, R8Unorm, Typed};
    [
        Typed(F::Rgba32Float),
        Typed(F::Rgba32Uint),
        Typed(F::Rgba32Sint),
        Typed(F::Rgba16Float),
        Typed(F::Rgba16Uint),
        Typed(F::Rgba16Sint),
        Abgr8888,
        Typed(F::Rgba8Uint),
        Typed(F::Rgba8Sint),
        Typed(F::R16Float),
        Typed(F::R16Uint),
        Typed(F::R16Sint),
        R8Unorm,
        Typed(F::R8Uint),
        Typed(F::R8Sint),
    ]
};

fn typed_load_format(value: PixelFormat) -> bool {
    use crate::graphics::TypedFormat as F;
    if matches!(
        value,
        PixelFormat::Typed(F::R32Float | F::R32Uint | F::R32Sint)
    ) {
        return true;
    }
    if ADDITIONAL_LOAD_SET.contains(&value) {
        return true;
    }
    match value {
        PixelFormat::Rg8Unorm | PixelFormat::A8Unorm => true,
        PixelFormat::Typed(format) => matches!(
            format,
            F::Rgba8Unorm
                | F::R8Unorm
                | F::Rgba16Unorm
                | F::Rgba16Snorm
                | F::Rg32Float
                | F::Rg32Uint
                | F::Rg32Sint
                | F::Rgb10A2Unorm
                | F::Rgb10A2Uint
                | F::Rg11B10Float
                | F::Rgba8Snorm
                | F::Rg16Float
                | F::Rg16Unorm
                | F::Rg16Snorm
                | F::Rg16Uint
                | F::Rg16Sint
                | F::Rg8Unorm
                | F::Rg8Snorm
                | F::Rg8Uint
                | F::Rg8Sint
                | F::R16Unorm
                | F::R16Snorm
                | F::R8Snorm
                | F::Bgr565Unorm
                | F::Bgra5551Unorm
                | F::Bgra4444Unorm
        ),
        _ => false,
    }
}

impl Format {
    fn select(value: PixelFormat, features: wgpu::Features) -> Option<Self> {
        let format = match value {
            PixelFormat::Abgr8888
            | PixelFormat::R8Unorm
            | PixelFormat::Rg8Unorm
            | PixelFormat::A8Unorm => W::Bgra8Unorm,
            PixelFormat::Typed(format) if format.packed16_channels().is_none() => {
                let resident = typed::Layout::resident_format(format, features)?;
                if resident.block_copy_size(None) != Some(value.bytes_per_pixel()) {
                    return None;
                }
                resident
            }
            _ => return None,
        };
        let native = match format {
            W::R32Float => "r32float",
            W::R32Uint => "r32uint",
            W::R32Sint => "r32sint",
            W::Rg32Float => "rg32float",
            W::Rg32Uint => "rg32uint",
            W::Rg32Sint => "rg32sint",
            W::Rgba32Float => "rgba32float",
            W::Rgba32Uint => "rgba32uint",
            W::Rgba32Sint => "rgba32sint",
            W::Rgba16Float => "rgba16float",
            W::Rgba16Uint => "rgba16uint",
            W::Rgba16Sint => "rgba16sint",
            W::Rgba8Uint => "rgba8uint",
            W::Rgba8Sint => "rgba8sint",
            W::Rgba8Snorm => "rgba8snorm",
            W::Bgra8Unorm if value == PixelFormat::Abgr8888 => "bgra8unorm",
            _ => "",
        };
        let flags = format.guaranteed_format_features(features).flags;
        let matches_view_format = match value {
            PixelFormat::Typed(typed_format) => typed::Layout::select(typed_format, features)
                .is_some_and(|layout| layout.format() == format),
            _ => true,
        };
        if matches_view_format && !native.is_empty() && flags.contains(Flags::STORAGE_WRITE_ONLY) {
            return Some(Self(format, StorageTextureFormat::Native(native)));
        }
        Self::buffered(value, format)
    }

    fn for_binding(
        value: PixelFormat,
        features: wgpu::Features,
        read_write_textures: bool,
        binding: StorageTextureUse,
        force_buffered: bool,
    ) -> Option<Self> {
        let format = Self::select(value, features)?;
        if binding.read && !binding.atomic() && !typed_load_format(value) {
            return None;
        }
        if force_buffered
            || binding.read
                && !binding.atomic()
                && (!read_write_textures || !format.supports(features, true))
        {
            Self::buffered(value, format.0)
        } else {
            Some(format)
        }
    }

    fn buffered(value: PixelFormat, resident: W) -> Option<Self> {
        let layout = software::ColorLayout::select(value)?;
        let widths = layout.widths;
        let channels = if value == PixelFormat::Abgr8888 {
            [2, 1, 0, 3]
        } else {
            [0, 1, 2, 3]
        };
        let bytes = value.bytes_per_pixel();
        (widths.iter().sum::<u32>() == bytes * 8).then_some(Self(
            resident,
            StorageTextureFormat::Packed(PackedTextureStore {
                kind: layout.kind as u32,
                widths,
                channels,
                bytes,
            }),
        ))
    }

    fn sparse(value: PixelFormat, resident: W) -> Option<Self> {
        let StorageTextureFormat::Packed(mut packed) = Self::buffered(value, resident)?.1 else {
            unreachable!("buffered texture format");
        };
        packed.channels = match value {
            PixelFormat::Argb8888
            | PixelFormat::Typed(TypedFormat::Bgra8Unorm | TypedFormat::Bgrx8Unorm) => [2, 1, 0, 3],
            PixelFormat::Typed(format) if format.packed16_channels().is_some() => [2, 1, 0, 3],
            _ => [0, 1, 2, 3],
        };
        Some(Self(resident, StorageTextureFormat::Sparse(packed)))
    }

    fn mandatory_load(self) -> bool {
        matches!(self.0, W::R32Float | W::R32Uint | W::R32Sint)
    }

    fn supports(self, features: wgpu::Features, read: bool) -> bool {
        if self.packed() {
            return true;
        }
        let flags = self.0.guaranteed_format_features(features).flags;
        if read {
            flags.contains(Flags::STORAGE_READ_WRITE | Flags::STORAGE_READ_ONLY)
        } else {
            flags.contains(Flags::STORAGE_WRITE_ONLY)
        }
    }

    fn component(self, features: wgpu::Features) -> TextureComponent {
        if let StorageTextureFormat::Packed(store) | StorageTextureFormat::Sparse(store) = self.1 {
            return match store.kind {
                kind if kind == software::Kind::Uint as u32 => TextureComponent::Uint,
                kind if kind == software::Kind::Sint as u32 => TextureComponent::Sint,
                _ => TextureComponent::Float,
            };
        }
        match self.0.sample_type(None, Some(features)) {
            Some(wgpu::TextureSampleType::Float { .. }) => TextureComponent::Float,
            Some(wgpu::TextureSampleType::Uint) => TextureComponent::Uint,
            Some(wgpu::TextureSampleType::Sint) => TextureComponent::Sint,
            _ => unreachable!("color storage texture format"),
        }
    }

    fn packed(self) -> bool {
        matches!(
            self.1,
            StorageTextureFormat::Packed(_) | StorageTextureFormat::Sparse(_)
        )
    }

    fn ordered_atomic(self, features: wgpu::Features) -> Option<Self> {
        match self.1 {
            StorageTextureFormat::Native(format)
                if matches!(self.0, W::R32Uint | W::R32Sint) && self.supports(features, true) =>
            {
                Some(Self(self.0, StorageTextureFormat::OrderedAtomic(format)))
            }
            StorageTextureFormat::Native("r32float") if self.supports(features, true) => {
                // DXBC float exchange operates on the bits, including NaN payloads.
                Some(Self(self.0, StorageTextureFormat::OrderedAtomic("r32uint")))
            }
            _ => None,
        }
    }

    fn storage_format(self) -> W {
        match self.1 {
            StorageTextureFormat::OrderedAtomic("r32uint")
            | StorageTextureFormat::Shared {
                format: "r32uint",
                ordered: true,
                ..
            } => W::R32Uint,
            _ => self.0,
        }
    }

    fn shared_slot(self) -> Option<usize> {
        match self.1 {
            StorageTextureFormat::Shared { slot, .. } => Some(usize::from(slot)),
            _ => None,
        }
    }

    fn share(self, slot: usize) -> Self {
        let (format, ordered) = match self.1 {
            StorageTextureFormat::Native(format) => (format, false),
            StorageTextureFormat::OrderedAtomic(format) => (format, true),
            _ => unreachable!("storage texture selected for sharing"),
        };
        Self(
            self.0,
            StorageTextureFormat::Shared {
                format,
                slot: slot as u8,
                ordered,
            },
        )
    }

    fn needs_shadow(self, dimension: TextureDimension) -> bool {
        !matches!(dimension, TextureDimension::D1 | TextureDimension::D2)
            || self.storage_format() != self.0
    }

    fn buffer_texel_bytes(self, binding: StorageTextureUse) -> Option<u32> {
        if binding.dimensions_only() {
            return None;
        }
        match self.1 {
            StorageTextureFormat::Packed(store) => Some(store.bytes),
            StorageTextureFormat::Sparse(_) => None,
            StorageTextureFormat::Native(_) if binding.atomic() => Some(4),
            _ => None,
        }
    }

    pub(in crate::webgpu) fn wgsl(self) -> StorageTextureFormat {
        self.1
    }
}

pub(in crate::webgpu) fn support(value: PixelFormat, features: wgpu::Features, read: bool) -> bool {
    (!read || typed_load_format(value))
        && Format::select(value, features).is_some_and(|format| {
            format.supports(features, read) || read && Format::buffered(value, format.0).is_some()
        })
}

pub(in crate::webgpu) fn supports_additional_loads(features: wgpu::Features) -> bool {
    ADDITIONAL_LOAD_SET
        .into_iter()
        .all(|format| support(format, features, true))
}

use crate::shaders::dxbc::{UAV_SLOTS, storage_texture_binding, storage_texture_metadata_slots};

type Formats = [Option<Format>; UAV_SLOTS];

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(in crate::webgpu) struct Layout {
    pub formats: Formats,
    pub atomic_groups: AtomicTexturePages,
    dimensions: u64,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            formats: [None; UAV_SLOTS],
            atomic_groups: [None; UAV_SLOTS],
            dimensions: 0,
        }
    }
}

impl Layout {
    pub(in crate::webgpu) fn uses_packed_color_codec(&self) -> bool {
        self.formats.iter().zip(self.atomic_groups).any(|(&format, group)| {
            group.is_some()
                && matches!(format, Some(Format(_, StorageTextureFormat::Packed(store) | StorageTextureFormat::Sparse(store))) if !store.single_component_word())
        })
    }

    pub(in crate::webgpu) fn uses_ordered_atomics(&self) -> bool {
        uses_ordered_atomics(&self.formats)
    }
}

fn uses_ordered_atomics(formats: &Formats) -> bool {
    formats.iter().flatten().any(|format| {
        matches!(
            format.1,
            StorageTextureFormat::OrderedAtomic(_)
                | StorageTextureFormat::Shared { ordered: true, .. }
        )
    })
}

fn uses_shared_textures(formats: &Formats) -> bool {
    formats
        .iter()
        .flatten()
        .any(|format| format.shared_slot().is_some())
}

pub(super) struct Bindings {
    pub(super) group: wgpu::BindGroup,
    pub(super) resources: Resources,
}

pub(in crate::webgpu) struct Resources {
    images: [Vec<u64>; UAV_SLOTS],
    views: Vec<(u32, wgpu::TextureView)>,
    metadata: Option<wgpu::Buffer>,
    layers: Vec<Rc<Transfer>>,
    atomics: Option<atomic::Arena>,
    atlas_origins: Option<Box<atlas::Origins>>,
}

impl Resources {
    pub(in crate::webgpu) fn entries(
        &self,
        base: u32,
    ) -> impl Iterator<Item = wgpu::BindGroupEntry<'_>> {
        self.views
            .iter()
            .map(move |(slot, gpu)| wgpu::BindGroupEntry {
                binding: storage_texture_binding(base, *slot),
                resource: wgpu::BindingResource::TextureView(gpu),
            })
            .chain(self.metadata.iter().map(|buffer| wgpu::BindGroupEntry {
                binding: STORAGE_TEXTURE_METADATA,
                resource: buffer.as_entire_binding(),
            }))
            .chain(self.atomics.iter().flat_map(atomic::Arena::entries))
    }

    pub(in crate::webgpu) fn uses_image(&self, id: u64) -> bool {
        self.images.iter().any(|images| images.contains(&id))
    }

    pub(in crate::webgpu) fn images(&self) -> impl Iterator<Item = u64> + '_ {
        self.images.iter().flatten().copied()
    }

    pub(super) fn transfers(&self) -> bool {
        !self.layers.is_empty() || self.atomics.is_some()
    }

    pub(super) fn scratch_bytes(&self) -> u64 {
        self.layers
            .iter()
            .map(|layer| layer.scratch_bytes())
            .chain(self.atomics.iter().map(atomic::Arena::scratch_bytes))
            .chain(self.metadata.iter().map(wgpu::Buffer::size))
            .sum()
    }

    pub(in crate::webgpu) fn copy_in(&self, encoder: &mut wgpu::CommandEncoder) {
        self.copy_in_from(encoder, None);
    }

    pub(in crate::webgpu) fn copy_in_ordered(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        renderer: &Renderer,
    ) {
        self.copy_in_from(encoder, Some(renderer));
    }

    fn copy_in_from(&self, encoder: &mut wgpu::CommandEncoder, renderer: Option<&Renderer>) {
        for transfer in &self.layers {
            transfer.copy(encoder, true, renderer);
        }
        if let Some(atomic) = &self.atomics {
            atomic.copy(encoder, true);
        }
    }

    pub(in crate::webgpu) fn copy_out(&self, encoder: &mut wgpu::CommandEncoder) {
        for transfer in &self.layers {
            if transfer.writes != TransferWrites::Uniform(false) {
                transfer.copy(encoder, false, None);
            }
        }
        if let Some(atomic) = &self.atomics {
            atomic.copy(encoder, false);
        }
    }

    pub(in crate::webgpu) fn has_ordered_residents(&self, renderer: &Renderer) -> bool {
        self.layers.iter().all(|transfer| {
            transfer
                .versions
                .iter()
                .zip(&transfer.planes)
                .all(|(layer, plane)| layer.resident_revision(renderer, plane).is_some())
        })
    }

    pub(super) fn publish_sparse_pages(&self, renderer: &mut Renderer) {
        if let Some(atomic) = &self.atomics {
            atomic.publish(renderer);
        }
    }

    pub(in crate::webgpu) fn publish_ordered_layers(&self, renderer: &mut Renderer) {
        self.publish_sparse_pages(renderer);
        for transfer in &self.layers {
            for (layer, plane) in transfer.versions.iter().zip(&transfer.planes) {
                layer
                    .shadow_revision
                    .set(layer.resident_revision(renderer, plane));
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Slots {
    group: u32,
    binding_base: u32,
    reserved_textures: u32,
    force_buffered: u64,
}

impl Slots {
    const COMPUTE: Self = Self {
        group: crate::shaders::dxbc::STORAGE_TEXTURE_GROUP,
        binding_base: 0,
        reserved_textures: 0,
        force_buffered: 0,
    };
}

pub(in crate::webgpu) struct Inputs<'a> {
    formats: Formats,
    views: [Option<StorageTexture<'a>>; UAV_SLOTS],
    textures: u32,
    atomics: atomic::Plan,
    sparse: atomic::SparsePlan,
    dimensions: u64,
    atlas_origins: Option<Box<atlas::Origins>>,
}

#[derive(Clone, Copy)]
enum TexturePacking {
    Layers,
    PaddedLayers,
    Spatial,
}

#[derive(Default)]
struct PackedAtlas {
    bytes: u64,
    origins: Option<Box<atlas::Origins>>,
}

type LayoutEstimate<'views, 'callback> = dyn Fn(&Inputs<'views>) -> Option<u64> + 'callback;

impl<'a> Inputs<'a> {
    pub(super) fn new(renderer: &Renderer, dispatch: &Dispatch<'a>) -> Result<Self> {
        Self::for_compute(renderer, dispatch, None)
    }

    pub(super) fn new_fallback(
        renderer: &Renderer,
        dispatch: &Dispatch<'a>,
        estimate: impl Fn(&Self) -> Option<u64>,
    ) -> Result<Self> {
        Self::for_compute(renderer, dispatch, Some(&estimate))
    }

    fn for_compute(
        renderer: &Renderer,
        dispatch: &Dispatch<'a>,
        estimate: Option<&LayoutEstimate<'a, '_>>,
    ) -> Result<Self> {
        Self::prepare(
            renderer,
            dispatch.shader.storage_textures(),
            |slot| dispatch.storage_textures.get(slot).copied().flatten(),
            dispatch
                .textures
                .iter()
                .flatten()
                .flat_map(|view| view.levels.iter()),
            Slots::COMPUTE,
            estimate,
        )
    }

    pub(in crate::webgpu) fn for_pixel(
        renderer: &Renderer,
        draw: &Draw<'a>,
        group: u32,
    ) -> Result<Self> {
        Self::pixel(
            renderer,
            draw,
            &draw.pipeline.pixel_storage_textures,
            group,
            0,
            None,
        )
    }

    pub(in crate::webgpu) fn for_pixel_fallback(
        renderer: &Renderer,
        draw: &Draw<'a>,
        group: u32,
        reserved_textures: u32,
        fits: impl Fn(&Self) -> bool,
    ) -> Result<Self> {
        let estimate = |inputs: &Self| fits(inputs).then_some(0);
        Self::pixel(
            renderer,
            draw,
            &draw.pipeline.pixel_storage_textures,
            group,
            reserved_textures,
            Some(&estimate),
        )
    }

    pub(super) fn for_expanded(
        renderer: &Renderer,
        draw: &Draw<'a>,
        bindings: &[StorageTextureUse],
    ) -> Result<Self> {
        Self::pixel(
            renderer,
            draw,
            bindings,
            crate::shaders::dxbc::EXTENDED_STAGE_UAV_GROUP,
            0,
            None,
        )
    }

    fn pixel(
        renderer: &Renderer,
        draw: &Draw<'a>,
        bindings: &[StorageTextureUse],
        group: u32,
        reserved_textures: u32,
        estimate: Option<&LayoutEstimate<'a, '_>>,
    ) -> Result<Self> {
        Self::prepare(
            renderer,
            bindings,
            |slot| {
                draw.pixel_storage_textures
                    .get(slot)
                    .and_then(Option::as_ref)
                    .map(StorageTextureView::as_storage_texture)
            },
            draw.attachments()
                .chain(draw.textures.iter().flat_map(|slots| {
                    slots
                        .iter()
                        .flatten()
                        .flat_map(|texture| texture.levels.iter())
                }))
                .chain(draw.geometry.iter().flat_map(|geometry| {
                    geometry
                        .resources
                        .textures
                        .iter()
                        .flatten()
                        .flat_map(|texture| texture.levels.iter())
                }))
                .chain(draw.tessellation.iter().flat_map(|tessellation| {
                    [
                        tessellation.hull_resources.textures,
                        tessellation.domain_resources.textures,
                    ]
                    .into_iter()
                    .flat_map(|slots| {
                        slots
                            .iter()
                            .flatten()
                            .flat_map(|texture| texture.levels.iter())
                    })
                })),
            Slots {
                group,
                binding_base: PIXEL_STORAGE_TEXTURE_BASE,
                reserved_textures,
                force_buffered: software::fenced_preraster_texture_slots(draw)
                    | draw.pipeline.rasterizer_ordered_uavs(),
            },
            estimate,
        )
    }

    pub(in crate::webgpu) fn layout(&self) -> Layout {
        Layout {
            formats: self.formats,
            atomic_groups: self.atomics.groups,
            dimensions: self.dimensions,
        }
    }

    pub(in crate::webgpu) fn storage_texture_count(&self) -> u32 {
        self.textures
    }

    pub(in crate::webgpu) fn atomic_buffer_count(&self) -> u32 {
        self.atomics.count()
    }

    pub(super) fn large_atomic_staging(&self) -> bool {
        self.atomics.bytes() > super::super::D3D11_MIN_ATOMIC_WINDOW_BYTES
    }

    pub(in crate::webgpu) fn uniform_count(&self) -> u32 {
        u32::from(
            self.atomic_buffer_count() != 0
                || self.dimensions != 0
                || uses_shared_textures(&self.formats),
        )
    }

    pub(in crate::webgpu) fn uses_ordered_atomics(&self) -> bool {
        uses_ordered_atomics(&self.formats)
    }

    fn prepare(
        renderer: &Renderer,
        bindings: &[StorageTextureUse],
        view_at: impl Fn(usize) -> Option<StorageTexture<'a>>,
        read_images: impl Iterator<Item = &'a Image>,
        slots: Slots,
        estimate: Option<&LayoutEstimate<'a, '_>>,
    ) -> Result<Self> {
        let mut inputs = Self {
            formats: [None; UAV_SLOTS],
            views: [None; UAV_SLOTS],
            textures: 0,
            atomics: atomic::Plan::default(),
            sparse: atomic::SparsePlan::default(),
            dimensions: 0,
            atlas_origins: None,
        };
        let features = renderer.device.features();
        let mut alternatives = [None; UAV_SLOTS];
        let mut ids = std::collections::HashSet::new();
        let mut sparse_slots = 0u64;
        for &binding in bindings {
            let slot = binding.slot as usize;
            let Some(view) = view_at(slot) else {
                continue;
            };
            let head = view.images.first().ok_or(RenderError::InvalidCall)?;
            if binding.dimension != view.dimension
                || view.images.is_empty()
                || matches!(view.dimension, TextureDimension::D1 | TextureDimension::D2)
                    && view.images.len() != 1
            {
                return Err(RenderError::InvalidCall);
            }
            let value = head.format();
            let force_buffered = slots.force_buffered & (1 << slot) != 0;
            let mut format = Format::for_binding(
                value,
                features,
                renderer.read_write_storage_textures,
                binding,
                force_buffered,
            )
            .ok_or(RenderError::Unsupported)?;
            if format.component(features) != binding.component {
                return Err(RenderError::InvalidCall);
            }
            let layered_limit = match view.dimension {
                TextureDimension::D1Array | TextureDimension::D2Array => {
                    renderer.limits.max_texture_array_layers
                }
                TextureDimension::D3 => renderer.limits.max_texture_dimension_3d,
                _ => 1,
            };
            if view.images.len() > layered_limit as usize
                || view.dimension == TextureDimension::D3
                    && head.width().max(head.height()) > layered_limit
                || storage_texture_binding(slots.binding_base, binding.slot)
                    >= renderer.limits.max_bindings_per_bind_group
                || renderer.limits.max_bind_groups <= slots.group
            {
                return Err(RenderError::Unsupported);
            }
            if binding.dimensions_only() {
                inputs.dimensions |= 1 << slot;
            } else if head.tiled_resource().is_some() {
                if binding.atomic() && !format.mandatory_load() {
                    return Err(RenderError::Unsupported);
                }
                format = Format::sparse(value, format.0).ok_or(RenderError::Unsupported)?;
                sparse_slots |= 1 << slot;
            } else if let Some(bytes) = format.buffer_texel_bytes(binding) {
                if binding.atomic() && !format.mandatory_load()
                    || !binding.atomic() && !format.supports(features, binding.read)
                {
                    return Err(RenderError::Unsupported);
                }
                if estimate.is_some() {
                    if !force_buffered && renderer.read_write_storage_textures && binding.atomic() {
                        alternatives[slot] = format.ordered_atomic(features);
                    }
                } else {
                    inputs
                        .atomics
                        .add(slot, view, bytes, renderer.atomic_storage_binding_size)?;
                }
            } else {
                if binding.read && !renderer.read_write_storage_textures
                    || !format.supports(features, binding.read)
                {
                    return Err(RenderError::Unsupported);
                }
                inputs.textures += 1;
                if estimate.is_some() {
                    alternatives[slot] = Format::buffered(value, format.0)
                        .filter(|format| format.supports(features, binding.read));
                }
            }
            ids.try_reserve(view.images.len())
                .map_err(|_| RenderError::OutOfMemory)?;
            for image in view.images {
                if image.sample_count() != 1
                    || image.format() != head.format()
                    || image.bounds() != head.bounds()
                    || image.tiled_resource().is_some() != head.tiled_resource().is_some()
                    || !ids.insert(image.id())
                {
                    return Err(RenderError::InvalidCall);
                }
                if image.leased() {
                    return Err(RenderError::WouldBlock);
                }
            }
            inputs.formats[slot] = Some(format);
            inputs.views[slot] = Some(view);
        }
        inputs.sparse = atomic::SparsePlan::new(
            &inputs.views,
            bindings,
            sparse_slots,
            renderer.atomic_storage_binding_size,
        )?;
        if let Some(estimate) = estimate {
            let texture_limit = renderer
                .limits
                .max_storage_textures_per_shader_stage
                .saturating_sub(slots.reserved_textures);
            inputs.select_formats(renderer, bindings, alternatives, texture_limit, estimate)?;
        } else if sparse_slots != 0 {
            inputs.atomics = atomic::Plan::with_sparse(&inputs.sparse);
            for binding in bindings {
                let slot = binding.slot as usize;
                if let Some(bytes) =
                    inputs.formats[slot].and_then(|format| format.buffer_texel_bytes(*binding))
                {
                    inputs.atomics.add(
                        slot,
                        inputs.views[slot].unwrap(),
                        bytes,
                        renderer.atomic_storage_binding_size,
                    )?;
                }
            }
        }
        if inputs.uniform_count() != 0
            && STORAGE_TEXTURE_METADATA >= renderer.limits.max_bindings_per_bind_group
        {
            return Err(RenderError::Unsupported);
        }
        if !ids.is_empty()
            && read_images
                .into_iter()
                .any(|image| ids.contains(&image.id()))
        {
            return Err(RenderError::InvalidCall);
        }
        Ok(inputs)
    }

    fn select_formats(
        &mut self,
        renderer: &Renderer,
        bindings: &[StorageTextureUse],
        alternatives: Formats,
        texture_limit: u32,
        estimate: &LayoutEstimate<'a, '_>,
    ) -> Result<()> {
        let normal = self.formats;
        let masks = self.format_candidates(
            &alternatives,
            bindings,
            renderer.atomic_storage_binding_size,
        );
        let pack_buffers =
            |formats: &Formats, exact: bool, share: bool| -> Result<(atomic::Plan, u32)> {
                let mut textures = 0;
                let requests: Vec<_> = bindings
                    .iter()
                    .filter_map(|binding| {
                        let slot = binding.slot as usize;
                        let format = formats[slot].filter(|format| {
                            !binding.dimensions_only()
                                && !matches!(format.1, StorageTextureFormat::Sparse(_))
                        })?;
                        if let Some(bytes) = format.buffer_texel_bytes(*binding) {
                            Some((slot, self.views[slot].unwrap(), bytes))
                        } else {
                            textures += 1;
                            None
                        }
                    })
                    .collect();
                if !share && textures > texture_limit {
                    return Err(RenderError::Unsupported);
                }
                let limit = renderer.atomic_storage_binding_size;
                let buffers = if exact {
                    atomic::Plan::exact(requests.into_iter(), limit, &self.sparse)?
                } else {
                    let mut buffers = atomic::Plan::with_sparse(&self.sparse);
                    for (slot, view, bytes) in requests {
                        buffers.add(slot, view, bytes, limit)?;
                    }
                    buffers
                };
                Ok((buffers, textures))
            };
        // Keep the first viable tier for cheap layouts. A multi-bank plan can
        // require more staging traffic than a shared native texture.
        let mut best = None;
        for packing in [
            None,
            Some(TexturePacking::Layers),
            Some(TexturePacking::PaddedLayers),
            Some(TexturePacking::Spatial),
        ] {
            let share = packing.is_some();
            if share && !renderer.read_write_storage_textures {
                break;
            }
            for &mask in &masks {
                let formats = std::array::from_fn(|slot| {
                    if mask & (1 << slot) == 0 {
                        normal[slot]
                    } else {
                        alternatives[slot]
                    }
                });
                let ordered = uses_ordered_atomics(&formats);
                if best.as_ref().is_none_or(
                    |(score, _, _, _, _): &((bool, u64, u64, u32), _, _, _, _)| !ordered || score.0,
                ) {
                    for exact in [false, true] {
                        let Ok((buffers, mut textures)) = pack_buffers(&formats, exact, share)
                        else {
                            continue;
                        };
                        let mut formats = formats;
                        let atlas = packing
                            .map(|packing| {
                                self.share_texture_slots(
                                    renderer,
                                    &mut formats,
                                    &buffers.groups,
                                    &mut textures,
                                    texture_limit,
                                    packing,
                                )
                            })
                            .unwrap_or_default();
                        self.formats = formats;
                        self.textures = textures;
                        self.atomics = buffers;
                        if self.textures <= texture_limit
                            && self.validate_budget(renderer, 0, 0).is_ok()
                            && let Some(extra_transfer_bytes) = estimate(self)
                        {
                            let (transfer_bytes, scratch_bytes) =
                                self.transfer_cost(bindings, atlas.bytes);
                            let score = (
                                ordered,
                                transfer_bytes + extra_transfer_bytes,
                                scratch_bytes,
                                self.atomics.count(),
                            );
                            if best
                                .as_ref()
                                .is_none_or(|(previous, _, _, _, _)| score < *previous)
                            {
                                best = Some((
                                    score,
                                    formats,
                                    textures,
                                    std::mem::take(&mut self.atomics),
                                    atlas.origins,
                                ));
                            }
                            break;
                        }
                    }
                }
            }
            if best.as_ref().is_some_and(|(_, _, _, banks, _)| {
                banks.count() <= 1 && banks.bytes() <= super::super::D3D11_MIN_ATOMIC_WINDOW_BYTES
            }) {
                break;
            }
        }
        let (_, formats, textures, buffers, origins) = best.ok_or(RenderError::Unsupported)?;
        self.formats = formats;
        self.textures = textures;
        self.atomics = buffers;
        self.atlas_origins = origins;
        Ok(())
    }

    fn transfer_cost(&self, bindings: &[StorageTextureUse], atlas_bytes: u64) -> (u64, u64) {
        let mut transfer_bytes = 0;
        let mut scratch_bytes = self.atomics.bytes() + atlas_bytes;
        for binding in bindings.iter().filter(|binding| !binding.dimensions_only()) {
            let slot = binding.slot as usize;
            let Some((format, view)) = self.formats[slot].zip(self.views[slot]) else {
                continue;
            };
            let buffered = self.atomics.groups[slot].is_some();
            let shared = format.shared_slot().is_some();
            let shadowed = format.needs_shadow(view.dimension);
            if buffered || shared || shadowed {
                let image = &view.images[0];
                let bytes = u64::from(image.width())
                    * u64::from(image.height())
                    * view.images.len() as u64
                    * u64::from(image.format().bytes_per_pixel());
                transfer_bytes += bytes * (1 + u64::from(binding.write));
                if !buffered && !shared {
                    scratch_bytes += bytes;
                }
            }
        }
        (transfer_bytes, scratch_bytes)
    }

    fn format_candidates(
        &self,
        alternatives: &Formats,
        bindings: &[StorageTextureUse],
        limit: u64,
    ) -> Vec<u64> {
        let mask = alternatives
            .iter()
            .enumerate()
            .fold(0u64, |mask, (slot, view)| {
                mask | (u64::from(view.is_some()) << slot)
            });
        if mask.count_ones() <= 8 {
            return std::iter::successors(Some(mask), |&mask_left| {
                (mask_left != 0).then(|| (mask_left - 1) & mask)
            })
            .collect();
        }

        // The two budgets can be tight at the same time. Try moving small
        // images into buffers and moving large buffers back into textures.
        let mut to_buffers = Vec::new();
        let mut to_textures = Vec::new();
        for &binding in bindings {
            let slot = binding.slot as usize;
            let Some((current, alternative)) = self.formats[slot].zip(alternatives[slot]) else {
                continue;
            };
            let view = self.views[slot].unwrap();
            if let Some(bytes) = alternative.buffer_texel_bytes(binding) {
                let bytes = atomic::storage_bytes(view, bytes, limit).unwrap_or(u64::MAX);
                to_buffers.push((bytes, slot));
            } else if let Some(bytes) = current.buffer_texel_bytes(binding) {
                let bytes = atomic::storage_bytes(view, bytes, limit).unwrap_or(u64::MAX);
                to_textures.push((std::cmp::Reverse(bytes), slot));
            }
        }
        to_buffers.sort_unstable();
        to_textures.sort_unstable();
        let to_buffers: Vec<_> = std::iter::once(0)
            .chain(to_buffers.into_iter().scan(0, |mask, (_, slot)| {
                *mask |= 1 << slot;
                Some(*mask)
            }))
            .collect();
        std::iter::once(0)
            .chain(to_textures.into_iter().scan(0, |mask, (_, slot)| {
                *mask |= 1 << slot;
                Some(*mask)
            }))
            .flat_map(|textures| to_buffers.iter().map(move |buffers| textures | buffers))
            .collect()
    }

    fn share_texture_slots(
        &self,
        renderer: &Renderer,
        formats: &mut Formats,
        buffers: &AtomicTexturePages,
        textures: &mut u32,
        limit: u32,
        packing: TexturePacking,
    ) -> PackedAtlas {
        let merges = textures.saturating_sub(limit);
        if merges == 0 {
            return PackedAtlas::default();
        }
        let layer_limit = renderer.limits.max_texture_array_layers as usize;
        let features = renderer.device.features();
        let candidate = |slot: usize, format: Format| {
            self.dimensions & (1 << slot) == 0
                && buffers[slot].is_none()
                && self.views[slot].unwrap().images.len() <= layer_limit
                && format
                    .storage_format()
                    .guaranteed_format_features(features)
                    .flags
                    .contains(Flags::STORAGE_READ_WRITE)
        };
        if !matches!(packing, TexturePacking::Layers) {
            let views = std::array::from_fn(|slot| {
                let format = formats[slot].filter(|&format| candidate(slot, format))?;
                let images = self.views[slot].unwrap().images;
                let image = &images[0];
                Some(atlas::View {
                    format: (format.0, format.storage_format()),
                    width: image.width(),
                    height: image.height(),
                    layers: images.len(),
                    texel_bytes: image.format().bytes_per_pixel(),
                })
            });
            let packed = if matches!(packing, TexturePacking::Spatial) {
                let size = renderer.limits.max_texture_dimension_2d;
                atlas::pack_spatial(&views, [size, size, layer_limit as u32], merges)
                    .map(|(bytes, groups, origins)| (bytes, groups, Some(Box::new(origins))))
            } else {
                atlas::pack(&views, layer_limit, merges)
                    .map(|(bytes, groups)| (bytes, groups, None))
            };
            let Some((bytes, groups, origins)) = packed else {
                return PackedAtlas::default();
            };
            for group in groups {
                let owner = group.trailing_zeros() as usize;
                for (slot, format) in formats.iter_mut().enumerate() {
                    if group & (1 << slot) != 0 {
                        *format = format.map(|format| format.share(owner));
                    }
                }
            }
            *textures -= merges;
            return PackedAtlas { bytes, origins };
        }
        let mut bytes = 0;
        let mut classified = 0u64;
        for first in 0..formats.len() {
            if *textures <= limit {
                break;
            }
            if classified & (1 << first) != 0 {
                continue;
            }
            let Some(format) = formats[first].filter(|&format| candidate(first, format)) else {
                continue;
            };
            let head = &self.views[first].unwrap().images[0];
            let extent = head.bounds();
            let mut members = vec![first];
            classified |= 1 << first;
            for (slot, next) in formats.iter().enumerate().skip(first + 1) {
                if classified & (1 << slot) == 0
                    && next.is_some_and(|next| {
                        candidate(slot, next)
                            && next.0 == format.0
                            && next.storage_format() == format.storage_format()
                    })
                    && self.views[slot].unwrap().images[0].bounds() == extent
                {
                    members.push(slot);
                    classified |= 1 << slot;
                }
            }
            if members.len() < 2 {
                continue;
            }
            let layers: Vec<_> = members
                .iter()
                .map(|&slot| self.views[slot].unwrap().images.len())
                .collect();
            let groups = if layers.iter().sum::<usize>() <= layer_limit {
                vec![0; members.len()]
            } else {
                let Some(groups) = atomic::pack_layers(&layers, layer_limit) else {
                    continue;
                };
                groups
            };
            for group in 0..members.len() {
                if *textures <= limit {
                    break;
                }
                let mut slots = members
                    .iter()
                    .copied()
                    .zip(&groups)
                    .filter_map(|(slot, &assigned)| (assigned == group).then_some(slot));
                let Some(owner) = slots.next() else { continue };
                let owner_images = self.views[owner].unwrap().images;
                let mut layers = owner_images.len();
                let mut width = owner_images[0].width();
                let mut height = owner_images[0].height();
                for slot in slots.take((*textures - limit) as usize) {
                    let images = self.views[slot].unwrap().images;
                    width = width.max(images[0].width());
                    height = height.max(images[0].height());
                    layers += images.len();
                    formats[slot] = Some(formats[slot].unwrap().share(owner));
                    *textures -= 1;
                }
                if layers != owner_images.len() {
                    formats[owner] = Some(formats[owner].unwrap().share(owner));
                    bytes += layers as u64
                        * u64::from(width)
                        * u64::from(height)
                        * u64::from(head.format().bytes_per_pixel());
                }
            }
        }
        PackedAtlas {
            bytes,
            origins: None,
        }
    }

    pub(in crate::webgpu) fn validate_budget(
        &self,
        renderer: &Renderer,
        storage: u32,
        uniforms: u32,
    ) -> Result<()> {
        if self.storage_texture_count() > renderer.limits.max_storage_textures_per_shader_stage
            || storage + self.atomic_buffer_count()
                > renderer.limits.max_storage_buffers_per_shader_stage
            || uniforms + self.uniform_count()
                > renderer.limits.max_uniform_buffers_per_shader_stage
        {
            return Err(RenderError::Unsupported);
        }
        Ok(())
    }

    pub(in crate::webgpu) fn images(&self) -> impl Iterator<Item = &'a Image> + '_ {
        self.views
            .iter()
            .enumerate()
            .filter_map(|(slot, view)| {
                (self.dimensions & (1 << slot) == 0)
                    .then_some(view.as_ref())
                    .flatten()
            })
            .flat_map(|view| view.images.iter())
            .filter(|image| image.tiled_resource().is_none())
    }

    pub(super) fn matches(&self, binding: &Bindings) -> bool {
        self.matches_resources(&binding.resources)
    }

    pub(in crate::webgpu) fn matches_resources(&self, resources: &Resources) -> bool {
        self.sparse.sizes.is_empty()
            && self.atlas_origins == resources.atlas_origins
            && self
                .views
                .iter()
                .zip(&resources.images)
                .all(|(view, previous)| {
                    view.iter()
                        .flat_map(|view| view.images)
                        .map(Image::id)
                        .eq(previous.iter().copied())
                })
    }

    pub(super) fn bind(
        &self,
        renderer: &mut Renderer,
        layout: &wgpu::BindGroupLayout,
        shader: &crate::shaders::dxbc::ComputeShader,
    ) -> Result<Bindings> {
        let resources = self.resources(renderer, shader.storage_textures())?;
        let entries: Vec<_> = resources.entries(Slots::COMPUTE.binding_base).collect();
        let group = renderer
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Direct3D compute typed unordered access textures"),
                layout,
                entries: &entries,
            });
        Ok(Bindings { group, resources })
    }

    pub(in crate::webgpu) fn resources(
        &self,
        renderer: &mut Renderer,
        bindings: &[StorageTextureUse],
    ) -> Result<Resources> {
        self.prepare_resources(renderer, bindings, false)
    }

    pub(in crate::webgpu) fn draw_resources(
        &self,
        renderer: &mut Renderer,
        bindings: &[StorageTextureUse],
    ) -> Result<Resources> {
        let ordered = self.uses_ordered_atomics() || uses_shared_textures(&self.formats);
        let cache = &renderer.software.ordered_transfers;
        if ordered {
            cache.retain_for(self);
        }
        self.prepare_resources(renderer, bindings, ordered)
    }

    fn prepare_resources(
        &self,
        renderer: &mut Renderer,
        bindings: &[StorageTextureUse],
        ordered: bool,
    ) -> Result<Resources> {
        let mut layers = Vec::new();
        let mut metadata: atomic::Metadata = [[0; 4]; UAV_SLOTS * 2];
        let atomics = (self.atomic_buffer_count() != 0)
            .then(|| {
                atomic::Arena::new(
                    renderer,
                    (&self.atomics, &self.sparse),
                    &self.views,
                    bindings,
                    &mut metadata,
                )
            })
            .transpose()?;
        let ordered = ordered.then_some(&renderer.software.ordered_transfers);
        let mut views = Vec::new();
        for binding in bindings {
            let slot = binding.slot as usize;
            let Some(view) = self.views[slot] else {
                continue;
            };
            if binding.dimensions_only() {
                let image = &view.images[0];
                metadata[slot * 2] = [image.width(), image.height(), view.images.len() as u32, 0];
                continue;
            }
            if self.atomics.groups[slot].is_some() {
                continue;
            }
            let format = self.formats[slot].unwrap();
            if let Some(owner) = format.shared_slot() {
                if owner == slot {
                    let members = bindings.iter().filter_map(|member| {
                        let member_slot = member.slot as usize;
                        (self.formats[member_slot].and_then(Format::shared_slot) == Some(slot))
                            .then(|| {
                                (
                                    member_slot,
                                    member.write,
                                    self.views[member_slot].unwrap().images,
                                )
                            })
                    });
                    let mut images = Vec::new();
                    let mut origins = Vec::new();
                    let mut any_write = false;
                    let mut any_read_only = false;
                    for (member_slot, write, logical) in members.clone() {
                        metadata[member_slot * 2] = [
                            logical[0].width(),
                            logical[0].height(),
                            logical.len() as u32,
                            0,
                        ];
                        let [x, y, z] = if let Some(origins) = &self.atlas_origins {
                            origins[member_slot]
                        } else {
                            [0, 0, images.len() as u32]
                        };
                        metadata[member_slot * 2 + 1] = [x, y, z, 0];
                        if self.atlas_origins.is_some() {
                            origins.extend((0..logical.len() as u32).map(|layer| wgpu::Origin3d {
                                x,
                                y,
                                z: z + layer,
                            }));
                        }
                        images.extend_from_slice(logical);
                        any_write |= write;
                        any_read_only |= !write;
                    }
                    let writes = if any_write && any_read_only {
                        TransferWrites::Mixed(
                            members
                                .flat_map(|(_, write, images)| {
                                    std::iter::repeat_n(write, images.len())
                                })
                                .collect(),
                        )
                    } else {
                        TransferWrites::Uniform(any_write)
                    };
                    let array = StorageTexture {
                        images: &images,
                        dimension: TextureDimension::D2Array,
                    };
                    let transfer = match ordered {
                        Some(cache) => {
                            cache.layer(renderer, slot, array, format, writes, &origins)?
                        }
                        None => Rc::new(Transfer::new(
                            renderer, array, format, writes, &origins, false,
                        )?),
                    };
                    let gpu = transfer.combined.create_view(&wgpu::TextureViewDescriptor {
                        dimension: Some(wgpu::TextureViewDimension::D2Array),
                        ..Default::default()
                    });
                    views.push((binding.slot, gpu));
                    layers.push(transfer);
                }
                continue;
            }
            let gpu = if !format.needs_shadow(view.dimension) {
                renderer.images[&view.images[0].id()].gpu.view.clone()
            } else {
                let writes = TransferWrites::Uniform(binding.write);
                let transfer = match ordered {
                    Some(cache) if matches!(format.1, StorageTextureFormat::OrderedAtomic(_)) => {
                        cache.layer(renderer, slot, view, format, writes, &[])?
                    }
                    _ => Rc::new(Transfer::new(renderer, view, format, writes, &[], false)?),
                };
                let gpu = transfer.combined.create_view(&wgpu::TextureViewDescriptor {
                    dimension: Some(view_dimension(view.dimension)),
                    ..Default::default()
                });
                layers.push(transfer);
                gpu
            };
            views.push((binding.slot, gpu));
        }
        let metadata = (self.uniform_count() != 0).then(|| {
            let words = storage_texture_metadata_slots(bindings) * 2;
            renderer
                .device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("Direct3D typed UAV metadata"),
                    contents: bytemuck::cast_slice(&metadata[..words]),
                    usage: wgpu::BufferUsages::UNIFORM,
                })
        });
        Ok(Resources {
            views,
            metadata,
            images: self.views.map(|view| {
                view.into_iter()
                    .flat_map(|view| view.images)
                    .map(Image::id)
                    .collect()
            }),
            layers,
            atomics,
            atlas_origins: self.atlas_origins.clone(),
        })
    }
}

pub(in crate::webgpu) fn pixel_buffer_budget(
    draw: &Draw<'_>,
    renderer: &Renderer,
) -> Result<[u32; 2]> {
    if draw.pipeline.pixel_storage_textures.is_empty() {
        return Ok([0; 2]);
    }
    if draw.pixel_storage_textures.iter().flatten().any(|view| {
        view.as_storage_texture()
            .images
            .first()
            .is_some_and(|image| image.tiled_resource().is_some())
    }) {
        let inputs = Inputs::for_pixel(renderer, draw, 1)?;
        return Ok([inputs.atomic_buffer_count(), inputs.uniform_count()]);
    }
    let mut atomics = atomic::Plan::default();
    let mut dimensions = false;
    let mut textures = 0;
    let force_buffered =
        software::fenced_preraster_texture_slots(draw) | draw.pipeline.rasterizer_ordered_uavs();
    for binding in &draw.pipeline.pixel_storage_textures {
        let slot = binding.slot as usize;
        let Some(view) = draw
            .pixel_storage_textures
            .get(slot)
            .and_then(Option::as_ref)
        else {
            continue;
        };
        let view = view.as_storage_texture();
        let image = view.images.first().ok_or(RenderError::InvalidCall)?;
        let format = Format::for_binding(
            image.format(),
            renderer.device.features(),
            renderer.read_write_storage_textures,
            *binding,
            force_buffered & (1 << slot) != 0,
        )
        .ok_or(RenderError::Unsupported)?;
        if let Some(bytes) = format.buffer_texel_bytes(*binding) {
            atomics.add(slot, view, bytes, renderer.atomic_storage_binding_size)?;
        } else if !binding.dimensions_only() {
            textures += 1;
        }
        dimensions |= binding.dimensions_only();
    }
    if textures > renderer.limits.max_storage_textures_per_shader_stage {
        return Err(RenderError::Unsupported);
    }
    let storage = atomics.count();
    Ok([storage, u32::from(dimensions || storage != 0)])
}

fn view_dimension(dimension: TextureDimension) -> wgpu::TextureViewDimension {
    match dimension {
        TextureDimension::D1 | TextureDimension::D2 => wgpu::TextureViewDimension::D2,
        TextureDimension::D1Array | TextureDimension::D2Array => {
            wgpu::TextureViewDimension::D2Array
        }
        TextureDimension::D3 => wgpu::TextureViewDimension::D3,
        _ => unreachable!("valid typed UAV shape"),
    }
}

#[derive(PartialEq, Eq)]
enum TransferWrites {
    Uniform(bool),
    Mixed(Box<[bool]>),
}

struct Transfer {
    combined: wgpu::Texture,
    planes: Vec<wgpu::Texture>,
    dimension: TextureDimension,
    origins: Box<[wgpu::Origin3d]>,
    bridge: Option<TransferBridge>,
    versions: Vec<LayerRevision>,
    writes: TransferWrites,
}

struct LayerRevision {
    owner: WeakImage,
    shadow_revision: Cell<Option<u64>>,
}

impl LayerRevision {
    fn resident_revision(&self, renderer: &Renderer, plane: &wgpu::Texture) -> Option<u64> {
        let image = self.owner.upgrade()?;
        let resident = renderer.images.get(&image.id())?;
        (resident.gpu.texture == *plane).then(|| resident.revision.get())
    }

    fn current(&self, renderer: &Renderer, plane: &wgpu::Texture) -> bool {
        self.shadow_revision
            .get()
            .is_some_and(|shadow| Some(shadow) == self.resident_revision(renderer, plane))
    }
}

pub(in crate::webgpu) struct OrderedTransfers {
    slots: RefCell<[Option<Rc<Transfer>>; UAV_SLOTS]>,
}

impl Default for OrderedTransfers {
    fn default() -> Self {
        Self {
            slots: RefCell::new(std::array::from_fn(|_| None)),
        }
    }
}

impl OrderedTransfers {
    fn retain_for(&self, inputs: &Inputs<'_>) {
        for (slot, cached) in self.slots.borrow_mut().iter_mut().enumerate() {
            let used =
                inputs.formats[slot]
                    .zip(inputs.views[slot])
                    .is_some_and(|(format, view)| {
                        format.shared_slot() == Some(slot)
                            || matches!(format.1, StorageTextureFormat::OrderedAtomic(_))
                                && format.needs_shadow(view.dimension)
                    });
            if !used {
                *cached = None;
            }
        }
    }

    fn layer(
        &self,
        renderer: &Renderer,
        slot: usize,
        view: StorageTexture<'_>,
        format: Format,
        writes: TransferWrites,
        origins: &[wgpu::Origin3d],
    ) -> Result<Rc<Transfer>> {
        let mut slots = self.slots.borrow_mut();
        let cached = &mut slots[slot];
        if let Some(previous) = cached
            && previous.writes == writes
            && previous.combined.format() == format.storage_format()
            && previous.dimension == view.dimension
            && previous.planes.len() == view.images.len()
            && previous.origins.as_ref() == origins
            && previous
                .versions
                .iter()
                .zip(&previous.planes)
                .zip(view.images)
                .all(|((version, plane), image)| {
                    version.owner.upgrade().is_some_and(|owner| {
                        owner.id() == image.id() && owner.format() == image.format()
                    }) && *plane == renderer.images[&image.id()].gpu.texture
                })
        {
            return Ok(previous.clone());
        }
        let transferred = Rc::new(Transfer::new(
            renderer, view, format, writes, origins, true,
        )?);
        *cached = Some(transferred.clone());
        Ok(transferred)
    }

    pub(in crate::webgpu) fn prune(&mut self, keep: impl Fn(u64) -> bool) {
        for slot in self.slots.get_mut() {
            if slot.as_ref().is_some_and(|transfer| {
                transfer
                    .versions
                    .iter()
                    .any(|layer| layer.owner.upgrade().is_none_or(|image| !keep(image.id())))
            }) {
                *slot = None;
            }
        }
    }
}

struct TransferBridge {
    buffer: wgpu::Buffer,
    pitch: u32,
    rows: u32,
}

impl Transfer {
    fn new(
        renderer: &Renderer,
        view: StorageTexture<'_>,
        format: Format,
        writes: TransferWrites,
        origins: &[wgpu::Origin3d],
        cached: bool,
    ) -> Result<Self> {
        let mut size = image::extent(view.images[0].width(), view.images[0].height());
        if format.shared_slot().is_some() {
            for image in &view.images[1..] {
                size.width = size.width.max(image.width());
                size.height = size.height.max(image.height());
            }
        }
        let volume = view.dimension == TextureDimension::D3;
        let render_format = format.storage_format();
        let bridge = if volume || render_format != format.0 {
            let texel_bytes = format
                .0
                .block_copy_size(None)
                .ok_or(RenderError::Unsupported)?;
            let pitch =
                (size.width * texel_bytes).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
            let rows = (renderer.limits.max_buffer_size / u64::from(pitch))
                .min(u64::from(size.height)) as u32;
            if rows == 0 {
                return Err(RenderError::OutOfMemory);
            }
            Some(TransferBridge {
                buffer: renderer.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Direct3D typed UAV layer transfer"),
                    size: u64::from(pitch) * u64::from(rows),
                    usage: wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }),
                pitch,
                rows,
            })
        } else {
            None
        };
        size.depth_or_array_layers = view.images.len() as u32;
        if !origins.is_empty() {
            size.depth_or_array_layers = 1;
            for (image, origin) in view.images.iter().zip(origins) {
                size.width = size.width.max(origin.x + image.width());
                size.height = size.height.max(origin.y + image.height());
                size.depth_or_array_layers = size.depth_or_array_layers.max(origin.z + 1);
            }
        }
        let combined = renderer.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Direct3D layered typed UAV"),
            size,
            format: render_format,
            dimension: if volume {
                wgpu::TextureDimension::D3
            } else {
                wgpu::TextureDimension::D2
            },
            mip_level_count: 1,
            sample_count: 1,
            usage: wgpu::TextureUsages::STORAGE_BINDING
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        Ok(Self {
            combined,
            planes: view
                .images
                .iter()
                .map(|image| renderer.images[&image.id()].gpu.texture.clone())
                .collect(),
            dimension: view.dimension,
            origins: origins.into(),
            bridge,
            versions: if cached {
                view.images
                    .iter()
                    .map(|image| LayerRevision {
                        owner: image.downgrade(),
                        shadow_revision: Cell::new(None),
                    })
                    .collect()
            } else {
                Vec::new()
            },
            writes,
        })
    }

    fn scratch_bytes(&self) -> u64 {
        let bytes = self.combined.format().block_copy_size(None).unwrap();
        u64::from(self.combined.width())
            * u64::from(self.combined.height())
            * u64::from(self.combined.depth_or_array_layers())
            * u64::from(bytes)
            + self
                .bridge
                .as_ref()
                .map_or(0, |bridge| bridge.buffer.size())
    }

    fn copy(&self, encoder: &mut wgpu::CommandEncoder, copy_in: bool, renderer: Option<&Renderer>) {
        for (layer, plane) in self.planes.iter().enumerate() {
            if !copy_in && matches!(&self.writes, TransferWrites::Mixed(writes) if !writes[layer]) {
                continue;
            }
            if let Some(renderer) = renderer
                && self
                    .versions
                    .get(layer)
                    .is_some_and(|layer| layer.current(renderer, plane))
            {
                continue;
            }
            let extent = image::extent(plane.width(), plane.height());
            let planar_copy = plane.as_image_copy();
            let mut array_copy = self.combined.as_image_copy();
            array_copy.origin = self.origins.get(layer).copied().unwrap_or(wgpu::Origin3d {
                z: layer as u32,
                ..Default::default()
            });
            let (mut from, mut to) = if copy_in {
                (planar_copy, array_copy)
            } else {
                (array_copy, planar_copy)
            };
            if let Some(bridge) = &self.bridge {
                let (from_y, to_y) = (from.origin.y, to.origin.y);
                for y in (0..extent.height).step_by(bridge.rows as usize) {
                    from.origin.y = from_y + y;
                    to.origin.y = to_y + y;
                    image::copy_layer_via_buffer(
                        encoder,
                        from,
                        to,
                        &bridge.buffer,
                        bridge.pitch,
                        wgpu::Extent3d {
                            height: bridge.rows.min(extent.height - y),
                            ..extent
                        },
                    );
                }
            } else {
                encoder.copy_texture_to_texture(from, to, extent);
            }
        }
    }
}

pub(super) fn layout(
    device: &wgpu::Device,
    layout: &Layout,
    bindings: &[StorageTextureUse],
) -> Option<wgpu::BindGroupLayout> {
    let mut entries = Vec::new();
    extend_layout(
        &mut entries,
        layout,
        bindings,
        0,
        wgpu::ShaderStages::COMPUTE,
    );
    (!entries.is_empty()).then(|| {
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Direct3D compute typed unordered access layout"),
            entries: &entries,
        })
    })
}

pub(in crate::webgpu) fn extend_layout(
    entries: &mut Vec<wgpu::BindGroupLayoutEntry>,
    layout: &Layout,
    bindings: &[StorageTextureUse],
    base: u32,
    visibility: wgpu::ShaderStages,
) {
    entries.extend(
        atomic::Arena::layout(&layout.atomic_groups).map(|mut entry| {
            entry.visibility = visibility;
            entry
        }),
    );
    if layout.dimensions != 0
        || layout.atomic_groups.iter().any(Option::is_some)
        || uses_shared_textures(&layout.formats)
    {
        entries.push(wgpu::BindGroupLayoutEntry {
            visibility,
            ..super::buffer_layout(
                STORAGE_TEXTURE_METADATA,
                wgpu::BufferBindingType::Uniform,
                (storage_texture_metadata_slots(bindings) * 2 * size_of::<[u32; 4]>()) as u64,
            )
        });
    }
    for binding in bindings {
        let Some(format) = layout.formats[binding.slot as usize] else {
            continue;
        };
        if binding.dimensions_only() || layout.atomic_groups[binding.slot as usize].is_some() {
            continue;
        }
        let shared = format.shared_slot();
        if shared.is_some_and(|owner| owner != binding.slot as usize) {
            continue;
        }
        let access =
            if shared.is_some() || matches!(format.1, StorageTextureFormat::OrderedAtomic(_)) {
                Access::ReadWrite
            } else {
                match (binding.read, binding.write) {
                    (true, true) => Access::ReadWrite,
                    (true, false) => Access::ReadOnly,
                    _ => Access::WriteOnly,
                }
            };
        entries.push(wgpu::BindGroupLayoutEntry {
            binding: storage_texture_binding(base, binding.slot),
            visibility,
            ty: wgpu::BindingType::StorageTexture {
                access,
                format: format.storage_format(),
                view_dimension: if shared.is_some() {
                    wgpu::TextureViewDimension::D2Array
                } else {
                    view_dimension(binding.dimension)
                },
            },
            count: None,
        });
    }
}
