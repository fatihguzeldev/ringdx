use crate::{
    graphics::{
        CompressedFormat, Image, PixelFormat, Rect, RenderError, TypedFormat,
        modern::{
            SamplerReduction, TextureAspect, TextureComponent, TextureDimension, TextureView,
        },
        tiled::{TILE_BYTES, TileAccesses, TileMemory},
    },
    shaders::dxbc::{
        SAMPLED_ATLAS_COMPRESSED_COUNT, SAMPLED_ATLAS_COMPRESSED_FIRST,
        SAMPLED_ATLAS_PIXELS_BINDING as PIXELS, SAMPLED_ATLAS_ROWS_WIDTH as ROWS_WIDTH, TextureUse,
    },
    webgpu::{
        Renderer, Result,
        predication::Arguments,
        software::{ColorLayout, Kind},
        tiled::{TileGuard, TileGuards},
    },
};
use std::{
    cell::RefCell,
    collections::{HashMap, hash_map::Entry},
    num::NonZeroU64,
    rc::{Rc, Weak},
};
use wgpu::util::DeviceExt;

pub(in crate::webgpu) use crate::shaders::dxbc::SAMPLED_ATLAS_ROWS_BINDING as METADATA;

use crate::shaders::dxbc::{
    HULL_SAMPLED_BASE, SAMPLED_TEXTURE_BINDING_COUNT, TEXTURE_LOAD_DEFAULTS_BINDING,
};
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba32Uint;
const BANK_FORMATS: [CompressedFormat; SAMPLED_ATLAS_COMPRESSED_COUNT] = {
    use CompressedFormat::*;
    [
        Bc1Unorm,
        Bc1UnormSrgb,
        Bc2Unorm,
        Bc2UnormSrgb,
        Bc3Unorm,
        Bc3UnormSrgb,
        Bc4Unorm,
        Bc4Snorm,
        Bc5Unorm,
        Bc5Snorm,
        Bc6hUf16,
        Bc6hSf16,
        Bc7Unorm,
        Bc7UnormSrgb,
    ]
};
const BANKS: usize = BANK_FORMATS.len() + 1;

fn compressed_bank(image: &Image) -> Option<usize> {
    let PixelFormat::Compressed(format) = image.format() else {
        return None;
    };
    BANK_FORMATS.iter().position(|&item| item == format)
}

fn bank_binding(bank: usize) -> u32 {
    SAMPLED_ATLAS_COMPRESSED_FIRST + bank as u32
}

fn tiled_layers(view: &TextureView) -> impl Iterator<Item = &TileMemory> {
    // Volumes are consecutive chains. Every other indexed view places
    // the base planes for all resources before their lower mips.
    let count = if view.dimension == TextureDimension::D3 && view.layer_mips.is_some() {
        view.levels.len()
    } else {
        view.depth_or_array_layers as usize
    };
    view.levels
        .iter()
        .take(count)
        .filter_map(|image| image.tiled_resource().map(|tile| &tile.memory))
}

fn is_tiled(view: &TextureView) -> bool {
    tiled_layers(view).next().is_some()
}

fn mixed_layers<T: PartialEq>(
    binding: TextureUse,
    view: &TextureView,
    key: impl Fn(&Image) -> T,
) -> bool {
    binding.indexed
        && view.levels.first().is_some_and(|first| {
            let original = key(first);
            let count = if binding.dimension == TextureDimension::D3 {
                view.levels.len()
            } else {
                view.depth_or_array_layers as usize
            };
            view.levels
                .iter()
                .take(count)
                .any(|image| key(image) != original)
        })
}

pub(super) fn mixed_borders(binding: TextureUse, view: &TextureView) -> bool {
    view.aspect != TextureAspect::Stencil
        && mixed_layers(binding, view, |image| image.format().sampling_format(true))
}

