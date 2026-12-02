use super::super::{Renderer, Result, image};
use crate::{
    graphics::{
        AddressMode, Image, RenderError,
        modern::{
            Draw, Filter, Pipeline, SAMPLED_RESOURCE_GROUP, SamplerDesc, TextureDimension,
            TextureView,
        },
    },
    shaders::{SamplerDimension, ShaderStage},
};
use std::rc::{Rc, Weak};

pub(super) const GROUP: u32 = SAMPLED_RESOURCE_GROUP;

fn stage_index(stage: ShaderStage) -> usize {
    match stage {
        ShaderStage::Vertex => 0,
        ShaderStage::Pixel => 1,
    }
}

fn visibility(stage: ShaderStage) -> wgpu::ShaderStages {
    match stage {
        ShaderStage::Vertex => wgpu::ShaderStages::VERTEX,
        ShaderStage::Pixel => wgpu::ShaderStages::FRAGMENT,
    }
}

fn view<'a>(draw: &'a Draw<'_>, stage: ShaderStage, slot: u32) -> Option<&'a TextureView> {
    draw.textures[stage_index(stage)]
        .get(slot as usize)?
        .as_ref()
}

fn sampler(draw: &Draw<'_>, stage: ShaderStage, slot: u32) -> Option<SamplerDesc> {
    draw.samplers[stage_index(stage)]
        .get(slot as usize)
        .copied()
        .flatten()
}

pub(super) fn validate(draw: &Draw<'_>, limits: &wgpu::Limits) -> Result<()> {
    let textures = draw.pipeline.textures();
    let samplers = draw.pipeline.samplers();
    if textures.is_empty() && samplers.is_empty() {
        return Ok(());
    }
    if limits.max_bind_groups <= GROUP {
        return Err(RenderError::Unsupported);
    }
    let mut texture_counts = [0; 2];
    for &binding in textures {
        if binding.binding() >= limits.max_bindings_per_bind_group {
            return Err(RenderError::Unsupported);
        }
        texture_counts[stage_index(binding.stage)] += 1;
        if let Some(view) = view(draw, binding.stage, binding.slot) {
            if view.dimension != binding.dimension || view.levels.is_empty() {
                return Err(RenderError::InvalidCall);
            }
            for level in view.levels.iter() {
                if level.leased() {
                    return Err(RenderError::WouldBlock);
                }
                if level.id() == draw.target.id() {
                    return Err(RenderError::InvalidCall);
                }
                if level.sample_count() != 1 || image::format(level)? != image::COLOR {
                    return Err(RenderError::Unsupported);
                }
            }
        }
    }
    let mut sampler_counts = [0; 2];
    for &binding in samplers {
        if binding.binding() >= limits.max_bindings_per_bind_group {
            return Err(RenderError::Unsupported);
        }
        sampler_counts[stage_index(binding.stage)] += 1;
        if let Some(desc) = sampler(draw, binding.stage, binding.slot) {
            if [desc.u, desc.v, desc.w].contains(&AddressMode::Border) {
                return Err(RenderError::Unsupported);
            }
            if !desc.lod_min.is_finite()
                || !desc.lod_max.is_finite()
                || desc.lod_min < 0.
                || desc.lod_min > desc.lod_max
            {
                return Err(RenderError::InvalidCall);
            }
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

pub(super) fn layout(device: &wgpu::Device, program: &Pipeline) -> Option<wgpu::BindGroupLayout> {
    let textures = program.textures();
    let samplers = program.samplers();
    if textures.is_empty() && samplers.is_empty() {
        return None;
    }
    let mut entries = Vec::with_capacity(textures.len() + samplers.len());
    entries.extend(textures.iter().map(|&texture| wgpu::BindGroupLayoutEntry {
        binding: texture.binding(),
        visibility: visibility(texture.stage),
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: view_dimension(texture.dimension),
            multisampled: false,
        },
        count: None,
    }));
    entries.extend(samplers.iter().map(|&sampler| wgpu::BindGroupLayoutEntry {
        binding: sampler.binding(),
        visibility: visibility(sampler.stage),
        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
        count: None,
    }));
    Some(
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Direct3D shader resources"),
            entries: &entries,
        }),
    )
}

struct View {
    source: Weak<[Image]>,
    revisions: Vec<(u64, u64)>,
    srgb: bool,
}

pub(super) struct Bindings {
    pub group: wgpu::BindGroup,
    views: Vec<Option<View>>,
    samplers: Vec<Option<SamplerDesc>>,
}

impl Bindings {
    pub(super) fn matches(&self, draw: &Draw<'_>) -> bool {
        self.views
            .iter()
            .zip(draw.pipeline.textures())
            .all(
                |(old, binding)| match (old, view(draw, binding.stage, binding.slot)) {
                    (None, None) => true,
                    (Some(old), Some(new)) => {
                        std::ptr::addr_eq(old.source.as_ptr(), Rc::as_ptr(&new.levels))
                            && old.srgb == new.srgb
                            && old
                                .revisions
                                .iter()
                                .map(|&(_, revision)| revision)
                                .eq(new.levels.iter().map(Image::revision))
                    }
                    _ => false,
                },
            )
            && self
                .samplers
                .iter()
                .zip(draw.pipeline.samplers())
                .all(|(&old, binding)| old == sampler(draw, binding.stage, binding.slot))
    }

