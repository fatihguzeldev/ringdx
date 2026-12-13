use super::super::{
    Renderer, Result,
    compute::{stage_buffers, typed},
    image,
    software::buffers::Arena,
};
use super::{srv, uav};
use crate::{
    graphics::{
        AddressMode, Image, PixelFormat, RenderError,
        modern::{
            ComponentMapping, Draw, Filter, Pipeline, SAMPLED_RESOURCE_GROUP, SamplerBinding,
            SamplerDesc, SamplerReduction, StorageView, TEXTURE_LOAD_DEFAULTS_BINDING,
            TextureAspect, TextureBindings, TextureComponent, TextureDimension, TextureView,
        },
    },
    shaders::dxbc::{
        ComputeShader, HULL_SAMPLED_BASE, PIXEL_STORAGE_TEXTURE_BASE, ResourceStage, SamplePair,
        SampledResources, SamplerUse, StorageTextureUse, StorageUse, TEXTURE_CENTER_OFFSET,
        TEXTURE_FEEDBACK_OFFSET, TEXTURE_MAPPING_OFFSET, TEXTURE_METADATA_VECTORS,
        TEXTURE_PRESENT_OFFSET, TEXTURE_RASTER_OFFSET, TEXTURE_VIEW_OFFSET, TextureUse,
        native_sampled_binding, raster_srv_binding, texture_metadata_vectors,
    },
};
use std::{
    borrow::Cow,
    collections::HashMap,
    num::NonZeroU64,
    rc::{Rc, Weak},
};
use wgpu::util::DeviceExt;

pub(in crate::webgpu) mod atlas;
mod border;

pub(in crate::webgpu) fn needs_atlas(textures: &[TextureUse], limits: &wgpu::Limits) -> bool {
    let limit = limits.max_sampled_textures_per_shader_stage as usize;
    if textures.len() <= limit {
        return false;
    }
    let mut sampled = [0usize; 2];
    textures.iter().filter(|t| !t.feedback_only).any(|texture| {
        let count = &mut sampled[stage_index(texture.stage)];
        *count += 1;
        *count > limit
    })
}

pub(in crate::webgpu) const GROUP: u32 = SAMPLED_RESOURCE_GROUP;

pub(in crate::webgpu) fn raster_samples(draw: &Draw<'_>) -> [u32; 2] {
    [
        draw.attachments().next().map_or(1, Image::sample_count),
        u32::from(draw.sample_pattern == crate::graphics::modern::SamplePattern::Center),
    ]
}

fn stage_index(stage: ResourceStage) -> usize {
    match stage {
        ResourceStage::Vertex
        | ResourceStage::Compute
        | ResourceStage::Geometry
        | ResourceStage::Hull
        | ResourceStage::Domain => 0,
        ResourceStage::Pixel => 1,
    }
}

fn visibility(stage: ResourceStage) -> wgpu::ShaderStages {
    match stage {
        ResourceStage::Vertex => wgpu::ShaderStages::VERTEX,
        ResourceStage::Pixel => wgpu::ShaderStages::FRAGMENT,
        ResourceStage::Compute
        | ResourceStage::Geometry
        | ResourceStage::Hull
        | ResourceStage::Domain => wgpu::ShaderStages::COMPUTE,
    }
}

fn draw_bindings<'a>(draw: &'a Draw<'_>, stage: ResourceStage) -> Option<TextureBindings<'a>> {
    match stage {
        ResourceStage::Geometry => draw.geometry.map(|geometry| geometry.resources),
        ResourceStage::Hull => draw
            .tessellation
            .map(|tessellation| tessellation.hull_resources),
        ResourceStage::Domain => draw
            .tessellation
            .map(|tessellation| tessellation.domain_resources),
        _ => {
            let lane = stage_index(stage);
            Some(TextureBindings {
                textures: draw.textures[lane],
                samplers: draw.samplers[lane],
            })
        }
    }
}

fn view<'a>(draw: &'a Draw<'_>, stage: ResourceStage, slot: u32) -> Option<&'a TextureView> {
    draw_bindings(draw, stage)?
        .textures
        .get(slot as usize)?
        .as_ref()
}

fn sampler(draw: &Draw<'_>, stage: ResourceStage, slot: u32) -> Option<SamplerBinding> {
    draw_bindings(draw, stage)?
        .samplers
        .get(slot as usize)
        .copied()
        .flatten()
}

#[derive(Clone, Debug, Default, Eq, Hash, PartialEq)]
pub(in crate::webgpu) struct SamplerSettings {
    slots: Option<Rc<[SamplerProgram]>>,
    textures: Option<Rc<[SamplerTexture]>>,
    extended: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
struct SamplerProgram {
    bias: u32,
    modes: u32,
    min: u32,
    max: u32,
    comparison: u32,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct SamplerTexture {
    texture: u32,
    sampler: u32,
    bound: bool,
    indexed_format: Option<(PixelFormat, TextureAspect)>,
    local_border: bool,
    color: [u32; 4],
    unorm: u32,
}

impl SamplerSettings {
    fn new(
        views: impl Iterator<Item = TextureUse>,
        samplers: impl Iterator<Item = SamplerUse>,
        pairs: impl Iterator<Item = SamplePair> + Clone,
        bindings: TextureBindings<'_>,
        atlas: bool,
    ) -> Self {
        let mut slots = Vec::new();
        // Linked samplers past the native bank always use shader addressing.
        // Do not grow the hot-path masks to the entire virtual sampler heap.
        let native_bit = |slot| 1u16.checked_shl(slot).unwrap_or_default();
        let mut overflow = false;
        let mut texture_slots = 0u16;
        let mut border_slots = 0u16;
        let mut indexed_slots = 0u128;
        let mut comparison = false;
        let mut extended = false;
        let clamped = pairs.clone().fold(0u16, |mask, pair| {
            if bindings
                .textures
                .get(pair.texture_slot as usize)
                .and_then(Option::as_ref)
                .is_some_and(|view| view.resource_min_lod > 0.0)
            {
                mask | native_bit(pair.sampler_slot)
            } else {
                mask
            }
        });
        for sampler in samplers {
            comparison |= sampler.comparison;
            let bit = native_bit(sampler.slot);
            overflow |= bit == 0;
            if sampler.indexed {
                // Values live in a GPU buffer. Only the paired texture format
                // influences generated code, never the current heap contents.
                indexed_slots |= 1u128 << sampler.slot;
                texture_slots |= bit;
                extended = true;
                continue;
            }
            let manual = atlas || sampler.manual || clamped & bit != 0;
            let state = bindings
                .samplers
                .get(sampler.slot as usize)
                .copied()
                .flatten()
                .or_else(|| (manual && !sampler.comparison).then(default_sampler));
            if sampler.comparison || manual {
                texture_slots |= bit;
                extended = true;
            }
            if let Some(state) = state {
                let desc = state.desc();
                let addresses = [desc.u, desc.v, desc.w];
                let border = addresses.contains(&AddressMode::Border);
                let mirror = state.mirror_once();
                let reduced = state.reduction() != SamplerReduction::Weighted;
                let custom_addressing = border || mirror.contains(&true) || reduced;
                let emulated = sampler.comparison || manual || custom_addressing;
                let bias = state.lod_bias().to_bits();
                if !emulated && bias == 0 {
                    continue;
                }
                let slot = sampler.slot as usize;
                if slots.len() <= slot {
                    slots.resize(slot + 1, SamplerProgram::default());
                }
                let program = &mut slots[slot];
                program.bias = bias;
                if emulated {
                    extended = true;
                    if atlas || custom_addressing {
                        program.modes = 1 << 31;
                    }
                    program.modes |= state.addressed_modes();
                    program.min = desc.lod_min.to_bits();
                    program.max = desc.lod_max.to_bits();
                    program.comparison = state.comparison().map_or(0, |op| op as u32 + 1);
                }
                if border {
                    texture_slots |= bit;
                    border_slots |= bit;
                }
                if reduced {
                    texture_slots |= bit;
                }
            }
        }
        let textures = (texture_slots != 0 || overflow).then(|| {
            // An indexed SRV can pair with an ordinary sampler and vice versa.
            let mut indexed_views = 0u128;
            let mut mixed_views = 0u128;
            for texture in views.filter(|v| v.indexed) {
                let bit = 1u128 << texture.slot;
                indexed_views |= bit;
                if atlas
                    && (border_slots != 0 || indexed_slots != 0 || overflow || comparison)
                    && let Some(Some(view)) = bindings.textures.get(texture.slot as usize)
                    && atlas::mixed_borders(texture, view)
                {
                    mixed_views |= bit;
                }
            }
            pairs
                .filter(|pair| {
                    let bit = native_bit(pair.sampler_slot);
                    bit == 0 || texture_slots & bit != 0
                })
                .map(|pair| {
                    let view = bindings
                        .textures
                        .get(pair.texture_slot as usize)
                        .and_then(Option::as_ref);
                    let format = view.and_then(|view| {
                        let image = view.levels.first()?;
                        let indexed = indexed_views & (1u128 << pair.texture_slot) != 0;
                        Some((image.format().sampling_format(indexed), view.aspect))
                    });
                    let bit = native_bit(pair.sampler_slot);
                    let state = bindings
                        .samplers
                        .get(pair.sampler_slot as usize)
                        .copied()
                        .flatten();
                    let border = border_slots & bit != 0
                        || bit == 0
                            && state.is_some_and(|s| {
                                let d = s.desc();
                                [d.u, d.v, d.w].contains(&AddressMode::Border)
                            });
                    let indexed =
                        indexed_slots.checked_shr(pair.sampler_slot).unwrap_or(0) & 1 != 0;
                    let local_border = (border || indexed || pair.comparison)
                        && mixed_views & (1u128 << pair.texture_slot) != 0;
                    let color = if border {
                        format.map_or([0; 4], |(format, aspect)| {
                            let input = state.map_or([0.; 4], SamplerBinding::border_color);
                            if local_border {
                                input
                            } else {
                                border::color(format, aspect, input)
                            }
                            .map(f32::to_bits)
                        })
                    } else {
                        [0; 4]
                    };
                    SamplerTexture {
                        texture: pair.texture_binding(),
                        sampler: SamplerUse::binding_for(pair.stage, pair.sampler_slot),
                        bound: format.is_some(),
                        indexed_format: format.filter(|_| indexed && !local_border),
                        local_border,
                        color,
                        unorm: if pair.comparison && !local_border {
                            view.and_then(comparison_bits).unwrap_or(0)
                        } else {
                            0
                        },
                    }
                })
                // Identical to the generated defaults; avoid searching and
                // rebuilding a large source string for each ordinary pair.
                .filter(|t| {
                    !t.bound
                        || t.unorm != 0
                        || t.local_border
                        || t.indexed_format.is_some()
                        || t.color != [0; 4]
                })
                .collect()
        });
        Self {
            slots: (extended || !slots.is_empty()).then(|| slots.into()),
            textures,
            extended,
        }
    }