fn requires_atlas(binding: TextureUse, view: &TextureView, layers: u32) -> bool {
    let depth = view.depth_or_array_layers;
    view.layer_mips.is_some()
        || mixed_layers(binding, view, |image| (image.bounds(), image.format()))
        || match view.dimension {
            TextureDimension::D3 => false,
            TextureDimension::D2MsArray => view
                .levels
                .first()
                .is_some_and(|first| depth > layers / first.sample_count()),
            _ => depth > layers,
        }
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub(in crate::webgpu) struct Mode {
    enabled: bool,
    sparse: bool,
    tiled_buffers: bool,
    banks: u16,
    retained: [u64; SAMPLED_TEXTURE_BINDING_COUNT.div_ceil(64)],
}

// The extended stage bindings sit beyond the storage binding file.
fn retained_slot(binding: u32) -> usize {
    if binding >= HULL_SAMPLED_BASE {
        (binding - HULL_SAMPLED_BASE + TEXTURE_LOAD_DEFAULTS_BINDING) as usize
    } else {
        binding as usize
    }
}

impl Mode {
    pub(super) fn tile_revision(self, view: &TextureView) -> Option<[u64; 2]> {
        if !self.sparse {
            return Some([0; 2]);
        }
        TileMemory::shared_binding_revision(tiled_layers(view))
    }

    pub(in crate::webgpu) fn with_tiled_buffers(mut self, used: bool) -> Self {
        self.tiled_buffers = used;
        self
    }

    pub(in crate::webgpu) fn select<'a>(
        declarations: &[TextureUse],
        pairs: &[crate::shaders::dxbc::SamplePair],
        limits: &wgpu::Limits,
        features: wgpu::Features,
        view: impl Fn(TextureUse) -> Option<&'a TextureView>,
    ) -> Self {
        Self::select_group(declarations, pairs, limits, features, view, false, false)
    }

    pub(super) fn select_software<'a>(
        resources: crate::shaders::dxbc::SampledResources<'_>,
        limits: &wgpu::Limits,
        features: wgpu::Features,
        reduced_cubes: bool,
        view: impl Fn(TextureUse) -> Option<&'a TextureView>,
    ) -> Self {
        Self::select_group(
            resources.textures,
            resources.pairs,
            limits,
            features,
            view,
            true,
            reduced_cubes
                || resources
                    .samplers
                    .iter()
                    .filter(|sampler| sampler.native)
                    .count() as u32
                    > limits.max_samplers_per_shader_stage,
        )
    }

    fn select_group<'a>(
        declarations: &[TextureUse],
        pairs: &[crate::shaders::dxbc::SamplePair],
        limits: &wgpu::Limits,
        features: wgpu::Features,
        view: impl Fn(TextureUse) -> Option<&'a TextureView>,
        combined: bool,
        force_virtual: bool,
    ) -> Self {
        let mut sparse = false;
        let mut backed = false;
        let mut physical = 0u32;
        for &binding in declarations.iter().filter(|t| !t.feedback_only) {
            physical += 1;
            let Some(texture) = view(binding) else {
                continue;
            };
            sparse = sparse || is_tiled(texture);
            backed = backed || requires_atlas(binding, texture, limits.max_texture_array_layers);
        }
        let enabled = sparse
            || backed
            || force_virtual
            || if combined {
                physical > limits.max_sampled_textures_per_shader_stage
            } else {
                super::needs_atlas(declarations, limits)
            };
        let mut mode = Self {
            enabled,
            sparse,
            ..Self::default()
        };
        if !enabled || force_virtual {
            return mode;
        }
        let mut weight = 0u64;
        let sources = declarations
            .iter()
            .filter(|t| !t.feedback_only)
            .filter_map(|&binding| {
                let view = view(binding)?;
                // Only rank candidates that can actually be bound natively.
                if sparse && is_tiled(view)
                    || backed && requires_atlas(binding, view, limits.max_texture_array_layers)
                {
                    return None;
                }
                let mip = view.levels.first()?;
                let texels = u64::from(mip.width())
                    .saturating_mul(u64::from(mip.height()))
                    .saturating_mul(u64::from(view.depth_or_array_layers))
                    .saturating_mul(u64::from(mip.sample_count()));
                weight = weight.saturating_add(texels);
                Some((texels, binding.binding(), binding, view))
            })
            .collect::<Vec<_>>();
        // For small resource files, virtualizing every slot avoids recompiles when a view is rebound.
        if !sparse && weight <= 4 * 1024 * 1024 {
            return mode;
        }
        let mut sources = sources;
        let eligible = |view: &TextureView| {
            compressed_bank(&view.levels[0]).filter(|&bank| {
                features.contains(wgpu::Features::TEXTURE_COMPRESSION_BC)
                    && bank_binding(bank) < limits.max_bindings_per_bind_group
            })
        };
        let mut banks =
            std::array::from_fn::<_, SAMPLED_ATLAS_COMPRESSED_COUNT, _>(|bank| (bank, 0u64));
        for &(texels, _, _, view) in &sources {
            if let Some(bank) = eligible(view) {
                banks[bank].1 = banks[bank].1.saturating_add(texels);
            }
        }
        banks.sort_unstable_by_key(|&(bank, texels)| (std::cmp::Reverse(texels), bank));
        let atlas_slots = limits
            .max_sampled_textures_per_shader_stage
            .saturating_sub(2);
        let available_banks = banks
            .into_iter()
            .take(atlas_slots as usize)
            .take_while(|&(_, texels)| texels != 0)
            .fold(0u16, |mask, (bank, _)| mask | 1 << bank);
        let compressed =
            |view: &TextureView| eligible(view).filter(|&bank| available_banks & (1 << bank) != 0);
        sources.sort_unstable_by_key(|&(texels, slot, _, view)| {
            let bpp = compressed(view).map_or(32, |bank| BANK_FORMATS[bank].block_bytes() / 8);
            (
                std::cmp::Reverse(texels.saturating_mul(u64::from(bpp))),
                slot,
            )
        });
        let mut available = [limits
            .max_sampled_textures_per_shader_stage
            .saturating_sub(2 + available_banks.count_ones()); 2];
        for (_, slot, binding, view) in &sources {
            let lane = if combined {
                0
            } else {
                super::stage_index(binding.stage)
            };
            if available[lane] == 0 {
                continue;
            }
            let filter = super::needs_filtering(pairs, *binding);
            if super::validate_view(*binding, view, filter, features).is_ok() {
                let slot = retained_slot(*slot);
                mode.retained[slot / 64] |= 1 << (slot % 64);
                available[lane] -= 1;
            }
        }
        mode.banks = sources.iter().fold(0u16, |mask, source| {
            if mode.retains(source.1) {
                mask
            } else {
                compressed(source.3).map_or(mask, |bank| mask | 1 << bank)
            }
        });
        mode
    }

    pub(in crate::webgpu) fn enabled(self) -> bool {
        self.enabled
    }

    pub(in crate::webgpu) fn for_subset(self, textures: &[TextureUse]) -> Self {
        if textures
            .iter()
            .any(|texture| !self.retains(texture.binding()))
        {
            self
        } else {
            Self::default()
        }
    }

    pub(super) fn binding_count(self) -> u32 {
        u32::from(self.enabled) * 2 + self.banks.count_ones()
    }

    fn bank(self, image: &Image) -> usize {
        compressed_bank(image)
            .filter(|&bank| self.banks & (1 << bank) != 0)
            .map_or(0, |bank| bank + 1)
    }

    pub(super) fn retains(self, binding: u32) -> bool {
        let slot = retained_slot(binding);
        !self.enabled || self.retained[slot / 64] & (1 << (slot % 64)) != 0
    }

    pub(super) fn retains_samplers(self) -> bool {
        !self.enabled || self.retained.iter().any(|&word| word != 0)
    }

    pub(in crate::webgpu) fn source<'a>(
        self,
        source: std::borrow::Cow<'a, str>,
        group: u32,
    ) -> std::borrow::Cow<'a, str> {
        let source = if self.tiled_buffers {
            source
                .replace("/* DXBC tiled buffer reads */ false", "true")
                .into()
        } else {
            source
        };
        if !self.enabled {
            return crate::shaders::dxbc::enable_tiled_feedback(source);
        }
        let source = if self.retains_samplers() {
            crate::shaders::dxbc::enable_sampled_atlas_source_for(source, |binding| {
                self.retains(binding)
            })
        } else {
            crate::shaders::dxbc::enable_sampled_atlas_source(source)
        };
        let source = crate::shaders::dxbc::enable_compressed_atlas_banks(source, group, self.banks);
        if self.sparse {
            let source = source.replace(
                "/* DXBC tiled atlas lookup */",
                include_str!("sampled_tiled_lookup.wgsl"),
            );
            return crate::shaders::dxbc::enable_tiled_feedback(source.into());
        }
        crate::shaders::dxbc::enable_tiled_feedback(source)
    }
}

pub(in crate::webgpu) fn stage_mode(
    declarations: &[TextureUse],
    pairs: &[crate::shaders::dxbc::SamplePair],
    bindings: crate::graphics::modern::TextureBindings<'_>,
    limits: &wgpu::Limits,
    features: wgpu::Features,
) -> Mode {
    let reduced_cubes = bindings
        .samplers
        .iter()
        .flatten()
        .any(|state| state.reduction() != SamplerReduction::Weighted)
        && declarations.iter().any(|binding| {
            !binding.addressed_cube
                && matches!(
                    binding.dimension,
                    TextureDimension::Cube | TextureDimension::CubeArray
                )
                && pairs.iter().any(|pair| {
                    pair.texture_slot == binding.slot
                        && pair.filters
                        && bindings
                            .samplers
                            .get(pair.sampler_slot as usize)
                            .and_then(|state| *state)
                            .is_some_and(|state| state.reduction() != SamplerReduction::Weighted)
                })
        });
    Mode::select_group(
        declarations,
        pairs,
        limits,
        features,
        |binding| {
            bindings
                .textures
                .get(binding.slot as usize)
                .and_then(Option::as_ref)
        },
        false,
        reduced_cubes,
    )
}

pub(super) fn layout(
    visibility: wgpu::ShaderStages,
    mode: Mode,
) -> impl Iterator<Item = wgpu::BindGroupLayoutEntry> {
    [
        wgpu::BindGroupLayoutEntry {
            binding: PIXELS,
            visibility,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Uint,
                view_dimension: wgpu::TextureViewDimension::D2Array,
                multisampled: false,
            },
            count: None,
        },
        wgpu::BindGroupLayoutEntry {
            binding: METADATA,
            visibility,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Uint,
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        },
    ]
    .into_iter()
    .chain(
        (0..BANK_FORMATS.len())
            .filter(move |&bank| mode.banks & (1 << bank) != 0)
            .map(move |bank| wgpu::BindGroupLayoutEntry {
                binding: bank_binding(bank),
                visibility,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2Array,
                    multisampled: false,
                },
                count: None,
            }),
    )
}

pub(in crate::webgpu) struct Atlas {
    pixels: wgpu::TextureView,
    metadata: wgpu::TextureView,
    metadata_storage: wgpu::Texture,
    writable: wgpu::TextureView,
    banks: [Option<wgpu::TextureView>; SAMPLED_ATLAS_COMPRESSED_COUNT],
    rows: Vec<[u32; 4]>,
    sources: Vec<PlaneKey>,
    revisions: RefCell<Vec<PlaneRevision>>,
}