    pub(super) fn live(&self) -> bool {
        self.views
            .iter()
            .flatten()
            .all(|view| view.source.strong_count() != 0)
    }

    pub(super) fn images(&self) -> impl Iterator<Item = u64> + '_ {
        self.views
            .iter()
            .flatten()
            .flat_map(|view| view.revisions.iter().map(|&(id, _)| id))
    }
}

#[derive(Default)]
pub(super) struct Defaults {
    zero: [Option<wgpu::TextureView>; 3],
    sampler: Option<wgpu::Sampler>,
}

impl Renderer {
    pub(super) fn modern_textures(
        &mut self,
        draw: &Draw<'_>,
        layout: &wgpu::BindGroupLayout,
    ) -> Result<Bindings> {
        let mut views = Vec::with_capacity(draw.pipeline.textures().len());
        let mut textures = Vec::with_capacity(views.capacity());
        for binding in draw.pipeline.textures() {
            let view = view(draw, binding.stage, binding.slot);
            views.push(view.map(|view| {
                View {
                    source: Rc::downgrade(&view.levels),
                    srgb: view.srgb,
                    revisions: view
                        .levels
                        .iter()
                        .map(|im| (im.id(), im.revision()))
                        .collect(),
                }
            }));
            let texture = if let Some(view) = view {
                if view.dimension == TextureDimension::D2 && !view.srgb {
                    let (head, rest) = view.levels.split_first().unwrap();
                    self.mip_view(head, rest, 0, false)?.0
                } else {
                    let dimension = match view.dimension {
                        TextureDimension::D2 => SamplerDimension::D2,
                        TextureDimension::D3 => SamplerDimension::Volume,
                        TextureDimension::Cube => SamplerDimension::Cube,
                    };
                    self.sampled_planes(
                        dimension,
                        &view.levels,
                        view.depth_or_array_layers,
                        view.srgb,
                    )?
                }
            } else {
                self.modern.texture_defaults.zero[binding.dimension as usize]
                    .get_or_insert_with(|| {
                        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                            label: Some("Unbound Direct3D shader resource"),
                            size: wgpu::Extent3d {
                                depth_or_array_layers: if binding.dimension
                                    == TextureDimension::Cube
                                {
                                    6
                                } else {
                                    1
                                },
                                ..image::extent(1, 1)
                            },
                            mip_level_count: 1,
                            sample_count: 1,
                            dimension: if binding.dimension == TextureDimension::D3 {
                                wgpu::TextureDimension::D3
                            } else {
                                wgpu::TextureDimension::D2
                            },
                            format: image::COLOR,
                            usage: wgpu::TextureUsages::TEXTURE_BINDING,
                            view_formats: &[],
                        });
                        texture.create_view(&wgpu::TextureViewDescriptor {
                            dimension: Some(view_dimension(binding.dimension)),
                            ..Default::default()
                        })
                    })
                    .clone()
            };
            textures.push(texture);
        }
        let samplers: Vec<_> = draw
            .pipeline
            .samplers()
            .iter()
            .map(|binding| sampler(draw, binding.stage, binding.slot))
            .collect();
        let native_samplers: Vec<_> = samplers
            .iter()
            .map(|&desc| match desc {
                Some(desc) => create_sampler(&self.device, desc),
                None => self
                    .modern
                    .texture_defaults
                    .sampler
                    .get_or_insert_with(|| {
                        self.device.create_sampler(&wgpu::SamplerDescriptor {
                            label: Some("Default Direct3D sampler"),
                            mag_filter: wgpu::FilterMode::Linear,
                            min_filter: wgpu::FilterMode::Linear,
                            mipmap_filter: wgpu::MipmapFilterMode::Linear,
                            ..Default::default()
                        })
                    })
                    .clone(),
            })
            .collect();

        let mut entries = Vec::with_capacity(textures.len() + samplers.len());
        entries.extend(
            draw.pipeline
                .textures()
                .iter()
                .zip(&textures)
                .map(|(&binding, view)| wgpu::BindGroupEntry {
                    binding: binding.binding(),
                    resource: wgpu::BindingResource::TextureView(view),
                }),
        );
        entries.extend(draw.pipeline.samplers().iter().zip(&native_samplers).map(
            |(&binding, sampler)| wgpu::BindGroupEntry {
                binding: binding.binding(),
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ));
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Direct3D shader resources"),
            layout,
            entries: &entries,
        });
        Ok(Bindings {
            group,
            views,
            samplers,
        })
    }
}

fn view_dimension(dimension: TextureDimension) -> wgpu::TextureViewDimension {
    match dimension {
        TextureDimension::D2 => wgpu::TextureViewDimension::D2,
        TextureDimension::D3 => wgpu::TextureViewDimension::D3,
        TextureDimension::Cube => wgpu::TextureViewDimension::Cube,
    }
}

fn create_sampler(device: &wgpu::Device, desc: SamplerDesc) -> wgpu::Sampler {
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
        lod_min_clamp: desc.lod_min,
        lod_max_clamp: desc.lod_max,
        ..Default::default()
    })
}