    pub fn draw(draw: &Draw<'_>, stage: ResourceStage, atlas: bool) -> Self {
        let lane = stage_index(stage);
        Self::new(
            draw.pipeline
                .textures()
                .iter()
                .copied()
                .filter(|view| view.stage == stage),
            draw.pipeline
                .samplers()
                .iter()
                .copied()
                .filter(|sampler| sampler.stage == stage),
            draw.pipeline
                .sample_pairs()
                .iter()
                .copied()
                .filter(|pair| pair.stage == stage),
            TextureBindings {
                textures: draw.textures[lane],
                samplers: draw.samplers[lane],
            },
            atlas,
        )
    }

    pub fn compute_atlas(
        shader: &ComputeShader,
        bindings: TextureBindings<'_>,
        atlas: bool,
    ) -> Self {
        Self::new(
            shader.textures().iter().copied(),
            shader.samplers().iter().copied(),
            shader.sample_pairs().iter().copied(),
            bindings,
            atlas,
        )
    }

    pub(in crate::webgpu) fn software_stage(
        draw: &Draw<'_>,
        resources: SampledResources<'_>,
        stage: ResourceStage,
        atlas: bool,
    ) -> Self {
        draw_bindings(draw, stage).map_or_else(Self::default, |bindings| {
            Self::new(
                resources
                    .textures
                    .iter()
                    .copied()
                    .filter(|view| view.stage == stage),
                resources
                    .samplers
                    .iter()
                    .copied()
                    .filter(|sampler| sampler.stage == stage),
                resources
                    .pairs
                    .iter()
                    .copied()
                    .filter(|pair| pair.stage == stage),
                bindings,
                atlas,
            )
        })
    }

    pub fn stage_atlas(
        resources: SampledResources<'_>,
        bindings: TextureBindings<'_>,
        atlas: bool,
    ) -> Self {
        Self::new(
            resources.textures.iter().copied(),
            resources.samplers.iter().copied(),
            resources.pairs.iter().copied(),
            bindings,
            atlas,
        )
    }

    pub fn specialize<'a>(&self, mut source: Cow<'a, str>, stage: ResourceStage) -> Cow<'a, str> {
        let Some(settings) = self.slots.as_ref() else {
            return source;
        };
        for (
            slot,
            &SamplerProgram {
                bias,
                modes,
                min,
                max,
                comparison,
            },
        ) in settings.iter().enumerate()
        {
            if bias == 0 && modes == 0 {
                continue;
            }
            let binding = SamplerUse::binding_for(stage, slot as u32);
            let declaration = format!(
                "const dx_sampler_settings{binding} = vec4<u32>(0u);\nconst dx_sampler_bias{binding} = 0.0f;"
            );
            if let Some(start) = source.find(&declaration) {
                source.to_mut().replace_range(
                    start..start + declaration.len(),
                    &format!(
                        "const dx_sampler_settings{binding} = vec4<u32>({comparison}u, {modes}u, {min}u, {max}u);\nconst dx_sampler_bias{binding} = {:?}f;",
                        f32::from_bits(bias),
                    ),
                );
            }
        }
        for border in self.textures.iter().flat_map(|textures| textures.iter()) {
            let name = format!("dx_sampler_border_{}_{}", border.texture, border.sampler);
            if border.local_border {
                let declaration = format!("const {name}_local = false;");
                if let Some(start) = source.find(&declaration) {
                    source.to_mut().replace_range(
                        start..start + declaration.len(),
                        &format!("const {name}_local = true;"),
                    );
                }
            }
            if let Some((format, aspect)) = border.indexed_format {
                let bounds =
                    format!("const {name}_lo = vec4<f32>(0.0);\nconst {name}_hi = vec4<f32>(1.0);");
                if let Some(start) = source.find(&bounds) {
                    let bound = |v| {
                        let [r, g, b, a] = border::color(format, aspect, [v; 4]);
                        format!("vec4<f32>({r:?}f, {g:?}f, {b:?}f, {a:?}f)")
                    };
                    source.to_mut().replace_range(
                        start..start + bounds.len(),
                        &format!(
                            "const {name}_lo = {};\nconst {name}_hi = {};",
                            bound(f32::MIN),
                            bound(f32::MAX),
                        ),
                    );
                }
            }
            let declaration = format!(
                "const {name} = vec4<f32>(0.0);\nconst {name}_bound = true;\nconst {name}_unorm = 0u;"
            );
            if let Some(start) = source.find(&declaration) {
                let [r, g, b, a] = border.color.map(f32::from_bits);
                source.to_mut().replace_range(
                    start..start + declaration.len(),
                    &format!(
                        "const {name} = vec4<f32>({r:?}f, {g:?}f, {b:?}f, {a:?}f);\nconst {name}_bound = {};\nconst {name}_unorm = {}u;",
                        border.bound, border.unorm,
                    ),
                );
            }
        }
        if self.extended {
            crate::shaders::dxbc::enable_extended_sampler_source(source)
        } else {
            source
        }
    }
}

#[derive(Clone, Copy)]
struct Resources<'a> {
    textures: &'a [TextureUse],
    samplers: &'a [SamplerUse],
    pairs: &'a [SamplePair],
    defaults: Option<wgpu::ShaderStages>,
    atlas: atlas::Mode,
    atlas_visibility: wgpu::ShaderStages,
    raster_samples: [u32; 2],
    pixel_uavs: &'a [StorageUse],
    pixel_counters: bool,
    pixel_storage: &'a [StorageTextureUse],
    buffer_srvs: [&'a [StorageUse]; 2],
}

struct StorageInputs<'a, 'b> {
    pixel_uavs: &'a [Option<StorageView>],
    typed: Option<&'b typed::Inputs<'a>>,
    buffer_srvs: [&'a [Option<StorageView>]; 2],
    arena: Option<&'b Arena>,
    software_bindings: Option<&'b SoftwareSampledBindings>,
}

impl<'a, 'b> StorageInputs<'a, 'b> {
    fn draw(draw: &Draw<'a>, typed: Option<&'b typed::Inputs<'a>>) -> Self {
        Self {
            pixel_uavs: draw.pixel_uavs,
            typed,
            buffer_srvs: draw.buffer_srvs,
            arena: None,
            software_bindings: None,
        }
    }
}

impl<'a> From<&'a Pipeline> for Resources<'a> {
    fn from(program: &'a Pipeline) -> Self {
        Self {
            textures: program.textures(),
            samplers: program.samplers(),
            pairs: program.sample_pairs(),
            pixel_uavs: &program.pixel_uavs,
            pixel_counters: program.pixel_uav_counter_mask() != 0,
            pixel_storage: &program.pixel_storage_textures,
            buffer_srvs: [&program.buffer_srvs[0], &program.buffer_srvs[1]],
            defaults: program
                .uses_texture_metadata()
                .then_some(wgpu::ShaderStages::VERTEX_FRAGMENT),
            raster_samples: [0; 2],
            atlas: atlas::Mode::default(),
            atlas_visibility: wgpu::ShaderStages::NONE,
        }
    }
}