impl Atlas {
    fn new(device: &wgpu::Device, queue: &crate::webgpu::Queue, plan: &Plan<'_>) -> Self {
        let storage = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Direct3D sampled resource atlas"),
            size: plan.extents[0].unwrap(),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::STORAGE_BINDING,
            view_formats: &[],
        });
        let view = |usage| {
            storage.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::D2Array),
                usage: Some(usage),
                ..Default::default()
            })
        };
        let size = wgpu::Extent3d {
            width: ROWS_WIDTH,
            height: (plan.rows.len() as u32).div_ceil(ROWS_WIDTH),
            depth_or_array_layers: 1,
        };
        let metadata = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Direct3D sampled atlas metadata"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let mut padded_rows = plan.rows.clone();
        padded_rows.resize((size.width * size.height) as usize, [0; 4]);
        queue.write_texture(
            metadata.as_image_copy(),
            bytemuck::cast_slice(&padded_rows),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(ROWS_WIDTH * 16),
                rows_per_image: None,
            },
            size,
        );
        Self {
            pixels: view(wgpu::TextureUsages::TEXTURE_BINDING),
            metadata: metadata.create_view(&Default::default()),
            metadata_storage: metadata,
            writable: view(wgpu::TextureUsages::STORAGE_BINDING),
            banks: std::array::from_fn(|bank| {
                let size = plan.extents[bank + 1]?;
                let format = crate::webgpu::compressed::Layout::select(
                    BANK_FORMATS[bank],
                    wgpu::Features::TEXTURE_COMPRESSION_BC,
                    wgpu::TextureDimension::D2,
                    size.width,
                    size.height,
                )
                .format();
                let texture = device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("Direct3D compressed sampled atlas"),
                    size,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                });
                Some(texture.create_view(&wgpu::TextureViewDescriptor {
                    dimension: Some(wgpu::TextureViewDimension::D2Array),
                    ..Default::default()
                }))
            }),
            rows: plan.rows.clone(),
            sources: plan.planes.iter().map(Plane::key).collect(),
            revisions: RefCell::default(),
        }
    }

    fn matches(&self, plan: &Plan<'_>) -> bool {
        self.rows == plan.rows
            && self
                .sources
                .iter()
                .copied()
                .eq(plan.planes.iter().map(Plane::key))
    }

    pub(super) fn entries(&self) -> impl Iterator<Item = wgpu::BindGroupEntry<'_>> {
        [
            wgpu::BindGroupEntry {
                binding: PIXELS,
                resource: wgpu::BindingResource::TextureView(&self.pixels),
            },
            wgpu::BindGroupEntry {
                binding: METADATA,
                resource: wgpu::BindingResource::TextureView(&self.metadata),
            },
        ]
        .into_iter()
        .chain(self.banks.iter().enumerate().filter_map(|(bank, view)| {
            Some(wgpu::BindGroupEntry {
                binding: bank_binding(bank),
                resource: wgpu::BindingResource::TextureView(view.as_ref()?),
            })
        }))
    }
}

#[derive(Default)]
pub(super) struct Cache {
    sparse_upload: Option<wgpu::ComputePipeline>,
    uploads: [Option<wgpu::ComputePipeline>; 3],
    recent: [Weak<Atlas>; 2],
}

struct Plane<'a> {
    image: &'a Image,
    view: &'a TextureView,
    srgb: bool,
    component: TextureComponent,
    sample: u32,
    bank: usize,
    folded: Option<[u32; 2]>,
    row: usize,
    sparse: Option<TilePlane>,
}

struct TilePlane {
    index: u32,
    rectangle: Rect,
    accesses: TileAccesses,
}

#[derive(Eq, PartialEq)]
enum PlaneRevision {
    Dense(u64),
    Sparse(Vec<PageRevision>),
}

#[derive(Eq, PartialEq)]
struct PageRevision {
    memory: Option<(u64, u64)>,
    predicates: Vec<(u64, bool)>,
}

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
struct PlaneKey {
    image: u64,
    format: PixelFormat,
    aspect: TextureAspect,
    srgb: bool,
    component: TextureComponent,
    sample: u32,
    tile: Option<u32>,
}

impl Plane<'_> {
    // Indexed comparison tables may combine scalar color and depth SRVs.
    fn aspect(&self) -> TextureAspect {
        if self.image.format().attachment_depth() {
            self.view.aspect
        } else {
            TextureAspect::Color
        }
    }

    fn size(&self) -> (u32, u32) {
        if let Some(tile) = &self.sparse {
            return (
                tile.rectangle.right - tile.rectangle.left,
                tile.rectangle.bottom - tile.rectangle.top,
            );
        }
        if let Some([w, h]) = self.folded {
            return (w, h);
        }
        let alignment = if self.bank == 0 { 1 } else { 4 };
        (
            self.image.width().next_multiple_of(alignment),
            self.image.height().next_multiple_of(alignment),
        )
    }

    fn key(&self) -> PlaneKey {
        PlaneKey {
            image: self.image.id(),
            format: self.image.format(),
            aspect: self.aspect(),
            srgb: self.srgb,
            component: self.component,
            sample: self.sample,
            tile: self.sparse.as_ref().map(|tile| tile.index),
        }
    }

    fn revision(&self) -> PlaneRevision {
        if let Some(tile) = &self.sparse {
            return PlaneRevision::Sparse(
                tile.accesses
                    .iter()
                    .map(|access| PageRevision {
                        memory: access.memory.map(|memory| (memory.id(), memory.revision())),
                        predicates: access
                            .predicates
                            .iter()
                            .map(|predicate| {
                                let (scope, value) = predicate.gpu_scope();
                                (scope.id(), value)
                            })
                            .collect(),
                    })
                    .collect(),
            );
        }
        PlaneRevision::Dense(self.image.revision())
    }
}

#[derive(Eq, Hash, PartialEq)]
struct SparseAlias {
    page: u64,
    format: PixelFormat,
    aspect: TextureAspect,
    srgb: bool,
    component: TextureComponent,
    sample: u32,
    samples: u32,
    size: (u32, u32),
    offset: u32,
    pitch: Option<u32>,
}

impl SparseAlias {
    fn from_plane(plane: &Plane<'_>) -> Result<Option<Self>> {
        let tile = plane.sparse.as_ref().unwrap();
        let TileAccesses::Single(Some(memory)) = &tile.accesses else {
            return Ok(None);
        };
        let layout = plane.image.tiled_resource().unwrap();
        let format = plane.image.format();
        let Some((offset, pitch)) = tile_data_span(tile, format.block_extent(), |x, y| {
            layout
                .memory
                .layout()
                .row_span(layout.subresource, [x, y, layout.z])
                .ok_or(RenderError::InvalidCall)
        })?
        else {
            return Ok(None);
        };
        Ok(Some(Self {
            page: memory.id(),
            format,
            aspect: plane.aspect(),
            srgb: plane.srgb,
            component: plane.component,
            sample: plane.sample,
            samples: plane.image.sample_count(),
            size: plane.size(),
            offset,
            pitch,
        }))
    }
}

struct Plan<'a> {
    rows: Vec<[u32; 4]>,
    planes: Vec<Plane<'a>>,
    extents: [Option<wgpu::Extent3d>; BANKS],
}

