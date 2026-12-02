use crate::{
    graphics::{
        Image, PixelFormat, RenderError,
        modern::{TextureAspect, TextureComponent, TextureDimension, TextureView},
    },
    shaders::dxbc::{
        SAMPLED_ATLAS_PIXELS_BINDING as PIXELS, SAMPLED_ATLAS_ROWS_WIDTH as ROWS_WIDTH, TextureUse,
    },
    webgpu::{Renderer, Result},
};
use std::{
    cell::RefCell,
    collections::{HashMap, hash_map::Entry},
    num::NonZeroU64,
    rc::{Rc, Weak},
};
use wgpu::util::DeviceExt;

pub(in crate::webgpu) use crate::shaders::dxbc::SAMPLED_ATLAS_ROWS_BINDING as METADATA;

const HEADER_ROWS: usize = (2 * TextureUse::SLOTS + 16) * 2;
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba32Uint;

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub(in crate::webgpu) struct Mode {
    enabled: bool,
    retained: [u64; (2 * TextureUse::SLOTS + 16).div_ceil(64)],
}

impl Mode {
    pub(in crate::webgpu) fn select<'a>(
        declarations: &[TextureUse],
        pairs: &[crate::shaders::dxbc::SamplePair],
        limits: &wgpu::Limits,
        features: wgpu::Features,
        view: impl Fn(TextureUse) -> Option<&'a TextureView>,
    ) -> Self {
        let enabled = super::needs_atlas(declarations, limits);
        let mut mode = Self {
            enabled,
            ..Self::default()
        };
        if !enabled {
            return mode;
        }
        let mut weight = 0u64;
        let sources = declarations
            .iter()
            .filter_map(|&binding| {
                let view = view(binding)?;
                let mip = view.levels.first()?;
                let texels = u64::from(mip.width())
                    * u64::from(mip.height())
                    * u64::from(view.depth_or_array_layers)
                    * u64::from(mip.sample_count());
                weight += texels;
                Some((texels, binding.binding(), binding, view))
            })
            .collect::<Vec<_>>();
        // For small resource files, virtualizing every slot avoids recompiles when a view is rebound.
        if weight <= 4 * 1024 * 1024 {
            return mode;
        }
        let mut sources = sources;
        sources.sort_unstable_by_key(|&(texels, slot, ..)| (std::cmp::Reverse(texels), slot));
        let mut available = [limits
            .max_sampled_textures_per_shader_stage
            .saturating_sub(2); 2];
        for (_, slot, binding, view) in sources {
            let lane = super::stage_index(binding.stage);
            if available[lane] == 0 {
                continue;
            }
            let filter = super::needs_filtering(pairs, binding);
            if super::validate_view(binding, view, filter, features).is_ok() {
                mode.retained[slot as usize / 64] |= 1 << (slot % 64);
                available[lane] -= 1;
            }
        }
        mode
    }

    pub(in crate::webgpu) fn enabled(self) -> bool {
        self.enabled
    }

    pub(super) fn retains(self, binding: u32) -> bool {
        !self.enabled || self.retained[binding as usize / 64] & (1 << (binding % 64)) != 0
    }

    pub(super) fn retains_samplers(self) -> bool {
        !self.enabled || self.retained.iter().any(|&word| word != 0)
    }

    pub(in crate::webgpu) fn source<'a>(
        self,
        source: std::borrow::Cow<'a, str>,
    ) -> std::borrow::Cow<'a, str> {
        if !self.enabled {
            source
        } else if self.retains_samplers() {
            crate::shaders::dxbc::enable_sampled_atlas_source_for(source, |binding| {
                self.retains(binding)
            })
        } else {
            crate::shaders::dxbc::enable_sampled_atlas_source(source)
        }
    }
}

pub(in crate::webgpu) fn stage_mode(
    declarations: &[TextureUse],
    pairs: &[crate::shaders::dxbc::SamplePair],
    bindings: crate::graphics::modern::TextureBindings<'_>,
    limits: &wgpu::Limits,
    features: wgpu::Features,
) -> Mode {
    Mode::select(declarations, pairs, limits, features, |binding| {
        bindings
            .textures
            .get(binding.slot as usize)
            .and_then(Option::as_ref)
    })
}

pub(in crate::webgpu) fn layout(visibility: wgpu::ShaderStages) -> [wgpu::BindGroupLayoutEntry; 2] {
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
}

pub(in crate::webgpu) struct Atlas {
    pixels: wgpu::TextureView,
    metadata: wgpu::TextureView,
    writable: wgpu::TextureView,
    rows: Vec<[u32; 4]>,
    sources: Vec<PlaneKey>,
    revisions: RefCell<Vec<u64>>,
}

impl Atlas {
    fn new(device: &wgpu::Device, queue: &wgpu::Queue, plan: &Plan<'_>) -> Self {
        let storage = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Direct3D sampled resource atlas"),
            size: plan.extent,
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
            writable: view(wgpu::TextureUsages::STORAGE_BINDING),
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

    pub(in crate::webgpu) fn entries(&self) -> [wgpu::BindGroupEntry<'_>; 2] {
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
    }
}

#[derive(Default)]
pub(super) struct Cache {
    uploads: [Option<wgpu::ComputePipeline>; 3],
    recent: [Weak<Atlas>; 2],
}

struct Plane<'a> {
    image: &'a Image,
    view: &'a TextureView,
    component: TextureComponent,
    sample: u32,
    row: usize,
}

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
struct PlaneKey {
    image: u64,
    format: PixelFormat,
    aspect: TextureAspect,
    srgb: bool,
    component: TextureComponent,
    sample: u32,
}