impl<'a> From<&'a ComputeShader> for Resources<'a> {
    fn from(program: &'a ComputeShader) -> Self {
        Self {
            textures: program.textures(),
            samplers: program.samplers(),
            pairs: program.sample_pairs(),
            pixel_uavs: &[],
            pixel_counters: false,
            pixel_storage: &[],
            buffer_srvs: [&[], &[]],
            defaults: program
                .uses_texture_metadata()
                .then_some(wgpu::ShaderStages::COMPUTE),
            raster_samples: [0; 2],
            atlas: atlas::Mode::default(),
            atlas_visibility: wgpu::ShaderStages::NONE,
        }
    }
}

impl<'a> From<SampledResources<'a>> for Resources<'a> {
    fn from(resources: SampledResources<'a>) -> Self {
        Self {
            textures: resources.textures,
            samplers: resources.samplers,
            pairs: resources.pairs,
            pixel_uavs: &[],
            pixel_counters: false,
            pixel_storage: &[],
            buffer_srvs: [&[], &[]],
            defaults: resources
                .uses_texture_metadata()
                .then_some(wgpu::ShaderStages::COMPUTE),
            raster_samples: [0; 2],
            atlas: atlas::Mode::default(),
            atlas_visibility: wgpu::ShaderStages::NONE,
        }
    }
}

impl Resources<'_> {
    fn needs_filtering(&self, texture: TextureUse) -> bool {
        self.atlas.retains(texture.binding()) && needs_filtering(self.pairs, texture)
    }

    fn compares(self, texture: TextureUse) -> bool {
        self.pairs.iter().any(|pair| {
            pair.stage == texture.stage && pair.texture_slot == texture.slot && pair.comparison
        })
    }

    fn native_samplers(self) -> impl Iterator<Item = SamplerUse> {
        self.samplers.iter().copied().filter(move |sampler| {
            sampler.native
                && (!self.atlas.enabled()
                    || self.pairs.iter().any(|pair| {
                        pair.stage == sampler.stage
                            && pair.sampler_slot == sampler.slot
                            && pair.filters
                            && self.atlas.retains(pair.texture_binding())
                            && self.textures.iter().any(|texture| {
                                texture.binding() == pair.texture_binding()
                                    && !texture.addressed_cube
                            })
                    }))
        })
    }
}

fn needs_filtering(pairs: &[SamplePair], texture: TextureUse) -> bool {
    !texture.addressed_cube
        && pairs.iter().any(|pair| {
            pair.stage == texture.stage && pair.texture_slot == texture.slot && pair.filters
        })
}

pub(in crate::webgpu) fn tiled_sample_format_supported(
    features: wgpu::Features,
    format: PixelFormat,
) -> bool {
    atlas::tiled_format_supported(features, format)
}

pub(in crate::webgpu) fn draw_atlas(
    draw: &Draw<'_>,
    declarations: &[TextureUse],
    pairs: &[SamplePair],
    limits: &wgpu::Limits,
    features: wgpu::Features,
) -> atlas::Mode {
    atlas::Mode::select(declarations, pairs, limits, features, |binding| {
        view(draw, binding.stage, binding.slot)
    })
}

#[derive(Default)]
pub(in crate::webgpu) struct SoftwareSampledBindings(Vec<(u32, u32)>);

impl SoftwareSampledBindings {
    pub(in crate::webgpu) fn new(
        resources: SampledResources<'_>,
        atlas: atlas::Mode,
        limit: u32,
    ) -> Result<Self> {
        if resources
            .textures
            .iter()
            .all(|texture| texture.binding() < limit)
            && resources
                .samplers
                .iter()
                .all(|sampler| sampler.binding() < limit)
        {
            return Ok(Self::default());
        }
        let resources = Resources {
            atlas,
            ..resources.into()
        };
        let live = resources
            .textures
            .iter()
            .filter(|t| !t.feedback_only)
            .map(|texture| texture.binding())
            .filter(|&binding| atlas.retains(binding))
            .chain(resources.native_samplers().map(SamplerUse::binding));
        let mut occupied = vec![false; limit as usize];
        let mut overflow = Vec::new();
        for binding in live {
            if let Some(slot) = occupied.get_mut(binding as usize) {
                *slot = true;
            } else {
                overflow.push(binding);
            }
        }
        overflow.sort_unstable();
        overflow.dedup();
        let available = (0..limit).filter(|&binding| {
            // Storage and atlas declarations share group 1. Vertex buffer
            // SRV declarations use group 0, leaving their range free here.
            !(TEXTURE_LOAD_DEFAULTS_BINDING..raster_srv_binding(0, 0)).contains(&binding)
                && !(raster_srv_binding(1, 0)..HULL_SAMPLED_BASE).contains(&binding)
                && !occupied[binding as usize]
        });
        let count = overflow.len();
        let bindings: Vec<_> = overflow.into_iter().zip(available).collect();
        if bindings.len() != count {
            return Err(RenderError::Unsupported);
        }
        Ok(Self(bindings))
    }

    pub(in crate::webgpu) fn layout(
        &self,
        device: &wgpu::Device,
        sampled: SampledResources<'_>,
        atlas: atlas::Mode,
    ) -> Option<wgpu::BindGroupLayout> {
        let resources = Resources {
            atlas,
            atlas_visibility: wgpu::ShaderStages::COMPUTE,
            ..sampled.into()
        };
        let entries = resource_entries(
            resources,
            |_| wgpu::ShaderStages::COMPUTE,
            None,
            |binding| self.physical(binding),
        )?;
        Some(create_layout(device, &entries))
    }

    fn physical(&self, logical: u32) -> u32 {
        self.0
            .binary_search_by_key(&logical, |&(binding, _)| binding)
            .map_or(logical, |index| self.0[index].1)
    }

    pub(in crate::webgpu) fn specialize(&self, source: String) -> String {
        let declaration = "@group(1) @binding(";
        if self.0.is_empty() {
            return source;
        }
        let mut result = String::with_capacity(source.len());
        let mut rest = source.as_str();
        while let Some((head, tail)) = rest.split_once(declaration) {
            let (binding, tail) = tail.split_once(')').expect("WGSL resource binding");
            let logical = binding.parse().expect("WGSL numeric binding");
            result.push_str(head);
            result.push_str(declaration);
            result.push_str(&self.physical(logical).to_string());
            result.push(')');
            rest = tail;
        }
        result.push_str(rest);
        result
    }
}

pub(in crate::webgpu) fn software_draw_atlas(
    draw: &Draw<'_>,
    resources: SampledResources<'_>,
    limits: &wgpu::Limits,
    features: wgpu::Features,
) -> atlas::Mode {
    let reduced_cubes = resources.textures.iter().any(|binding| {
        !binding.addressed_cube
            && matches!(
                binding.dimension,
                TextureDimension::Cube | TextureDimension::CubeArray
            )
            && resources.pairs.iter().any(|pair| {
                pair.stage == binding.stage
                    && pair.texture_slot == binding.slot
                    && pair.filters
                    && sampler(draw, pair.stage, pair.sampler_slot)
                        .is_some_and(|state| state.reduction() != SamplerReduction::Weighted)
            })
    });
    let tiled_buffers = draw
        .buffer_srvs
        .into_iter()
        .chain(draw.geometry.map(|stage| stage.shader_resources))
        .chain(
            draw.tessellation
                .into_iter()
                .flat_map(|stages| [stages.hull_buffers, stages.domain_buffers]),
        )
        .flat_map(|slots| slots.iter().flatten())
        .any(|view| view.buffer.tiled_resource().is_some());
    atlas::Mode::select_software(resources, limits, features, reduced_cubes, |binding| {
        view(draw, binding.stage, binding.slot)
    })
    .with_tiled_buffers(tiled_buffers)
}