impl<'a> Plan<'a> {
    fn new(
        bindings: impl Iterator<Item = TextureUse> + Clone,
        view: impl Fn(TextureUse) -> Option<&'a TextureView>,
        limits: &wgpu::Limits,
        mode: Mode,
    ) -> Result<Self> {
        let header_rows = bindings
            .clone()
            .map(|texture| (texture.binding() as usize + 1) * 2)
            .max()
            .unwrap_or(0);
        let mut rows = vec![[0; 4]; header_rows];
        let mut planes = Vec::new();
        let mut placements = HashMap::new();
        let mut sparse_aliases = HashMap::new();
        let mut aliases = Vec::new();
        for binding in bindings {
            let Some(view) = view(binding) else { continue };
            let first = view.levels.first().ok_or(RenderError::InvalidCall)?;
            let depth = view.depth_or_array_layers;
            let max = limits.max_texture_dimension_2d;
            let volume = binding.indexed && view.dimension == TextureDimension::D3;
            let mips = if volume {
                // Each volume header supplies the actual level count.
                1
            } else {
                mip_count(first, view, binding.indexed, max)?
            };
            let first_row = rows.len();
            // Keep the shader's fixed mip stride. Only metadata rows
            // need holes where a shorter view has no further planes.
            let layer_mips = view.layer_mips.as_deref().filter(|_| !volume);
            let slots = if layer_mips.is_some() {
                depth as usize * mips as usize
            } else {
                view.levels.len()
            };
            let plane_rows = slots
                .checked_mul(first.sample_count() as usize)
                .ok_or(RenderError::OutOfMemory)?;
            rows.try_reserve(plane_rows)
                .map_err(|_| RenderError::OutOfMemory)?;
            rows.resize(first_row + plane_rows, [0; 4]);
            let slot = 2 * binding.binding() as usize;
            let samples = first.sample_count();
            rows[slot] = [first_row as u32, first.width(), first.height(), depth];
            let alpha = if view.aspect != TextureAspect::Color
                || !binding.indexed && super::missing_alpha(first.format())
            {
                match binding.component {
                    TextureComponent::Float => 1.0f32.to_bits(),
                    TextureComponent::Uint | TextureComponent::Sint => 1,
                }
            } else {
                0
            };
            rows[slot + 1] = [mips, samples, alpha, 0];
            let borders = mixed_borders(binding, view);
            if volume
                || borders
                || layer_mips.is_some()
                || mixed_layers(binding, view, Image::bounds)
            {
                // Each local header addresses the original shared plane rows.
                rows.try_reserve(2 * depth as usize + 1)
                    .map_err(|_| RenderError::OutOfMemory)?;
                if !rows.len().is_multiple_of(2) {
                    rows.push([0; 4]);
                }
                let headers = rows.len();
                rows[slot + 1][3] = (headers / 2) as u32;
                if volume {
                    volume_headers(view, first_row, alpha, max, &mut rows)?;
                } else {
                    for (layer, image) in view.levels[..depth as usize].iter().enumerate() {
                        let mips = layer_mips.map_or(mips, |counts| u32::from(counts[layer]));
                        rows.push([first_row as u32, image.width(), image.height(), depth]);
                        rows.push([mips, samples, alpha, 0]);
                    }
                }
                if borders {
                    border_rows(view, headers, first_row, &mut rows)?;
                }
            }
            let visible = (0..slots).filter(|&slot| {
                layer_mips
                    .is_none_or(|counts| slot / counts.len() < counts[slot % counts.len()] as usize)
            });
            for (slot, image) in visible.zip(view.levels.iter()) {
                let bank = mode.bank(image);
                // Sparse pages already have a tile address. BC banks copy
                // original blocks and never go through the dense upload.
                let folded = if bank == 0 && image.tiled_resource().is_none() {
                    crate::graphics::modern::folded_plane(image.width(), image.height(), max)
                } else {
                    None
                };
                for sample in 0..samples {
                    let plane = Plane {
                        image,
                        view,
                        // Indexed SRVs carry their interpretation on each
                        // plane. Ordinary views retain their shared override.
                        srgb: if binding.indexed {
                            image.format().is_srgb()
                        } else {
                            view.srgb
                        },
                        component: binding.component,
                        sample,
                        bank,
                        folded,
                        row: first_row + slot * samples as usize + sample as usize,
                        sparse: None,
                    };
                    if let Some(image) = image.tiled_resource() {
                        let region = image
                            .memory
                            .layout()
                            .tile_plane(image.subresource, image.z)
                            .ok_or(RenderError::InvalidCall)?;
                        let config = rows.len();
                        rows.push(region.addressing);
                        let first = rows.len();
                        let indices = image.memory.mapped_indices(region.pages.clone());
                        let group_index = |tile| (tile - region.pages.start) >> 5;
                        let same_group = |a: &u32, b: &u32| group_index(*a) == group_index(*b);
                        let count = indices.chunk_by(same_group).count();
                        rows.try_reserve(count)
                            .map_err(|_| RenderError::OutOfMemory)?;
                        rows.resize(first + count, [0; 4]);
                        for (group_row, indices) in indices.chunk_by(same_group).enumerate() {
                            let cells = rows.len() as u32;
                            let mut resident_mask = 0u32;
                            for &index in indices {
                                let accesses = image.memory.accesses(index);
                                if accesses.iter().all(|access| access.memory.is_none()) {
                                    continue;
                                }
                                let rectangle = region
                                    .page_rectangle(index)
                                    .ok_or(RenderError::InvalidCall)?;
                                let resident =
                                    accesses.iter().all(|access| access.memory.is_some());
                                resident_mask |= 1 << ((index - region.pages.start) & 31);
                                rows.push([0, rectangle.left, rectangle.top, u32::from(resident)]);
                                let row = rows.len();
                                rows.push([0; 4]);
                                let page = Plane {
                                    row,
                                    bank: 0,
                                    sparse: Some(TilePlane {
                                        index,
                                        rectangle,
                                        accesses,
                                    }),
                                    ..plane
                                };
                                let original = SparseAlias::from_plane(&page)?.and_then(|key| {
                                    match sparse_aliases.entry(key) {
                                        Entry::Occupied(entry) => Some(*entry.get()),
                                        Entry::Vacant(entry) => {
                                            entry.insert(row);
                                            None
                                        }
                                    }
                                });
                                if let Some(original) = original {
                                    aliases.push((row, original));
                                } else {
                                    planes.push(page);
                                }
                            }
                            rows[first + group_row] =
                                [group_index(indices[0]), cells, resident_mask, 0];
                        }
                        rows[plane.row] = [first as u32, count as u32, config as u32, u32::MAX];
                        continue;
                    }
                    match placements.entry(plane.key()) {
                        Entry::Occupied(previous) => aliases.push((plane.row, *previous.get())),
                        Entry::Vacant(entry) => {
                            entry.insert(plane.row);
                            planes.push(plane);
                        }
                    }
                }
            }
        }
        let mut extents = [None; BANKS];
        extents[0] = Some(wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        });
        planes.sort_unstable_by_key(|plane| plane.bank);
        for group in planes.chunk_by_mut(|left, right| left.bank == right.bank) {
            extents[group[0].bank] = Some(place(group, &mut rows, limits)?);
        }
        for (alias, original) in aliases {
            rows[alias] = rows[original];
        }
        let max_size = u64::from(limits.max_texture_dimension_2d);
        if u64::from(ROWS_WIDTH) > max_size || rows.len() as u64 > u64::from(ROWS_WIDTH) * max_size
        {
            return Err(RenderError::Unsupported);
        }
        Ok(Self {
            rows,
            planes,
            extents,
        })
    }
}

// Each distinct range shares its bounds and comparison precision. The
// fourth word of each local header is free after layer selection.
fn border_rows(
    view: &TextureView,
    headers: usize,
    first_row: usize,
    rows: &mut Vec<[u32; 4]>,
) -> Result<()> {
    let volume = view.dimension == TextureDimension::D3;
    let mut ranges = HashMap::new();
    for (layer, header) in (headers..rows.len()).step_by(2).enumerate() {
        let plane = if volume {
            rows[header][0] as usize - first_row
        } else {
            layer
        };
        let image = view.levels[plane].format();
        let format = image.sampling_format(true);
        let bits = image.comparison_unorm_bits().unwrap_or(0);
        let offset = match ranges.entry((format, bits)) {
            Entry::Occupied(entry) => *entry.get(),
            Entry::Vacant(entry) => {
                let offset = rows.len() as u32;
                rows.try_reserve(3).map_err(|_| RenderError::OutOfMemory)?;
                rows.extend([f32::MIN, f32::MAX].map(|value| {
                    super::border::color(format, view.aspect, [value; 4]).map(f32::to_bits)
                }));
                rows.push([bits, 0, 0, 0]);
                *entry.insert(offset)
            }
        };
        rows[header + 1][3] = offset;
    }
    Ok(())
}

// Texture3D chains are contiguous and shrink in Z at each mip. Validate
// their exact spans before allowing shader reads across adjacent volumes.
fn volume_headers(
    view: &TextureView,
    first_row: usize,
    alpha: u32,
    max: u32,
    rows: &mut Vec<[u32; 4]>,
) -> Result<()> {
    let ends = view.layer_mips.as_deref().ok_or(RenderError::InvalidCall)?;
    if ends.len() != view.depth_or_array_layers as usize {
        return Err(RenderError::InvalidCall);
    }
    let mut offset = 0;
    for span in ends.split_inclusive(|&levels| levels != 0) {
        let base = view.levels.get(offset).ok_or(RenderError::InvalidCall)?;
        let depth = span.len() as u32;
        let levels = u32::from(span[span.len() - 1]);
        let extent = base.width().max(base.height()).max(depth);
        if levels == 0 || levels > u32::BITS - extent.leading_zeros() || extent > max {
            return Err(RenderError::InvalidCall);
        }
        rows.push([
            (first_row + offset) as u32,
            base.width(),
            base.height(),
            depth,
        ]);
        rows.push([levels, 1, alpha, 0]);
        for mip in 0..levels {
            let end = offset + (depth >> mip).max(1) as usize;
            let planes = view
                .levels
                .get(offset..end)
                .ok_or(RenderError::InvalidCall)?;
            if planes.iter().any(|image| {
                image.width() != (base.width() >> mip).max(1)
                    || image.height() != (base.height() >> mip).max(1)
                    || image.format() != base.format()
                    || image.sample_count() != 1
            }) {
                return Err(RenderError::InvalidCall);
            }
            offset = end;
        }
    }
    if offset != view.levels.len() {
        return Err(RenderError::InvalidCall);
    }
    Ok(())
}