impl Plane<'_> {
    fn key(&self) -> PlaneKey {
        PlaneKey {
            image: self.image.id(),
            format: self.image.format(),
            aspect: self.view.aspect,
            srgb: self.view.srgb,
            component: self.component,
            sample: self.sample,
        }
    }
}

struct Plan<'a> {
    rows: Vec<[u32; 4]>,
    planes: Vec<Plane<'a>>,
    extent: wgpu::Extent3d,
}

impl<'a> Plan<'a> {
    fn new(
        bindings: impl Iterator<Item = TextureUse>,
        view: impl Fn(TextureUse) -> Option<&'a TextureView>,
        limits: &wgpu::Limits,
    ) -> Result<Self> {
        let mut rows = vec![[0; 4]; HEADER_ROWS];
        let mut planes = Vec::new();
        let mut placements = HashMap::new();
        let mut aliases = Vec::new();
        for binding in bindings {
            let Some(view) = view(binding) else { continue };
            let first = view.levels.first().ok_or(RenderError::InvalidCall)?;
            let depth = view.depth_or_array_layers;
            if depth == 0 {
                return Err(RenderError::InvalidCall);
            }
            let first_row = rows.len() as u32;
            let mips = if view.dimension == TextureDimension::D3 {
                let mut mips = 0;
                let mut remaining = view.levels.len() as u32;
                while remaining > 0 {
                    remaining = remaining
                        .checked_sub((depth >> mips).max(1))
                        .ok_or(RenderError::InvalidCall)?;
                    mips += 1;
                }
                mips
            } else {
                view.levels.len() as u32 / depth
            };
            let slot = 2 * binding.binding() as usize;
            let samples = first.sample_count();
            rows[slot] = [first_row, first.width(), first.height(), depth];
            rows[slot + 1] = [mips, samples, 0, 0];
            for image in view.levels.iter() {
                for sample in 0..samples {
                    let plane = Plane {
                        image,
                        view,
                        component: binding.component,
                        sample,
                        row: rows.len(),
                    };
                    match placements.entry(plane.key()) {
                        Entry::Occupied(previous) => aliases.push((plane.row, *previous.get())),
                        Entry::Vacant(entry) => {
                            entry.insert(plane.row);
                            planes.push(plane);
                        }
                    }
                    rows.push([0; 4]);
                }
            }
        }
        let extent = place(&mut planes, &mut rows, limits)?;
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
            extent,
        })
    }
}

fn place(
    planes: &mut [Plane<'_>],
    rows: &mut [[u32; 4]],
    limits: &wgpu::Limits,
) -> Result<wgpu::Extent3d> {
    let max = limits.max_texture_dimension_2d;
    let mut width = 1;
    let mut height = 1;
    let mut area = 0u64;
    for plane in planes.iter() {
        width = width.max(plane.image.width());
        height = height.max(plane.image.height());
        area += u64::from(plane.image.width()) * u64::from(plane.image.height());
    }
    if width > max || height > max {
        return Err(RenderError::Unsupported);
    }
    planes.sort_unstable_by_key(|plane| {
        std::cmp::Reverse((plane.image.height(), plane.image.width()))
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
        let w = plane.image.width();
        let h = plane.image.height();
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
        position(plane.row, [x, y, layer, 0]);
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

impl Renderer {
    pub(super) fn realize_sampled_atlas<'a>(
        &mut self,
        bindings: impl Iterator<Item = TextureUse>,
        view: impl Fn(TextureUse) -> Option<&'a TextureView>,
    ) -> Result<Rc<Atlas>> {
        let plan = Plan::new(bindings, view, &self.limits)?;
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
        let revisions: Vec<_> = plan
            .planes
            .iter()
            .map(|plane| plane.image.revision())
            .collect();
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
        for (index, plane) in plan.planes.iter().enumerate() {
            if snapshots.get(index) == Some(&revisions[index]) {
                continue;
            }
            let source = self.sampled_atlas_plane(plane)?;
            let parameters = self
                .device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("Direct3D atlas placement"),
                    contents: bytemuck::bytes_of(&plan.rows[plane.row]),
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
                        resource: wgpu::BindingResource::TextureView(&source),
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
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(
                plane.image.width().div_ceil(8),
                plane.image.height().div_ceil(8),
                1,
            );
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

    fn sampled_atlas_plane(&mut self, plane: &Plane<'_>) -> Result<wgpu::TextureView> {
        let image = plane.image;
        let samples = image.sample_count();
        if plane.view.aspect == TextureAspect::Color && samples == 1 {
            return self.sampled_planes(
                wgpu::TextureViewDimension::D2,
                std::slice::from_ref(image),
                1,
                plane.view.srgb,
            );
        }
        let single = TextureView {
            levels: Rc::from([image.clone()]),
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
                            min_binding_size: NonZeroU64::new(16),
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