pub(super) fn validate(
    draw: &Draw<'_>,
    limits: &wgpu::Limits,
    features: wgpu::Features,
    atlas: atlas::Mode,
) -> Result<()> {
    let textures = draw.pipeline.textures();
    let samplers = draw.pipeline.samplers();
    if !draw.pipeline.uses_texture_metadata() && samplers.is_empty() {
        return Ok(());
    }
    if limits.max_bind_groups <= GROUP {
        return Err(RenderError::Unsupported);
    }
    if draw.pipeline.uses_texture_metadata()
        && TEXTURE_LOAD_DEFAULTS_BINDING >= limits.max_bindings_per_bind_group
    {
        return Err(RenderError::Unsupported);
    }
    let mut program = Resources::from(draw.pipeline.as_ref());
    if atlas.enabled() && atlas::METADATA >= limits.max_bindings_per_bind_group {
        return Err(RenderError::Unsupported);
    }
    program.atlas = atlas;
    let mut texture_counts = [atlas.binding_count(); 2];
    for &binding in textures {
        if !binding.feedback_only
            && native_sampled_binding(binding.binding()) >= limits.max_bindings_per_bind_group
        {
            return Err(RenderError::Unsupported);
        }
        let multisampled = binding.dimension.is_multisampled();
        if multisampled && !matches!(binding.samples, 0 | 2 | 4 | 8 | 16) {
            return Err(RenderError::Unsupported);
        }
        texture_counts[stage_index(binding.stage)] +=
            u32::from(!binding.feedback_only && atlas.retains(binding.binding()));
        if let Some(view) = view(draw, binding.stage, binding.slot) {
            validate_view(binding, view, program.needs_filtering(binding), features)?;
            if program.compares(binding) && !supports_comparison(view) {
                return Err(RenderError::Unsupported);
            }
            if view
                .levels
                .iter()
                .any(|level| draw.conflicts_texture(level, view.aspect))
            {
                return Err(RenderError::InvalidCall);
            }
        }
    }
    let mut sampler_counts = [0; 2];
    for &binding in samplers {
        if binding.native {
            if native_sampled_binding(binding.binding()) >= limits.max_bindings_per_bind_group {
                return Err(RenderError::Unsupported);
            }
            sampler_counts[stage_index(binding.stage)] += 1;
        }
        if !valid_sampler(sampler(draw, binding.stage, binding.slot), binding) {
            return Err(RenderError::InvalidCall);
        }
    }
    if texture_counts
        .into_iter()
        .any(|n| n > limits.max_sampled_textures_per_shader_stage)
        || sampler_counts
            .into_iter()
            .any(|n| n > limits.max_samplers_per_shader_stage)
    {
        return Err(RenderError::Unsupported);
    }
    Ok(())
}

fn valid_sampler(sampler: Option<SamplerBinding>, binding: SamplerUse) -> bool {
    sampler.is_none_or(|state| {
        let desc = state.desc();
        state.comparison().is_some() == binding.comparison
            && desc.lod_min.is_finite()
            && desc.lod_max.is_finite()
            && desc.lod_min <= desc.lod_max
    })
}

fn supports_comparison(view: &TextureView) -> bool {
    // A comparison requires scalar views. Each selected color view
    // quantizes the reference to its own precision before the comparison.
    comparison_bits(view).is_some()
        && (view.aspect != TextureAspect::Color
            || view
                .levels
                .iter()
                .take(view.depth_or_array_layers as usize)
                .all(|image| image.format().comparison_unorm_bits().is_some()))
}

fn comparison_bits(view: &TextureView) -> Option<u32> {
    if view.aspect == TextureAspect::Stencil {
        return None;
    }
    view.levels.first()?.format().comparison_unorm_bits()
}

fn validate_sample_format(
    component: TextureComponent,
    format: PixelFormat,
    filter: bool,
    features: wgpu::Features,
) -> Result<()> {
    if let PixelFormat::Typed(format) = format {
        let layout = crate::webgpu::typed::Layout::select(format, features)
            .ok_or(RenderError::Unsupported)?;
        let actual = layout.format().sample_type(None, Some(features));
        match (component, actual) {
            (TextureComponent::Float, Some(wgpu::TextureSampleType::Float { filterable }))
                if !filter || filterable => {}
            (TextureComponent::Uint, Some(wgpu::TextureSampleType::Uint))
            | (TextureComponent::Sint, Some(wgpu::TextureSampleType::Sint))
                if !filter => {}
            _ => return Err(RenderError::InvalidCall),
        }
    } else if component != TextureComponent::Float {
        return Err(RenderError::InvalidCall);
    }
    Ok(())
}

fn validate_view(
    binding: TextureUse,
    view: &TextureView,
    filter: bool,
    features: wgpu::Features,
) -> Result<()> {
    let multisampled = binding.dimension.is_multisampled();
    if view.dimension != binding.dimension
        || view.levels.is_empty()
        || view.layer_mips.is_some() && (!binding.indexed || multisampled)
        || !view.resource_min_lod.is_finite()
        || view.resource_min_lod < 0.0
    {
        return Err(RenderError::InvalidCall);
    }
    if view.aspect != TextureAspect::Color {
        return validate_depth_view(binding, view, filter, features);
    }
    let array = binding.dimension == TextureDimension::D2MsArray;
    let first = &view.levels[0];
    if array
        && (view.levels.len() != view.depth_or_array_layers as usize
            || view.srgb != first.format().is_srgb())
    {
        return Err(RenderError::InvalidCall);
    }
    validate_sample_format(binding.component, first.format(), filter, features)?;
    for level in view.levels.iter() {
        if binding.indexed && !first.format().shares_indexed_sampling(level.format()) {
            validate_sample_format(binding.component, level.format(), filter, features)?;
        }
        if array
            && (level.sample_count() != first.sample_count()
                || !binding.indexed
                    && (level.format() != first.format() || level.bounds() != first.bounds()))
        {
            return Err(RenderError::InvalidCall);
        }
        if level.leased() {
            return Err(RenderError::WouldBlock);
        }
        let samples = level.sample_count();
        let compatible_samples = if multisampled {
            matches!(samples, 2 | 4 | 8 | 16)
                && (binding.samples == 0 || binding.samples == samples)
        } else {
            samples == 1
        };
        if !compatible_samples
            || binding.uses_array_samples()
                && super::super::software::color_kind(level.format()).is_none()
            || !matches!(
                level.format(),
                PixelFormat::Compressed(_) | PixelFormat::PackedRgb(_) | PixelFormat::Typed(_)
            ) && image::format(level)? != image::COLOR
        {
            return Err(RenderError::Unsupported);
        }
    }
    Ok(())
}

fn validate_depth_view(
    binding: TextureUse,
    view: &TextureView,
    filter: bool,
    features: wgpu::Features,
) -> Result<()> {
    let first = &view.levels[0];
    let samples = first.sample_count();
    use TextureDimension as D;
    let layers = view.depth_or_array_layers as usize;
    let uniform = view.layer_mips.is_none();
    if layers == 0 || uniform && !view.levels.len().is_multiple_of(layers) || view.srgb {
        return Err(RenderError::InvalidCall);
    }
    let compatible_shape = match binding.dimension {
        D::D1 => samples == 1 && layers == 1 && first.height() == 1,
        D::D1Array => samples == 1 && first.height() == 1,
        D::D2 => samples == 1 && layers == 1,
        D::D2Array => samples == 1,
        D::Cube => samples == 1 && layers == 6 && first.width() == first.height(),
        D::CubeArray => samples == 1 && layers.is_multiple_of(6) && first.width() == first.height(),
        D::D2Ms | D::D2MsArray => {
            matches!(samples, 2 | 4 | 8 | 16)
                && (binding.samples == 0 || binding.samples == samples)
                && binding.uses_array_samples()
                && view.levels.len() == layers
                && (binding.dimension == D::D2MsArray || layers == 1)
        }
        D::D3 => false,
    };
    let allowed_mips = u32::BITS - first.width().max(first.height()).leading_zeros();
    if !compatible_shape || uniform && view.levels.len() / layers > allowed_mips as usize {
        return Err(RenderError::Unsupported);
    }
    let compatible_aspect = match view.aspect {
        TextureAspect::Depth => {
            binding.component == TextureComponent::Float
                && (!filter || features.contains(wgpu::Features::FLOAT32_FILTERABLE))
        }
        TextureAspect::Stencil => binding.component == TextureComponent::Uint && !filter,
        TextureAspect::Color => false,
    };
    // A mixed indexed view must contain a depth attachment. An all-color
    // view uses the ordinary color path even if all its formats are scalar.
    if !compatible_aspect
        || !view
            .levels
            .iter()
            .take(layers)
            .any(|image| image.format().attachment_depth())
    {
        return Err(RenderError::InvalidCall);
    }
    for (subresource, level) in view.levels.iter().enumerate() {
        let mip = subresource / layers;
        if level.leased() {
            return Err(RenderError::WouldBlock);
        }
        let base = if binding.indexed {
            &view.levels[subresource % layers]
        } else {
            first
        };
        let format = level.format();
        if subresource == 0 || format != first.format() {
            if format.attachment_depth() {
                if view.aspect == TextureAspect::Stencil && !format.has_stencil() {
                    return Err(RenderError::InvalidCall);
                }
            } else if binding.indexed
                && view.aspect == TextureAspect::Depth
                && format.comparison_unorm_bits().is_some()
            {
                validate_sample_format(binding.component, format, filter, features)?;
            } else {
                return Err(RenderError::InvalidCall);
            }
        }
        if !binding.indexed && format != first.format()
            || level.sample_count() != samples
            // The atlas checks each variable-length chain against its own base.
            || uniform && (level.format() != base.format()
                || level.width() != (base.width() >> mip).max(1)
                || level.height() != (base.height() >> mip).max(1))
        {
            return Err(RenderError::InvalidCall);
        }
    }
    Ok(())
}

pub(in crate::webgpu) fn compute_layout_atlas(
    device: &wgpu::Device,
    program: &ComputeShader,
    atlas: atlas::Mode,
) -> Option<wgpu::BindGroupLayout> {
    resource_layout(
        device,
        Resources {
            atlas,
            atlas_visibility: wgpu::ShaderStages::COMPUTE,
            ..program.into()
        },
        |_| wgpu::ShaderStages::COMPUTE,
        None,
    )
}