fn mip_count(first: &Image, view: &TextureView, indexed: bool, max_size: u32) -> Result<u32> {
    use TextureDimension::*;
    let depth = view.depth_or_array_layers;
    let shape = match view.dimension {
        D1 => depth == 1 && first.height() == 1,
        D1Array => depth != 0 && first.height() == 1,
        D2 | D2Ms => depth == 1,
        Cube => depth == 6 && first.width() == first.height(),
        CubeArray => depth != 0 && depth.is_multiple_of(6) && first.width() == first.height(),
        D2Array | D2MsArray | D3 => depth != 0,
    };
    if !shape {
        return Err(RenderError::InvalidCall);
    }
    if first.width() > max_size || first.height() > max_size {
        return Err(RenderError::Unsupported);
    }
    let spatial = first.width().max(first.height());
    let counts = view.layer_mips.as_deref();
    let maximum = if let Some(counts) = counts {
        if !indexed
            || !matches!(view.dimension, D1Array | D2Array | CubeArray)
            || counts.len() != depth as usize
        {
            return Err(RenderError::InvalidCall);
        }
        u32::from(*counts.iter().max().ok_or(RenderError::InvalidCall)?)
    } else if view.dimension.is_multisampled() {
        1
    } else {
        let largest = if view.dimension == D3 {
            spatial.max(depth)
        } else {
            spatial
        };
        u32::BITS - largest.leading_zeros()
    };
    let mut images = view.levels.iter();
    for mip in 0..maximum {
        let layers = if view.dimension == D3 {
            (depth >> mip).max(1)
        } else {
            depth
        };
        for layer in 0..layers as usize {
            if let Some(counts) = counts {
                let count = u32::from(counts[layer]);
                if mip == 0 {
                    let base = view.levels.get(layer).ok_or(RenderError::InvalidCall)?;
                    let extent = base.width().max(base.height());
                    if count == 0 || count > u32::BITS - extent.leading_zeros() {
                        return Err(RenderError::InvalidCall);
                    }
                }
                if mip >= count {
                    continue;
                }
            }
            let image = images.next().ok_or(RenderError::InvalidCall)?;
            let base = if indexed { &view.levels[layer] } else { first };
            if image.width() != (base.width() >> mip).max(1)
                || image.height() != (base.height() >> mip).max(1)
                || base.width().max(base.height()) > max_size
                || image.sample_count() != first.sample_count()
                || image.format() != base.format()
            {
                return Err(RenderError::InvalidCall);
            }
        }
        if images.len() == 0 && (counts.is_none() || mip + 1 == maximum) {
            return Ok(mip + 1);
        }
    }
    Err(RenderError::InvalidCall)
}

fn place(
    planes: &mut [Plane<'_>],
    rows: &mut [[u32; 4]],
    limits: &wgpu::Limits,
) -> Result<wgpu::Extent3d> {
    use crate::graphics::modern::atlas::Sheets;

    let max = limits.max_texture_dimension_2d;
    if planes[0].bank == 0 {
        // Keep block-compressed banks in their native format. Ordinary
        // sampled pixels can cross layers without additional bindings.
        let area = planes
            .iter()
            .filter(|plane| plane.sparse.is_none())
            .map(|p| u64::from(p.image.width()) * u64::from(p.image.height()))
            .sum::<u64>();
        if area > u64::from(Sheets::PREFERRED.min(max)).pow(2) {
            planes.sort_unstable_by_key(|plane| plane.sparse.is_some());
            let n = planes.partition_point(|p| p.sparse.is_none());
            let (dense, sparse) = planes.split_at_mut(n);
            // Tiled reads use rectangular pages. Place them in trailing
            // layers, preserving page aliases and the residency lookup.
            sparse.sort_unstable_by_key(|plane| {
                let (w, h) = plane.size();
                std::cmp::Reverse((h, w))
            });
            let layers = limits.max_texture_array_layers;
            let mut budget = layers;
            while let Some(sheets) = Sheets::covering(area, max, budget) {
                let edge = sheets.edge;
                let free = layers - sheets.layers;
                let tail = if sparse.is_empty() {
                    Some(0)
                } else if free != 0
                    && sparse.iter().all(|p| {
                        let (w, h) = p.size();
                        w <= edge && h <= edge
                    })
                {
                    pack(sparse, edge, edge, free, |row, mut pos| {
                        pos[2] += sheets.layers;
                        rows[row] = pos;
                    })
                    .map(|extent| extent.depth_or_array_layers)
                } else {
                    None
                };
                if let Some(tail) = tail {
                    let mut first = 0;
                    for plane in dense {
                        rows[plane.row] = sheets.placement(first);
                        first += u64::from(plane.image.width()) * u64::from(plane.image.height());
                        plane.folded = None;
                    }
                    return Ok(wgpu::Extent3d {
                        width: edge,
                        height: edge,
                        depth_or_array_layers: sheets.layers + tail,
                    });
                }
                // Reduce the dense layer budget to require a wider sheet.
                budget = sheets.layers - 1;
            }
        }
    }
    let mut width = 1;
    let mut height = 1;
    let mut area = 0u64;
    for plane in planes.iter() {
        let (w, h) = plane.size();
        width = width.max(w);
        height = height.max(h);
        area += u64::from(w) * u64::from(h);
    }
    if width > max || height > max {
        return Err(RenderError::Unsupported);
    }
    planes.sort_unstable_by_key(|plane| {
        let (w, h) = plane.size();
        std::cmp::Reverse((h, w))
    });
    let square = (area.isqrt() + 1).clamp(u64::from(width), u64::from(max)) as u32;
    let widths = [width, square, square.saturating_mul(2).min(max), max];
    let (best_width, _) = widths
        .into_iter()
        .filter_map(|width| {
            let extent = pack(
                planes,
                width,
                max,
                limits.max_texture_array_layers,
                |_, _| {},
            )?;
            let texels = u64::from(extent.width)
                * u64::from(extent.height)
                * u64::from(extent.depth_or_array_layers);
            Some((width, texels))
        })
        .min_by_key(|&(_, texels)| texels)
        .ok_or(RenderError::Unsupported)?;
    pack(
        planes,
        best_width,
        max,
        limits.max_texture_array_layers,
        |row, position| {
            rows[row] = position;
        },
    )
    .ok_or(RenderError::Unsupported)
}

fn pack(
    planes: &[Plane<'_>],
    width: u32,
    height: u32,
    layers: u32,
    mut position: impl FnMut(usize, [u32; 4]),
) -> Option<wgpu::Extent3d> {
    let [mut layer, mut x, mut y, mut bottom] = [0u32; 4];
    let [mut used_width, mut used_height] = [1u32; 2];
    for plane in planes {
        let (w, h) = plane.size();
        if x + w > width {
            x = 0;
            y = bottom;
        }
        if y + h > height {
            layer += 1;
            x = 0;
            y = 0;
            bottom = 0;
            if layer >= layers {
                return None;
            }
        }
        bottom = bottom.max(y + h);
        // The fourth word also encodes BC banks (1..=14) and the sparse
        // sentinel (all ones). A folded plane needs only the pitch shift.
        let tag = plane
            .folded
            .map_or(plane.bank as u32, |[pitch, _]| 0x8000_0000 | pitch.ilog2());
        position(plane.row, [x, y, layer, tag]);
        x += w;
        used_width = used_width.max(x);
        used_height = used_height.max(bottom);
    }
    Some(wgpu::Extent3d {
        width: used_width,
        height: used_height,
        depth_or_array_layers: layer + 1,
    })
}

#[derive(Default)]
struct SparseUpload {
    textures: HashMap<(wgpu::TextureFormat, [u32; 2]), wgpu::TextureView>,
    bytes: Option<wgpu::Buffer>,
    residency: Option<wgpu::Buffer>,
    guards: TileGuards,
}

impl SparseUpload {
    fn texture(
        &mut self,
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        extent: [u32; 2],
    ) -> wgpu::TextureView {
        self.textures
            .entry((format, extent))
            .or_insert_with(|| {
                let texture = device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("Direct3D sparse sampled block tile"),
                    size: crate::webgpu::image::extent(extent[0], extent[1]),
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                });
                texture.create_view(&Default::default())
            })
            .clone()
    }
}

impl Renderer {
    pub(in crate::webgpu) fn tiled_mip_sources(
        &mut self,
        source: &Image,
        adjacent: Option<&Image>,
    ) -> Result<(wgpu::TextureView, wgpu::TextureView)> {
        use crate::shaders::dxbc::ResourceStage;
        const TEXTURE: TextureUse = TextureUse {
            stage: ResourceStage::Compute,
            slot: 0,
            dimension: TextureDimension::D2Array,
            component: TextureComponent::Float,
            samples: 1,
            dimensions: true,
            indexed: false,
            array_samples: false,
            addressed_cube: false,
            mapped_components: false,
            feedback_uavs: 0,
            feedback_only: false,
        };
        let (levels, depth_or_array_layers): (Rc<[Image]>, u32) = if let Some(adjacent) = adjacent {
            (Rc::from([source.clone(), adjacent.clone()]), 2)
        } else {
            (Rc::from([source.clone()]), 1)
        };
        let view = TextureView {
            first_mip: 0,
            layer_mips: None,
            first_layer: 0,
            levels,
            dimension: TextureDimension::D2Array,
            aspect: TextureAspect::Color,
            depth_or_array_layers,
            srgb: source.format().is_srgb(),
            components: Default::default(),
            resource_min_lod: 0.0,
            sample_pattern: Default::default(),
        };
        let atlas = self.realize_sampled_atlas(
            std::iter::once(TEXTURE),
            |_| Some(&view),
            Mode {
                enabled: true,
                sparse: true,
                ..Default::default()
            },
        )?;
        Ok((atlas.metadata.clone(), atlas.pixels.clone()))
    }