pub(in crate::webgpu) fn stage_layout_atlas(
    device: &wgpu::Device,
    resources: SampledResources<'_>,
    atlas: atlas::Mode,
) -> Option<wgpu::BindGroupLayout> {
    resource_layout(
        device,
        Resources {
            atlas,
            atlas_visibility: wgpu::ShaderStages::COMPUTE,
            ..resources.into()
        },
        |_| wgpu::ShaderStages::COMPUTE,
        None,
    )
}

pub(in crate::webgpu) fn validate_stage_layout_atlas(
    limits: &wgpu::Limits,
    resources: SampledResources<'_>,
    uniforms: u32,
    atlas: bool,
) -> Result<()> {
    if uniforms + u32::from(resources.uses_texture_metadata())
        > limits.max_uniform_buffers_per_shader_stage
        || resources.uses_texture_metadata() && limits.max_bind_groups <= SAMPLED_RESOURCE_GROUP
        || atlas && atlas::METADATA >= limits.max_bindings_per_bind_group
        || !atlas
            && resources
                .textures
                .iter()
                .filter(|t| !t.feedback_only)
                .count() as u32
                > limits.max_sampled_textures_per_shader_stage
        || resources.samplers.iter().filter(|s| s.native).count() as u32
            > limits.max_samplers_per_shader_stage
        || resources.textures.iter().any(|texture| {
            !texture.feedback_only
                && native_sampled_binding(texture.binding()) >= limits.max_bindings_per_bind_group
        })
        || resources.samplers.iter().any(|sampler| {
            sampler.native
                && native_sampled_binding(sampler.binding()) >= limits.max_bindings_per_bind_group
        })
        || resources.uses_texture_metadata()
            && TEXTURE_LOAD_DEFAULTS_BINDING >= limits.max_bindings_per_bind_group
    {
        return Err(RenderError::Unsupported);
    }
    Ok(())
}

fn resource_layout(
    device: &wgpu::Device,
    program: Resources<'_>,
    visibility: fn(ResourceStage) -> wgpu::ShaderStages,
    formats: Option<&typed::Layout>,
) -> Option<wgpu::BindGroupLayout> {
    let entries = resource_entries(program, visibility, formats, native_sampled_binding)?;
    Some(create_layout(device, &entries))
}

fn resource_entries(
    program: Resources<'_>,
    visibility: fn(ResourceStage) -> wgpu::ShaderStages,
    formats: Option<&typed::Layout>,
    physical: impl Fn(u32) -> u32,
) -> Option<Vec<wgpu::BindGroupLayoutEntry>> {
    let textures = program.textures;
    let samplers = program.samplers;
    if program.defaults.is_none()
        && textures.is_empty()
        && samplers.is_empty()
        && program.pixel_uavs.is_empty()
        && formats.is_none_or(|layout| layout.formats.iter().all(Option::is_none))
        && program
            .buffer_srvs
            .iter()
            .all(|declarations| declarations.is_empty())
    {
        return None;
    }
    let mut entries = Vec::with_capacity(textures.len() + samplers.len());
    if program.atlas.enabled() {
        entries.extend(atlas::layout(program.atlas_visibility, program.atlas));
    }
    entries.extend(
        textures
            .iter()
            .filter(|texture| !texture.feedback_only && program.atlas.retains(texture.binding()))
            .map(|&texture| wgpu::BindGroupLayoutEntry {
                binding: physical(texture.binding()),
                visibility: visibility(texture.stage),
                ty: wgpu::BindingType::Texture {
                    sample_type: match texture.component {
                        TextureComponent::Float => wgpu::TextureSampleType::Float {
                            filterable: program.needs_filtering(texture),
                        },
                        TextureComponent::Uint => wgpu::TextureSampleType::Uint,
                        TextureComponent::Sint => wgpu::TextureSampleType::Sint,
                    },
                    view_dimension: view_dimension(sampling_dimension(texture)),
                    multisampled: texture.dimension == TextureDimension::D2Ms
                        && !texture.uses_array_samples(),
                },
                count: None,
            }),
    );
    entries.extend(
        program
            .native_samplers()
            .map(|sampler| wgpu::BindGroupLayoutEntry {
                binding: physical(sampler.binding()),
                visibility: visibility(sampler.stage),
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            }),
    );
    if let Some(visibility) = program.defaults {
        entries.push(wgpu::BindGroupLayoutEntry {
            binding: TEXTURE_LOAD_DEFAULTS_BINDING,
            visibility,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: NonZeroU64::new((texture_metadata_vectors(textures) * 16) as u64),
            },
            count: None,
        });
    }
    uav::layout(&mut entries, program.pixel_uavs, program.pixel_counters);
    srv::layout(&mut entries, program.buffer_srvs);
    if let Some(formats) = formats {
        typed::extend_layout(
            &mut entries,
            formats,
            program.pixel_storage,
            PIXEL_STORAGE_TEXTURE_BASE,
            wgpu::ShaderStages::FRAGMENT,
        );
    }
    Some(entries)
}

fn create_layout(
    device: &wgpu::Device,
    entries: &[wgpu::BindGroupLayoutEntry],
) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("Direct3D shader resources"),
        entries,
    })
}

struct View {
    source: Weak<[Image]>,
    layer_mips: Option<Rc<[u8]>>,
    revisions: Vec<(u64, u64)>,
    tile_revision: Option<[u64; 2]>,
    depth: u32,
    dimension: TextureDimension,
    srgb: bool,
    aspect: TextureAspect,
    min_lod: f32,
    first_mip: u32,
    first_layer: u32,
    components: ComponentMapping,
}

pub(in crate::webgpu) struct Bindings {
    pub group: wgpu::BindGroup,
    pub(in crate::webgpu) typed: Option<typed::Resources>,
    views: Vec<Option<View>>,
    storage: [Option<uav::Key>; crate::shaders::dxbc::UAV_SLOTS],
    srvs: [Vec<Option<srv::View>>; 2],
    samplers: Vec<Option<SamplerBinding>>,
    raster_samples: [u32; 2],
    atlas_slots: Option<Vec<TextureUse>>,
    atlas_mode: atlas::Mode,
    _atlas: Option<Rc<atlas::Atlas>>,
}

fn missing_alpha(format: PixelFormat) -> bool {
    matches!(
        format,
        PixelFormat::R8Unorm
            | PixelFormat::Rg8Unorm
            | PixelFormat::Xrgb8888
            | PixelFormat::Xrgb8888Srgb
            | PixelFormat::PackedRgb(_)
    ) || matches!(format, PixelFormat::Compressed(blocks) if blocks.lacks_alpha())
        || matches!(format, PixelFormat::Typed(format) if format.lacks_alpha())
}

impl Bindings {
    pub(super) fn matches(&self, draw: &Draw<'_>, typed: Option<&typed::Inputs<'_>>) -> bool {
        (!draw.pipeline.uses_texture_metadata() || self.raster_samples == raster_samples(draw))
            && self.matches_typed(typed)
            && self.matches_srvs(
                [&draw.pipeline.buffer_srvs[0], &draw.pipeline.buffer_srvs[1]],
                draw.buffer_srvs,
            )
            && self.matches_resources(
                Resources {
                    atlas: self.atlas_mode,
                    ..draw.pipeline.as_ref().into()
                },
                |binding| view(draw, binding.stage, binding.slot),
                |binding| sampler(draw, binding.stage, binding.slot),
                &uav::keys(&draw.pipeline.pixel_uavs, draw.pixel_uavs),
            )
    }

    fn matches_srvs(
        &self,
        declarations: [&[StorageUse]; 2],
        views: [&[Option<StorageView>]; 2],
    ) -> bool {
        (0..2).all(|stage| srv::matches(&self.srvs[stage], declarations[stage], views[stage]))
    }

    fn matches_typed(&self, typed: Option<&typed::Inputs<'_>>) -> bool {
        match (&self.typed, typed) {
            (Some(bound), Some(inputs)) => inputs.matches_resources(bound),
            (None, None) => true,
            _ => false,
        }
    }