    pub(super) fn realize_sampled_atlas<'a>(
        &mut self,
        bindings: impl Iterator<Item = TextureUse> + Clone,
        view: impl Fn(TextureUse) -> Option<&'a TextureView>,
        mode: Mode,
    ) -> Result<Rc<Atlas>> {
        let plan = Plan::new(bindings, view, &self.limits, mode)?;
        let cached = self
            .modern
            .texture_cache
            .atlas
            .recent
            .iter()
            .filter_map(Weak::upgrade)
            .find(|previous| previous.matches(&plan));
        let new = cached.is_none();
        let atlas = cached.unwrap_or_else(|| Rc::new(Atlas::new(&self.device, &self.queue, &plan)));
        let revisions: Vec<_> = plan.planes.iter().map(Plane::revision).collect();
        if !new && *atlas.revisions.borrow() == revisions {
            return Ok(atlas);
        }
        // An older draw can still hold this atlas in a queued pass. Submit it before updating pixels.
        self.flush()?;
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Direct3D sampled atlas materialization"),
            });
        let mut snapshots = atlas.revisions.borrow_mut();
        let dirty = plan
            .planes
            .iter()
            .enumerate()
            .filter(|&(index, _)| snapshots.get(index) != Some(&revisions[index]))
            .map(|(_, plane)| plane);
        let scratch_size = dirty
            .clone()
            .filter(|plane| plane.bank != 0 && !plane.image.cpu_is_current())
            .map(|plane| {
                u64::from(crate::webgpu::blocks::atlas_block_pitch(plane.image))
                    * u64::from(plane.image.height().div_ceil(4))
            })
            .max()
            .unwrap_or(0);
        let scratch = (scratch_size != 0).then(|| {
            self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Direct3D compressed atlas transfer"),
                size: scratch_size.min(self.limits.max_buffer_size).min(8 << 20),
                usage: wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        });
        let mut sparse_upload = SparseUpload::default();
        let mut dirty = dirty.peekable();
        while let Some(plane) = dirty.next() {
            if plane.bank != 0 {
                let [x, y, layer, _] = plan.rows[plane.row];
                let texture = atlas.banks[plane.bank - 1].as_ref().unwrap().texture();
                self.copy_compressed_atlas_plane(
                    &mut encoder,
                    plane.image,
                    texture,
                    [x, y, layer],
                    scratch.as_ref(),
                )?;
                continue;
            }
            let origin = plan.rows[plane.row];
            let source = if let Some(tile) = &plane.sparse {
                let entry = plane.row - 1;
                let Some(source) = self.encode_sparse_atlas_plane(
                    &mut encoder,
                    &mut sparse_upload,
                    plane,
                    tile,
                    (&atlas, origin, entry as u32, plan.rows[entry]),
                )?
                else {
                    continue;
                };
                source
            } else {
                self.sampled_atlas_plane(plane)?
            };
            // A backend can allocate a native command buffer for every pass and
            // its transitions. Adjacent ordinary planes write disjoint texels.
            // End the pass before a bank copy or sparse staging reuses the encoder.
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("Direct3D atlas placements"),
                ..Default::default()
            });
            self.place_atlas_plane(&mut pass, &atlas, plane, origin, &source);
            while let Some(next) = dirty.next_if(|p| p.bank == 0 && p.sparse.is_none()) {
                let source = self.sampled_atlas_plane(next)?;
                self.place_atlas_plane(&mut pass, &atlas, next, plan.rows[next.row], &source);
            }
        }
        self.queue.submit([encoder.finish()]);
        *snapshots = revisions;
        drop(snapshots);
        if new {
            let recent = &mut self.modern.texture_cache.atlas.recent;
            recent.rotate_right(1);
            recent[0] = Rc::downgrade(&atlas);
        }
        Ok(atlas)
    }

    fn place_atlas_plane(
        &mut self,
        pass: &mut wgpu::ComputePass<'_>,
        atlas: &Atlas,
        plane: &Plane<'_>,
        origin: [u32; 4],
        source: &wgpu::TextureView,
    ) {
        let (width, height) = plane.size();
        let parameters = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Direct3D atlas placement"),
                contents: bytemuck::bytes_of(&[
                    origin,
                    [width, height, plane.image.width(), plane.image.height()],
                ]),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let pipeline = self
            .modern
            .texture_cache
            .atlas
            .pipeline(&self.device, plane.component);
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Direct3D atlas upload resources"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(source),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&atlas.writable),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: parameters.as_entire_binding(),
                },
            ],
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups(width.div_ceil(8), height.div_ceil(8), 1);
    }

    fn encode_sparse_atlas_plane(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        scratch: &mut SparseUpload,
        plane: &Plane<'_>,
        tile: &TilePlane,
        (atlas, origin, entry, residency): (&Atlas, [u32; 4], u32, [u32; 4]),
    ) -> Result<Option<wgpu::TextureView>> {
        let image = plane.image;
        let format = image.format();
        let dynamic = residency[3] == 0;
        let status_bytes = if dynamic {
            let mut mapped = residency;
            mapped[3] = 1;
            Some(
                self.device
                    .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                        label: Some("Direct3D sparse residency choices"),
                        contents: bytemuck::bytes_of(&[residency, mapped]),
                        usage: wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::STORAGE,
                    }),
            )
        } else {
            None
        };
        let status = status_bytes.as_ref().map(|choices| {
            let result = scratch.residency.get_or_insert_with(|| {
                transfer_buffer(&self.device, 16, "Direct3D sparse residency")
            });
            encoder.copy_buffer_to_buffer(choices, 0, result, 0, 16);
            (choices, result.clone())
        });

        let tiled = image.tiled_resource().unwrap();
        let layout = tiled.memory.layout();
        let span = |x, y| {
            layout
                .row_span(tiled.subresource, [x, y, tiled.z])
                .ok_or(RenderError::InvalidCall)
        };
        let mut prepared = Vec::new();
        for path in tile.accesses.iter() {
            let Some(memory) = path.memory else {
                continue;
            };
            let guard = scratch.guards.evaluate(self, path.predicates.iter())?;
            if matches!(guard, TileGuard::Skip) {
                continue;
            }
            if let Some((choices, result)) = &status {
                self.encode_unaligned_buffer_copy(
                    encoder,
                    (choices, 16),
                    (result, 0),
                    16,
                    guard.predicate(),
                )?;
            }
            prepared.push((self.realize_buffer_memory(memory)?, guard));
        }
        let view = if let PixelFormat::Compressed(format) = format {
            let source = match prepared.as_slice() {
                [] => None,
                [(buffer, TileGuard::Always)] => Some(buffer.clone()),
                paths => {
                    let page = scratch.bytes.get_or_insert_with(|| {
                        transfer_buffer(
                            &self.device,
                            u64::from(TILE_BYTES),
                            "Direct3D predicated tile sampling",
                        )
                    });
                    for (source, guard) in paths {
                        self.encode_unaligned_buffer_copy(
                            encoder,
                            (source, 0),
                            (page, 0),
                            TILE_BYTES,
                            guard.predicate(),
                        )?;
                    }
                    // Unselected bytes are unobservable when the mapping is null.
                    Some(page.clone())
                }
            };
            Some(self.decode_sparse_blocks(
                encoder,
                scratch,
                source.as_ref(),
                tile,
                (format, plane.srgb),
                span,
            )?)
        } else {
            for (source, guard) in &prepared {
                self.decode_sparse_samples(
                    encoder,
                    (source, &atlas.writable, guard.predicate()),
                    plane,
                    tile,
                    origin,
                    span,
                )?;
            }
            None
        };
        if let Some((_, result)) = &status {
            encoder.copy_buffer_to_texture(
                copy_source(result, 0, None),
                copy_texture(
                    &atlas.metadata_storage,
                    entry % ROWS_WIDTH,
                    entry / ROWS_WIDTH,
                ),
                crate::webgpu::image::extent(1, 1),
            );
        }
        Ok(view)
    }

    fn decode_sparse_blocks(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        scratch: &mut SparseUpload,
        source: Option<&wgpu::Buffer>,
        tile: &TilePlane,
        (format, srgb): (CompressedFormat, bool),
        span: impl Fn(u32, u32) -> Result<(u32, u32, u32)>,
    ) -> Result<wgpu::TextureView> {
        let width = tile.rectangle.right - tile.rectangle.left;
        let height = tile.rectangle.bottom - tile.rectangle.top;
        let copy = sparse_block_layout(self.device.features(), format)?;
        let block = copy.transfer.block_dimensions().0;
        let extent = [width.div_ceil(4) * block, height.div_ceil(4) * block];
        let mut transfer_format = copy.transfer;
        if copy.decode.is_none() && srgb {
            transfer_format = transfer_format.add_srgb_suffix();
        }
        let transfer = scratch.texture(&self.device, transfer_format, extent);
        if let Some(source) = source {
            transfer_sparse_blocks(encoder, (source, transfer.texture()), tile, span)?;
        }
        let Some(decoded_format) = copy.decode else {
            return Ok(transfer);
        };
        let decoded_format = if srgb {
            decoded_format.add_srgb_suffix()
        } else {
            decoded_format
        };
        let decoded = scratch.texture(&self.device, decoded_format, [width, height]);
        if source.is_some() {
            let decode = PixelFormat::Compressed(crate::webgpu::blocks::decoded_storage(format));
            self.decode_integer_blocks(
                encoder,
                transfer.texture(),
                &[(decode, decoded.texture().clone())],
                Rect {
                    left: 0,
                    top: 0,
                    right: width,
                    bottom: height,
                },
            )?;
        }
        Ok(decoded)
    }

    fn decode_sparse_samples(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        (source, atlas, predicate): (
            &wgpu::Buffer,
            &wgpu::TextureView,
            Option<&crate::graphics::modern::Predicate>,
        ),
        plane: &Plane<'_>,
        tile: &TilePlane,
        origin: [u32; 4],
        span: impl Fn(u32, u32) -> Result<(u32, u32, u32)>,
    ) -> Result<()> {
        let format = plane.image.format();
        let projection = sparse_projection(format, plane.aspect(), plane.srgb)
            .ok_or(RenderError::Unsupported)?;
        let [bytes, samples] = [format.bytes_per_pixel(), plane.image.sample_count()];
        let pipeline = self
            .modern
            .texture_cache
            .atlas
            .sparse_upload
            .get_or_insert_with(|| {
                let code = crate::webgpu::software::with_color_encoding(include_str!(
                    "sparse_atlas_upload.wgsl"
                ));
                let module = self
                    .device
                    .create_shader_module(wgpu::ShaderModuleDescriptor {
                        label: Some("Direct3D sparse atlas pixel decoding"),
                        source: wgpu::ShaderSource::Wgsl(code.into()),
                    });
                self.device
                    .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                        label: Some("Direct3D sparse atlas pixel decoding"),
                        layout: None,
                        module: &module,
                        entry_point: Some("upload"),
                        compilation_options: Default::default(),
                        cache: None,
                    })
            })
            .clone();
        let Rect {
            left,
            top,
            right,
            bottom,
        } = tile.rectangle;
        let width = right - left;
        let height = bottom - top;
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipeline);
        let layout = pipeline.get_bind_group_layout(0);
        let mut dispatch = |offset, pitch, x, y, width: u32, height: u32| -> Result<()> {
            let constants = self
                .device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("Direct3D sparse sample placement"),
                    contents: bytemuck::bytes_of(&[
                        [offset, pitch, bytes, samples],
                        [width, height, plane.sample, projection.kind],
                        [
                            origin[0] + x,
                            origin[1] + y,
                            origin[2],
                            u32::from(projection.swap_rb),
                        ],
                        projection.widths,
                    ]),
                    usage: wgpu::BufferUsages::UNIFORM,
                });
            let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Direct3D sparse sample resources"),
                layout: &layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: source.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(atlas),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: constants.as_entire_binding(),
                    },
                ],
            });
            let groups = [width.div_ceil(8), height.div_ceil(8), 1];
            let indirect = predicate
                .map(|predicate| self.guard_arguments(predicate, Arguments::Direct(&groups)))
                .transpose()?;
            pass.set_bind_group(0, &group, &[]);
            if let Some(indirect) = &indirect {
                pass.dispatch_workgroups_indirect(indirect, 0);
            } else {
                pass.dispatch_workgroups(groups[0], groups[1], 1);
            }
            Ok(())
        };
        if let Some((offset, pitch)) = tile_data_span(tile, 1, &span)? {
            dispatch(offset, pitch.unwrap_or(0), 0, 0, width, height)?;
        } else {
            for y in top..bottom {
                let mut x = left;
                while x < right {
                    let (page, offset, available) = span(x, y)?;
                    let width = available.min(right - x);
                    if page == tile.index {
                        dispatch(offset, 0, x - left, y - top, width, 1)?;
                    }
                    x += width;
                }
            }
        }
        Ok(())
    }

    fn sampled_atlas_plane(&mut self, plane: &Plane<'_>) -> Result<wgpu::TextureView> {
        let image = plane.image;
        let samples = image.sample_count();
        if plane.aspect() == TextureAspect::Color && samples == 1 {
            return self.sampled_planes(
                wgpu::TextureViewDimension::D2,
                std::slice::from_ref(image),
                1,
                plane.srgb,
            );
        }
        let single = TextureView {
            aspect: plane.aspect(),
            levels: Rc::from([image.clone()]),
            layer_mips: None,
            srgb: plane.srgb,
            depth_or_array_layers: 1,
            dimension: if samples == 1 {
                TextureDimension::D2
            } else {
                TextureDimension::D2Ms
            },
            ..plane.view.clone()
        };
        let planes = if single.aspect != TextureAspect::Color {
            self.depth_shader_view(&single)?
        } else if self.uses_packed_samples(image) {
            self.software_sampled_planes(image)?
        } else {
            self.multisampled_color_array(&single)?
        };
        Ok(planes.texture().create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2),
            base_array_layer: plane.sample,
            array_layer_count: Some(1),
            base_mip_level: 0,
            mip_level_count: Some(1),
            usage: Some(wgpu::TextureUsages::TEXTURE_BINDING),
            ..Default::default()
        }))
    }
}

#[derive(Default)]
struct SparseProjection {
    kind: u32,
    widths: [u32; 4],
    swap_rb: bool,
}

fn sparse_projection(
    format: PixelFormat,
    aspect: TextureAspect,
    srgb: bool,
) -> Option<SparseProjection> {
    use PixelFormat::{Typed, Z16, Z24S8, Z32Float, Z32FloatS8};
    let kind = match (format, aspect) {
        (Z16, TextureAspect::Depth) => 9,
        (Z24S8, TextureAspect::Depth) => 10,
        (Z32Float | Z32FloatS8, TextureAspect::Depth) => 11,
        (Z24S8, TextureAspect::Stencil) => 12,
        (Z32FloatS8, TextureAspect::Stencil) => 13,
        (Typed(TypedFormat::Rgb9E5Float), TextureAspect::Color) => 14,
        (Typed(TypedFormat::Rgb10A2XrBias), TextureAspect::Color) => 15,
        (_, TextureAspect::Color) => {
            let color = ColorLayout::select(format)?;
            let kind = if srgb && color.kind == Kind::Unorm {
                Kind::Srgb
            } else {
                color.kind
            };
            let swap_rb = crate::webgpu::tiled::swaps_color_channels(format);
            return Some(SparseProjection {
                kind: kind as u32,
                swap_rb,
                widths: color.widths,
            });
        }
        _ => return None,
    };
    Some(SparseProjection {
        kind,
        ..Default::default()
    })
}

struct SparseBlockLayout {
    transfer: wgpu::TextureFormat,
    decode: Option<wgpu::TextureFormat>,
}

fn sparse_block_layout(
    features: wgpu::Features,
    format: CompressedFormat,
) -> Result<SparseBlockLayout> {
    let projected = crate::webgpu::compressed::Layout::select(
        format,
        features,
        wgpu::TextureDimension::D2,
        4,
        4,
    )
    .format();
    if projected.block_dimensions() == (4, 4) {
        return Ok(SparseBlockLayout {
            transfer: projected,
            decode: None,
        });
    }
    let transfer = if format.block_bytes() == 8 {
        wgpu::TextureFormat::Rg32Uint
    } else {
        wgpu::TextureFormat::Rgba32Uint
    };
    Ok(SparseBlockLayout {
        transfer,
        decode: Some(projected),
    })
}

fn tile_data_span(
    tile: &TilePlane,
    block: u32,
    span: impl Fn(u32, u32) -> Result<(u32, u32, u32)>,
) -> Result<Option<(u32, Option<u32>)>> {
    crate::webgpu::tiled::linear_tile_span(tile.rectangle, tile.index, block, span)
}

fn transfer_sparse_blocks(
    encoder: &mut wgpu::CommandEncoder,
    (source, destination): (&wgpu::Buffer, &wgpu::Texture),
    tile: &TilePlane,
    span: impl Fn(u32, u32) -> Result<(u32, u32, u32)>,
) -> Result<()> {
    let Rect {
        left,
        top,
        right,
        bottom,
    } = tile.rectangle;
    let block = destination.format().block_dimensions().0;
    if let Some((offset, pitch)) = tile_data_span(tile, 4, &span)?
        && (bottom - top <= 4
            || pitch.is_some_and(|pitch| pitch.is_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)))
    {
        encoder.copy_buffer_to_texture(
            copy_source(source, offset, pitch),
            copy_texture(destination, 0, 0),
            crate::webgpu::image::extent(
                (right - left).div_ceil(4) * block,
                (bottom - top).div_ceil(4) * block,
            ),
        );
        return Ok(());
    }
    for y in (top..bottom).step_by(4) {
        let mut x = left;
        while x < right {
            let (page, offset, available) = span(x, y)?;
            let width = available.min(right - x);
            if page == tile.index {
                encoder.copy_buffer_to_texture(
                    copy_source(source, offset, None),
                    copy_texture(destination, (x - left) / 4 * block, (y - top) / 4 * block),
                    crate::webgpu::image::extent(width.div_ceil(4) * block, block),
                );
            }
            x += width;
        }
    }
    Ok(())
}

pub(super) fn tiled_format_supported(features: wgpu::Features, format: PixelFormat) -> bool {
    match format {
        PixelFormat::Compressed(format) => sparse_block_layout(features, format).is_ok(),
        format => {
            let aspect = if format.attachment_depth() {
                TextureAspect::Depth
            } else {
                TextureAspect::Color
            };
            sparse_projection(format, aspect, false).is_some()
        }
    }
}

fn copy_source(
    buffer: &wgpu::Buffer,
    offset: u32,
    bytes_per_row: Option<u32>,
) -> wgpu::TexelCopyBufferInfo<'_> {
    wgpu::TexelCopyBufferInfo {
        buffer,
        layout: wgpu::TexelCopyBufferLayout {
            offset: u64::from(offset),
            bytes_per_row,
            rows_per_image: None,
        },
    }
}

fn copy_texture(texture: &wgpu::Texture, x: u32, y: u32) -> wgpu::TexelCopyTextureInfo<'_> {
    wgpu::TexelCopyTextureInfo {
        texture,
        mip_level: 0,
        origin: wgpu::Origin3d { x, y, z: 0 },
        aspect: wgpu::TextureAspect::All,
    }
}

fn transfer_buffer(device: &wgpu::Device, size: u64, label: &str) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size,
        usage: wgpu::BufferUsages::STORAGE
            | wgpu::BufferUsages::COPY_SRC
            | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

impl Cache {
    fn pipeline(
        &mut self,
        device: &wgpu::Device,
        component: TextureComponent,
    ) -> &wgpu::ComputePipeline {
        let (index, scalar, sample_type) = match component {
            TextureComponent::Float => (
                0,
                "f32",
                wgpu::TextureSampleType::Float { filterable: false },
            ),
            TextureComponent::Uint => (1, "u32", wgpu::TextureSampleType::Uint),
            TextureComponent::Sint => (2, "i32", wgpu::TextureSampleType::Sint),
        };
        self.uploads[index].get_or_insert_with(|| {
            let entry = |binding, ty| wgpu::BindGroupLayoutEntry {
                binding,
                ty,
                visibility: wgpu::ShaderStages::COMPUTE,
                count: None,
            };
            let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("Direct3D sampled atlas upload layout"),
                entries: &[
                    entry(
                        0,
                        wgpu::BindingType::Texture {
                            sample_type,
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                    ),
                    entry(
                        1,
                        wgpu::BindingType::StorageTexture {
                            access: wgpu::StorageTextureAccess::WriteOnly,
                            format: FORMAT,
                            view_dimension: wgpu::TextureViewDimension::D2Array,
                        },
                    ),
                    entry(
                        2,
                        wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: NonZeroU64::new(32),
                        },
                    ),
                ],
            });
            let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("Direct3D sampled atlas upload pipeline layout"),
                bind_group_layouts: &[Some(&layout)],
                immediate_size: 0,
            });
            let source = include_str!("atlas_upload.wgsl").replace("SCALAR", scalar);
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("Direct3D sampled atlas upload"),
                source: wgpu::ShaderSource::Wgsl(source.into()),
            });
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("Direct3D sampled atlas upload"),
                layout: Some(&pipeline_layout),
                module: &module,
                entry_point: Some("upload"),
                compilation_options: Default::default(),
                cache: None,
            })
        })
    }
}