    fn matches_resources<'a>(
        &self,
        program: Resources<'_>,
        view: impl Fn(TextureUse) -> Option<&'a TextureView>,
        sampler: impl Fn(SamplerUse) -> Option<SamplerBinding>,
        storage: &[Option<uav::Key>; crate::shaders::dxbc::UAV_SLOTS],
    ) -> bool {
        &self.storage == storage
            && self.atlas_mode == program.atlas
            && self.atlas_slots.as_deref() == program.atlas.enabled().then_some(program.textures)
            && self.views.len() == program.textures.len()
            && self
                .views
                .iter()
                .zip(program.textures)
                .all(|(old, binding)| match (old, view(*binding)) {
                    (None, None) => true,
                    (Some(old), Some(new)) => {
                        std::ptr::addr_eq(old.source.as_ptr(), Rc::as_ptr(&new.levels))
                            && old.tile_revision.is_some()
                            && old.tile_revision == program.atlas.tile_revision(new)
                            && old.layer_mips == new.layer_mips
                            && old.depth == new.depth_or_array_layers
                            && old.dimension == new.dimension
                            && old.srgb == new.srgb
                            && old.aspect == new.aspect
                            && old.min_lod == new.resource_min_lod
                            && old.first_mip == new.first_mip
                            && old.first_layer == new.first_layer
                            && old.components == new.components
                            && old
                                .revisions
                                .iter()
                                .map(|&(_, revision)| revision)
                                .eq(new.levels.iter().map(Image::revision))
                    }
                    _ => false,
                })
            && self
                .samplers
                .iter()
                .zip(program.native_samplers())
                .all(|(&old, binding)| old == sampler(binding).map(SamplerBinding::native_sampler))
    }

    pub(super) fn live(&self) -> bool {
        self.views
            .iter()
            .flatten()
            .all(|view| view.source.strong_count() != 0)
    }

    pub(in crate::webgpu) fn images(&self) -> impl Iterator<Item = u64> + '_ {
        self.views
            .iter()
            .flatten()
            .flat_map(|view| view.revisions.iter().map(|&(id, _)| id))
            .chain(self.typed.iter().flat_map(typed::Resources::images))
    }
}

#[derive(Default)]
pub(super) struct Cache {
    atlas: atlas::Cache,
    specialized: HashMap<TextureShapes, TextureShapeProgram>,
    zero: HashMap<(TextureDimension, TextureDimension, TextureComponent), wgpu::TextureView>,
    samplers: Vec<(SamplerBinding, wgpu::Sampler)>,
    sampled_layouts: HashMap<Vec<wgpu::BindGroupLayoutEntry>, wgpu::BindGroupLayout>,
    groups: [Option<(wgpu::BindGroupLayout, Rc<Bindings>)>; 2],
}

impl Cache {
    pub(super) fn layout(
        &mut self,
        device: &wgpu::Device,
        pipeline: &Pipeline,
        formats: Option<&typed::Layout>,
        atlas: atlas::Mode,
    ) -> Option<wgpu::BindGroupLayout> {
        let program = Resources {
            atlas,
            atlas_visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ..pipeline.into()
        };
        let entries = resource_entries(program, visibility, formats, native_sampled_binding)?;
        if !program.pixel_uavs.is_empty()
            || !program.pixel_storage.is_empty()
            || program
                .buffer_srvs
                .iter()
                .any(|declarations| !declarations.is_empty())
        {
            return Some(create_layout(device, &entries));
        }

        if let Some(layout) = self.sampled_layouts.get(&entries) {
            return Some(layout.clone());
        }
        if self.sampled_layouts.len() >= 64 {
            self.sampled_layouts.clear();
        }
        let layout = create_layout(device, &entries);
        self.sampled_layouts.insert(entries, layout.clone());
        Some(layout)
    }

    pub(super) fn retain(&mut self, mut keep: impl FnMut(&Bindings) -> bool) {
        for entry in &mut self.groups {
            if entry.as_ref().is_some_and(|(_, group)| !keep(group)) {
                *entry = None;
            }
        }
    }

    fn sampler(&mut self, device: &wgpu::Device, binding: Option<SamplerBinding>) -> wgpu::Sampler {
        let binding = binding.unwrap_or_else(default_sampler);
        if let Some((_, sampler)) = self.samplers.iter().find(|(key, _)| *key == binding) {
            return sampler.clone();
        }
        if self.samplers.len() == 32 {
            self.samplers.clear();
        }
        let sampler = create_sampler(device, binding);
        self.samplers.push((binding, sampler.clone()));
        sampler
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct TextureShapes {
    pipeline: *const Pipeline,
    arrays: [u128; 2],
    cubes: [u128; 2],
}

struct TextureShapeProgram {
    owner: Weak<Pipeline>,
    pipeline: Rc<Pipeline>,
}

impl Renderer {
    pub(super) fn specialize_texture_views(
        &mut self,
        draw: &Draw<'_>,
    ) -> Result<Option<Rc<Pipeline>>> {
        use crate::graphics::modern::SoftwareVertex;
        use crate::shaders::dxbc::{Pipeline as DxbcPipeline, Shader};

        let mut arrays = [0u128; 2];
        let mut cubes = [0u128; 2];
        for &binding in draw.pipeline.textures() {
            let stage = stage_index(binding.stage);
            let Some(view) = view(draw, binding.stage, binding.slot) else {
                continue;
            };
            if binding.dimension == TextureDimension::D2Ms
                && !binding.uses_array_samples()
                && (view.aspect != TextureAspect::Color
                    || view
                        .levels
                        .first()
                        .is_some_and(|image| self.uses_packed_samples(image)))
            {
                arrays[stage] |= 1u128 << binding.slot;
            }
            if !binding.addressed_cube
                && matches!(
                    binding.dimension,
                    TextureDimension::Cube | TextureDimension::CubeArray
                )
                && draw.pipeline.sample_pairs().iter().any(|pair| {
                    pair.stage == binding.stage
                        && pair.texture_slot == binding.slot
                        && pair.filters
                        && (view.resource_min_lod > 0.0
                            || sampler(draw, pair.stage, pair.sampler_slot).is_some_and(|state| {
                                state.reduction() != SamplerReduction::Weighted
                            }))
                })
            {
                cubes[stage] |= 1u128 << binding.slot;
            }
        }
        if arrays == [0, 0] && cubes == [0, 0] {
            return Ok(None);
        }
        let key = TextureShapes {
            pipeline: Rc::as_ptr(draw.pipeline),
            arrays,
            cubes,
        };
        let variants = &mut self.modern.texture_cache.specialized;
        if let Some(program) = variants.get(&key)
            && program.owner.strong_count() > 0
        {
            return Ok(Some(program.pipeline.clone()));
        }
        variants.retain(|_, program| program.owner.strong_count() > 0);
        if variants.len() == 32 {
            variants.clear();
        }
        let mut pipeline = draw.pipeline.as_ref().clone();
        let stages = pipeline.software.as_mut().ok_or(RenderError::Unsupported)?;
        if let SoftwareVertex::Guest(vertex) = &mut stages.vertex
            && (arrays[0] != 0 || cubes[0] != 0)
        {
            *vertex = Rc::new(vertex.with_texture_views(arrays[0], cubes[0]));
        }
        if let Some(pixel) = &mut stages.pixel
            && (arrays[1] != 0 || cubes[1] != 0)
        {
            *pixel = Rc::new(pixel.with_texture_views(arrays[1], cubes[1]));
        }
        let captured;
        let vertex = match &stages.vertex {
            SoftwareVertex::Guest(shader) => shader.as_ref(),
            SoftwareVertex::Captured { outputs, .. } => {
                captured =
                    Shader::from_captured_outputs(outputs).map_err(|_| RenderError::InvalidCall)?;
                &captured
            }
        };
        let linked = if let Some(pixel) = &stages.pixel {
            DxbcPipeline::link(vertex, pixel)
        } else {
            DxbcPipeline::link_without_pixel(vertex)
        }
        .map_err(|_| RenderError::Unsupported)?;
        pipeline.source = Rc::from(linked.source());
        pipeline.textures = linked.textures().to_vec();
        let pipeline = Rc::new(pipeline);
        variants.insert(
            key,
            TextureShapeProgram {
                owner: Rc::downgrade(draw.pipeline),
                pipeline: pipeline.clone(),
            },
        );
        Ok(Some(pipeline))
    }

    pub(super) fn modern_textures(
        &mut self,
        draw: &Draw<'_>,
        layout: &wgpu::BindGroupLayout,
        typed: Option<&typed::Inputs<'_>>,
        atlas: atlas::Mode,
    ) -> Result<Rc<Bindings>> {
        self.resource_bindings(
            Resources {
                raster_samples: raster_samples(draw),
                atlas,
                atlas_visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ..draw.pipeline.as_ref().into()
            },
            layout,
            |binding| view(draw, binding.stage, binding.slot),
            |binding| sampler(draw, binding.stage, binding.slot),
            StorageInputs::draw(draw, typed),
        )
    }

    pub(in crate::webgpu) fn compute_shader_resources_atlas(
        &mut self,
        dispatch: &crate::graphics::modern::Dispatch<'_>,
        layout: &wgpu::BindGroupLayout,
        raster_samples: [u32; 2],
        atlas: atlas::Mode,
    ) -> Result<Rc<Bindings>> {
        self.compute_resource_bindings(
            Resources {
                raster_samples,
                atlas,
                atlas_visibility: wgpu::ShaderStages::COMPUTE,
                ..dispatch.shader.as_ref().into()
            },
            layout,
            TextureBindings {
                textures: dispatch.textures,
                samplers: dispatch.samplers,
            },
        )
    }

    pub(in crate::webgpu) fn stage_shader_resources(
        &mut self,
        program: SampledResources<'_>,
        layout: &wgpu::BindGroupLayout,
        bindings: TextureBindings<'_>,
        raster_samples: [u32; 2],
        atlas: atlas::Mode,
    ) -> Result<Rc<Bindings>> {
        self.compute_resource_bindings(
            Resources {
                raster_samples,
                atlas,
                atlas_visibility: wgpu::ShaderStages::COMPUTE,
                ..program.into()
            },
            layout,
            bindings,
        )
    }

    fn compute_resource_bindings(
        &mut self,
        program: Resources<'_>,
        layout: &wgpu::BindGroupLayout,
        bindings: TextureBindings<'_>,
    ) -> Result<Rc<Bindings>> {
        let view = |binding: TextureUse| {
            bindings
                .textures
                .get(binding.slot as usize)
                .and_then(Option::as_ref)
        };
        let sampler = |binding: SamplerUse| {
            bindings
                .samplers
                .get(binding.slot as usize)
                .copied()
                .flatten()
        };
        self.dispatch_resource_bindings(
            program,
            layout,
            view,
            sampler,
            StorageInputs {
                pixel_uavs: &[],
                typed: None,
                buffer_srvs: [&[], &[]],
                arena: None,
                software_bindings: None,
            },
        )
    }

    pub(in crate::webgpu) fn software_fragment_resources(
        &mut self,
        draw: &Draw<'_>,
        (sampled, pixel): (SampledResources<'_>, bool),
        (layout, software_bindings): (&wgpu::BindGroupLayout, &SoftwareSampledBindings),
        typed: Option<&typed::Inputs<'_>>,
        arena: Option<&Arena>,
        atlas: atlas::Mode,
    ) -> Result<Rc<Bindings>> {
        let resources = Resources {
            textures: sampled.textures,
            samplers: sampled.samplers,
            pairs: sampled.pairs,
            atlas,
            atlas_visibility: wgpu::ShaderStages::COMPUTE,
            defaults: sampled
                .uses_texture_metadata()
                .then_some(wgpu::ShaderStages::COMPUTE),
            raster_samples: raster_samples(draw),
            pixel_uavs: if pixel && arena.is_none() {
                &draw.pipeline.pixel_uavs
            } else {
                &[]
            },
            buffer_srvs: [
                &[],
                if pixel && arena.is_none() {
                    &draw.pipeline.buffer_srvs[1]
                } else {
                    &[]
                },
            ],
            pixel_counters: pixel && arena.is_none() && draw.pipeline.pixel_uav_counter_mask() != 0,
            pixel_storage: if pixel {
                &draw.pipeline.pixel_storage_textures
            } else {
                &[]
            },
        };
        for binding in sampled.textures {
            if let Some(view) = view(draw, binding.stage, binding.slot)
                && view
                    .levels
                    .iter()
                    .any(|level| draw.conflicts_texture(level, view.aspect))
            {
                return Err(RenderError::InvalidCall);
            }
        }
        self.dispatch_resource_bindings(
            resources,
            layout,
            |binding| view(draw, binding.stage, binding.slot),
            |binding| sampler(draw, binding.stage, binding.slot),
            StorageInputs {
                arena,
                software_bindings: Some(software_bindings),
                ..StorageInputs::draw(draw, typed)
            },
        )
    }

    fn dispatch_resource_bindings<'a>(
        &mut self,
        program: Resources<'_>,
        layout: &wgpu::BindGroupLayout,
        view: impl Fn(TextureUse) -> Option<&'a TextureView>,
        sampler: impl Fn(SamplerUse) -> Option<SamplerBinding>,
        storage: StorageInputs<'_, '_>,
    ) -> Result<Rc<Bindings>> {
        let feature = self.features;
        for &binding in program.textures {
            if binding.dimension.is_multisampled() && !matches!(binding.samples, 0 | 2 | 4 | 8 | 16)
            {
                return Err(RenderError::Unsupported);
            }
            if let Some(view) = view(binding) {
                validate_view(binding, view, program.needs_filtering(binding), feature)?;
                if program.compares(binding) && !supports_comparison(view) {
                    return Err(RenderError::Unsupported);
                }
            }
        }
        for &binding in program.samplers {
            if !valid_sampler(sampler(binding), binding) {
                return Err(RenderError::InvalidCall);
            }
        }
        self.resource_bindings(program, layout, view, sampler, storage)
    }

    fn resource_bindings<'a>(
        &mut self,
        program: Resources<'_>,
        layout: &wgpu::BindGroupLayout,
        view: impl Fn(TextureUse) -> Option<&'a TextureView>,
        sampler: impl Fn(SamplerUse) -> Option<SamplerBinding>,
        storage: StorageInputs<'_, '_>,
    ) -> Result<Rc<Bindings>> {
        let StorageInputs {
            pixel_uavs,
            typed,
            buffer_srvs,
            arena,
            software_bindings,
        } = storage;
        let physical = |binding| {
            software_bindings.map_or_else(
                || native_sampled_binding(binding),
                |bindings| bindings.physical(binding),
            )
        };
        let storage = uav::keys(program.pixel_uavs, pixel_uavs);
        if arena.is_none()
            && let Some((_, bound)) =
                self.modern
                    .texture_cache
                    .groups
                    .iter()
                    .flatten()
                    .find(|(previous, bound)| {
                        previous == layout
                            && (program.defaults.is_none()
                                || bound.raster_samples == program.raster_samples)
                            && bound.matches_typed(typed)
                            && bound
                                .typed
                                .as_ref()
                                .is_none_or(|typed| typed.has_ordered_residents(self))
                            && bound.matches_srvs(program.buffer_srvs, buffer_srvs)
                            && bound.matches_resources(program, &view, &sampler, &storage)
                    })
        {
            return Ok(bound.clone());
        }
        let direct = |binding: TextureUse| {
            !binding.feedback_only && program.atlas.retains(binding.binding())
        };
        let realized_atlas = program
            .atlas
            .enabled()
            .then(|| {
                self.realize_sampled_atlas(
                    program
                        .textures
                        .iter()
                        .copied()
                        .filter(|&binding| !binding.feedback_only && !direct(binding)),
                    &view,
                    program.atlas,
                )
            })
            .transpose()?;
        let mut views = Vec::with_capacity(program.textures.len());
        let mut textures = Vec::with_capacity(views.capacity());
        let mut load_defaults = [[0u32; 4]; TEXTURE_METADATA_VECTORS];
        let loads = program.defaults.is_some();
        load_defaults[TEXTURE_RASTER_OFFSET][..2].copy_from_slice(&program.raster_samples);
        for &binding in program.textures {
            let view = view(binding);
            views.push(view.map(|view| {
                View {
                    source: Rc::downgrade(&view.levels),
                    layer_mips: view.layer_mips.clone(),
                    depth: view.depth_or_array_layers,
                    dimension: view.dimension,
                    srgb: view.srgb,
                    aspect: view.aspect,
                    min_lod: view.resource_min_lod,
                    first_mip: view.first_mip,
                    first_layer: view.first_layer,
                    components: view.components,
                    tile_revision: program.atlas.tile_revision(view),
                    revisions: view
                        .levels
                        .iter()
                        .map(|im| (im.id(), im.revision()))
                        .collect(),
                }
            }));
            let texture = if let Some(view) = view {
                let format = view.levels[0].format();
                let slot = binding.slot as usize;
                let stage = binding.stage.sampled_metadata_lane();
                let view_slot = slot + stage * TextureUse::SLOTS;
                load_defaults[TEXTURE_VIEW_OFFSET + view_slot / 4][view_slot % 4] =
                    if binding.dimension.is_multisampled() {
                        view.levels[0].sample_count()
                    } else {
                        view.resource_min_lod.to_bits()
                    };
                if binding.feedback_uavs != 0 {
                    // D3D12 Texture2D has at most 15 levels and 2048 array layers.
                    let layers = view.depth_or_array_layers;
                    let levels = view.levels.len() as u32 / layers;
                    load_defaults[TEXTURE_FEEDBACK_OFFSET + view_slot / 4][view_slot % 4] =
                        view.first_mip | levels << 4 | view.first_layer << 8 | (layers - 1) << 19;
                }
                // Pack two mappings per word. Zero-initialized (null) slots
                // retain their zero result rather than applying forced channels.
                if binding.mapped_components {
                    load_defaults[TEXTURE_MAPPING_OFFSET + view_slot / 8][(view_slot / 2) % 4] |=
                        u32::from(view.components.bits() ^ ComponentMapping::default().bits())
                            << (16 * (view_slot % 2));
                }
                load_defaults[stage + TEXTURE_PRESENT_OFFSET][slot / 32] |= 1 << (slot % 32);
                // Indexed selectors supply missing channels per descriptor.
                if loads
                    && (view.aspect != TextureAspect::Color
                        || !binding.indexed && missing_alpha(format))
                {
                    load_defaults[stage][slot / 32] |= 1 << (slot % 32);
                }
                if loads
                    && binding.dimension.is_multisampled()
                    && view.sample_pattern == crate::graphics::modern::SamplePattern::Center
                {
                    load_defaults[TEXTURE_CENTER_OFFSET + stage][slot / 32] |= 1 << (slot % 32);
                }
                if !direct(binding) {
                    continue;
                }
                if view.aspect != TextureAspect::Color {
                    if binding.addressed_cube {
                        self.depth_shader_view(&TextureView {
                            dimension: TextureDimension::D2Array,
                            ..view.clone()
                        })?
                    } else {
                        self.depth_shader_view(view)?
                    }
                } else if binding.uses_array_samples() {
                    if binding.dimension == TextureDimension::D2Ms
                        && self.uses_packed_samples(&view.levels[0])
                    {
                        self.software_sampled_planes(&view.levels[0])?
                    } else {
                        self.multisampled_color_array(view)?
                    }
                } else if view.dimension == TextureDimension::D2Ms {
                    let resident = self.realize(&view.levels[0], false)?;
                    resident
                        .multisampled_color
                        .as_ref()
                        .unwrap_or(&resident.gpu.view)
                        .clone()
                } else if view.dimension == TextureDimension::D2
                    && !view.srgb
                    && !matches!(
                        view.levels[0].format(),
                        PixelFormat::Compressed(_)
                            | PixelFormat::PackedRgb(_)
                            | PixelFormat::Typed(_)
                    )
                {
                    let (head, rest) = view.levels.split_first().unwrap();
                    self.mip_view(head, rest, 0, false)?.0
                } else {
                    self.sampled_planes(
                        view_dimension(sampling_dimension(binding)),
                        &view.levels,
                        view.depth_or_array_layers,
                        view.srgb,
                    )?
                }
            } else {
                if !direct(binding) {
                    continue;
                }
                let dimension = sampling_dimension(binding);
                self.modern
                    .texture_cache
                    .zero
                    .entry((binding.dimension, dimension, binding.component))
                    .or_insert_with(|| {
                        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                            label: Some("Unbound Direct3D shader resource"),
                            size: wgpu::Extent3d {
                                depth_or_array_layers: if matches!(
                                    binding.dimension,
                                    TextureDimension::Cube | TextureDimension::CubeArray
                                ) {
                                    6
                                } else {
                                    1
                                },
                                ..image::extent(1, 1)
                            },
                            mip_level_count: 1,
                            sample_count: if dimension == TextureDimension::D2Ms {
                                4
                            } else {
                                1
                            },
                            dimension: if dimension == TextureDimension::D3 {
                                wgpu::TextureDimension::D3
                            } else {
                                wgpu::TextureDimension::D2
                            },
                            format: match binding.component {
                                TextureComponent::Float => image::COLOR,
                                TextureComponent::Uint => wgpu::TextureFormat::Rgba8Uint,
                                TextureComponent::Sint => wgpu::TextureFormat::Rgba8Sint,
                            },
                            usage: if dimension == TextureDimension::D2Ms {
                                wgpu::TextureUsages::TEXTURE_BINDING
                                    | wgpu::TextureUsages::RENDER_ATTACHMENT
                            } else {
                                wgpu::TextureUsages::TEXTURE_BINDING
                            },
                            view_formats: &[],
                        });
                        texture.create_view(&wgpu::TextureViewDescriptor {
                            dimension: Some(view_dimension(dimension)),
                            ..Default::default()
                        })
                    })
                    .clone()
            };
            textures.push(texture);
        }
        let samplers: Vec<_> = program
            .native_samplers()
            .map(|binding| sampler(binding).map(SamplerBinding::native_sampler))
            .collect();
        let native_samplers: Vec<_> = samplers
            .iter()
            .map(|&desc| self.modern.texture_cache.sampler(&self.device, desc))
            .collect();

        let mut entries = Vec::with_capacity(textures.len() + samplers.len());
        if let Some(atlas) = &realized_atlas {
            entries.extend(atlas.entries());
        }
        entries.extend(
            program
                .textures
                .iter()
                .filter(|&&binding| direct(binding))
                .zip(&textures)
                .map(|(&binding, view)| wgpu::BindGroupEntry {
                    binding: physical(binding.binding()),
                    resource: wgpu::BindingResource::TextureView(view),
                }),
        );
        entries.extend(program.native_samplers().zip(&native_samplers).map(
            |(binding, sampler)| wgpu::BindGroupEntry {
                binding: physical(binding.binding()),
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ));
        let load_buffer;
        if loads {
            load_buffer = self
                .device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("Direct3D sampled texture metadata"),
                    contents: bytemuck::cast_slice(
                        &load_defaults[..texture_metadata_vectors(program.textures)],
                    ),
                    usage: wgpu::BufferUsages::UNIFORM,
                });
            entries.push(wgpu::BindGroupEntry {
                binding: TEXTURE_LOAD_DEFAULTS_BINDING,
                resource: load_buffer.as_entire_binding(),
            });
        }
        let storage_resources =
            self.pixel_uav_resources(program.pixel_uavs, pixel_uavs, program.pixel_counters)?;
        if let Some(storage) = &storage_resources {
            entries.extend(storage.entries());
        }
        let mut srv_resources: [Option<stage_buffers::BufferSrvs>; 2] = [None, None];
        for (stage, declarations) in program.buffer_srvs.into_iter().enumerate() {
            if !declarations.is_empty() {
                srv_resources[stage] = Some(self.buffer_srv_resources(
                    declarations,
                    buffer_srvs[stage],
                    srv::bindings(stage),
                )?);
            }
        }
        for resources in srv_resources.iter().flatten() {
            entries.extend(resources.entries());
        }
        let typed = typed
            .map(|inputs| inputs.draw_resources(self, program.pixel_storage))
            .transpose()?;
        if let Some(typed) = &typed {
            entries.extend(typed.entries(PIXEL_STORAGE_TEXTURE_BASE));
        }
        if let Some(arena) = arena {
            entries.extend(arena.entries());
        }
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Direct3D shader resources"),
            layout,
            entries: &entries,
        });
        let bindings = Rc::new(Bindings {
            group,
            typed,
            views,
            storage,
            srvs: std::array::from_fn(|stage| {
                srv::snapshot(program.buffer_srvs[stage], buffer_srvs[stage])
            }),
            samplers,
            raster_samples: program.raster_samples,
            atlas_slots: program.atlas.enabled().then(|| program.textures.to_vec()),
            atlas_mode: program.atlas,
            _atlas: realized_atlas,
        });
        if arena.is_none() {
            self.modern.texture_cache.groups.rotate_right(1);
            self.modern.texture_cache.groups[0] = Some((layout.clone(), bindings.clone()));
        }
        Ok(bindings)
    }
}

fn sampling_dimension(texture: TextureUse) -> TextureDimension {
    if texture.uses_array_samples() || texture.addressed_cube {
        TextureDimension::D2Array
    } else {
        texture.dimension
    }
}

fn default_sampler() -> SamplerBinding {
    SamplerDesc {
        min: Filter::Linear,
        mag: Filter::Linear,
        mip: Filter::Linear,
        u: AddressMode::Clamp,
        v: AddressMode::Clamp,
        w: AddressMode::Clamp,
        lod_min: 0.,
        lod_max: f32::MAX,
    }
    .into()
}

fn view_dimension(dimension: TextureDimension) -> wgpu::TextureViewDimension {
    match dimension {
        TextureDimension::D1 | TextureDimension::D2 | TextureDimension::D2Ms => {
            wgpu::TextureViewDimension::D2
        }
        TextureDimension::D1Array | TextureDimension::D2Array | TextureDimension::D2MsArray => {
            wgpu::TextureViewDimension::D2Array
        }
        TextureDimension::D3 => wgpu::TextureViewDimension::D3,
        TextureDimension::Cube => wgpu::TextureViewDimension::Cube,
        TextureDimension::CubeArray => wgpu::TextureViewDimension::CubeArray,
    }
}

fn create_sampler(device: &wgpu::Device, binding: SamplerBinding) -> wgpu::Sampler {
    let desc = binding.desc();
    let filter = |f| match f {
        Filter::Point => wgpu::FilterMode::Nearest,
        Filter::Linear => wgpu::FilterMode::Linear,
    };
    let address = |mode| match mode {
        AddressMode::Clamp => wgpu::AddressMode::ClampToEdge,
        AddressMode::Wrap => wgpu::AddressMode::Repeat,
        AddressMode::Mirror => wgpu::AddressMode::MirrorRepeat,
        AddressMode::Border => unreachable!("validated sampler address"),
    };
    device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("Direct3D sampler state"),
        address_mode_u: address(desc.u),
        address_mode_v: address(desc.v),
        address_mode_w: address(desc.w),
        mag_filter: filter(desc.mag),
        min_filter: filter(desc.min),
        mipmap_filter: match desc.mip {
            Filter::Point => wgpu::MipmapFilterMode::Nearest,
            Filter::Linear => wgpu::MipmapFilterMode::Linear,
        },
        lod_min_clamp: desc.lod_min.max(0.),
        lod_max_clamp: desc.lod_max.max(0.),
        anisotropy_clamp: u16::from(binding.max_anisotropy().unwrap_or(1)),
        ..Default::default()
    })
}
