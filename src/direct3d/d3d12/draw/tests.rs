#[path = "uav_tests.rs"]
mod uav;
use super::*;
use crate::{
    direct3d::d3d12::{Devices, Transition, state::DepthHistory},
    dxgi,
    graphics::{
        Draw, Image, PixelFormat, Rect, RenderError,
        modern::{self, TextureSupport},
    },
};

#[derive(Default)]
struct Gpu {
    native_waves: bool,
    software_waves: bool,
    unsupported_region: Option<modern::ResolveMode>,
    resolve_formats: Vec<[PixelFormat; 2]>,
    events: Vec<&'static str>,
    layers: Vec<(u64, u64)>,
    read_only: u32,
}

type RenderResult = std::result::Result<(), RenderError>;

impl Renderer for Gpu {
    fn draw(&mut self, _: Draw<'_>) -> RenderResult {
        unreachable!()
    }

    fn modern_vertex_streams(&self) -> u32 {
        2
    }

    fn supports_modern_draw(&self) -> bool {
        true
    }
    fn supports_pixel_waves(&self) -> bool {
        self.native_waves
    }
    fn supports_software_pixel_waves(&self) -> bool {
        self.software_waves
    }
    fn supports_color_sample_positions(&self) -> bool {
        true
    }
    fn supports_forced_sampling(&self) -> bool {
        true
    }
    fn d3d11_3_raster_capabilities(&self) -> modern::RasterCapabilities {
        modern::RasterCapabilities {
            conservative_rasterization_tier: 3,
            ..Default::default()
        }
    }
    fn supports_depth_shader_views(&self) -> bool {
        true
    }
    fn supports_texture_comparison(&self) -> bool {
        true
    }
    fn supports_texture_gather(&self) -> bool {
        true
    }
    fn modern_texture_support(&self, format: PixelFormat) -> TextureSupport {
        TextureSupport {
            texture_2d: true,
            mip: true,
            sample_count_two: true,
            sample_count_four: true,
            sample_count_sixteen: true,
            shader_sample: true,
            shader_load: !format.is_depth(),
            render_target: !format.is_depth(),
            blendable: !format.is_depth(),
            depth_stencil: format.is_depth(),
            typed_uav_store: format == PixelFormat::Typed(crate::graphics::TypedFormat::R32Uint),
            multisample_resolve: !format.is_depth(),
            ..Default::default()
        }
    }

    fn copy_modern_buffer(
        &mut self,
        src: &BufferMemory,
        start: u32,
        dst: &BufferMemory,
        at: u32,
        size: u32,
    ) -> RenderResult {
        self.events
            .push(match (src.size(), start, dst.size(), at, size) {
                (96, 0, 48, 0, 48) => "load vertices",
                (128, 4, 8, 0, 4) => "load count",
                (128, 16, 96, 0, 96) => "load data",
                (96, 0, 128, 16, 96) => "store data",
                (8, 0, 128, 4, 4) => "store count",
                _ => unreachable!(),
            });
        Ok(())
    }

    fn draw_modern(&mut self, draw: &crate::graphics::modern::Draw<'_>) -> RenderResult {
        if let Some(positions) = draw.raster_regions.sample_positions() {
            assert_eq!(positions.packed(), [0xff008778, 0, 0, 0]);
            self.events.push("custom");
            return Ok(());
        }
        if let Some(buffer) = draw.buffer_targets[0] {
            assert_eq!(buffer.offset, 65544);
            assert_eq!(buffer.buffer.size(), 131072);
            let target = draw.targets[0].unwrap();
            assert_eq!(
                (target.width(), target.height(), target.format()),
                (
                    4,
                    1,
                    PixelFormat::Typed(crate::graphics::TypedFormat::Rgba8Unorm)
                )
            );
            self.events.push("buffer");
            return Ok(());
        }
        if draw.raster_enabled && draw.pixel_uavs.get(1).is_some_and(Option::is_some) {
            self.events.push("pixel-uav");
            return Ok(());
        }
        if !draw.pixel_uavs.is_empty() || !draw.pixel_storage_textures.is_empty() {
            assert!(!draw.raster_enabled);
            if let Some(view) = draw.pixel_uavs.get(1).and_then(Option::as_ref) {
                assert_eq!(view.counter.as_ref().unwrap().size(), 4);
                assert_eq!(draw.pipeline.pixel_uav_counter_mask(), 2);
                self.events.push("counter");
            } else {
                assert_eq!(
                    draw.pixel_storage_textures[1].as_ref().unwrap().images[0].width(),
                    2
                );
                self.events.push("typed");
            }
            return Ok(());
        }
        if draw.render_layers.layer_count() != 0 {
            self.read_only = draw.depth_read_only.bits();
            for i in 0..draw.render_layers.layer_count() {
                let view = draw.render_layers.select(i);
                let color = view.targets[0].unwrap();
                let depth = view.depth.unwrap();
                assert_eq!((color.width(), depth.height()), (4, 4));
                self.layers.push((color.id(), depth.id()));
            }
            return Ok(());
        }
        if let Some(geometry) = draw.geometry {
            assert!(draw.tessellation.is_some());
            assert_eq!(draw.streams.iter().flatten().count(), 2);
            assert_eq!(draw.streams[3].as_ref().unwrap().data.size(), 48);
            let instance = draw.streams[31].as_ref().unwrap();
            assert_eq!(instance.byte_offset, 48);
            assert!(instance.per_instance);
            assert_eq!(draw.pipeline.instance_step_rate(31), Some(2));
            assert!(draw.attachments().next().is_none() && !draw.raster_enabled);
            assert_eq!(
                geometry.stream_outputs[0].as_ref().unwrap().memory.size(),
                96
            );
            self.events.push("capture");
            return Ok(());
        }
        assert_eq!(draw.targets.iter().flatten().count(), 3);
        assert_eq!(draw.sample_pattern, modern::SamplePattern::Center);
        assert!(draw.attachments().all(|image| image.sample_count() == 4));
        assert_eq!(draw.depth.unwrap().format(), PixelFormat::Z24S8);
        assert!(draw.pipeline.writes_depth() && draw.raster.depth_write);
        assert_eq!(draw.raster_regions.viewport_count(), 2);
        let rect = draw.raster_regions.select(1).unwrap().1.unwrap();
        assert_eq!(
            (rect.left, rect.top, rect.right, rect.bottom),
            (0, 1, 4, 16)
        );
        assert_eq!(draw.pipeline.pixel_target_mask(), 5);
        assert_eq!(
            (draw.color_outputs[2].write_mask, draw.stencil_reference),
            (3, 0x27)
        );
        assert_eq!(draw.blend_constant, [0.5; 4]);
        assert_eq!(draw.raster.sample_mask, 5);
        self.events.push("MRT");
        Ok(())
    }

    fn clear(&mut self, clear: Clear<'_>) -> RenderResult {
        assert_eq!(clear.target.sample_count(), 4);
        self.events.push("color");
        Ok(())
    }

    fn clear_depth_stencil(
        &mut self,
        image: &Image,
        z: Option<f32>,
        stencil: Option<u8>,
    ) -> RenderResult {
        assert_eq!(image.sample_count(), 4);
        assert_eq!(image.format(), PixelFormat::Z24S8);
        assert_eq!((z, stencil), (Some(0.75), Some(7)));
        self.events.push("depth");
        Ok(())
    }

    fn copy_rect(
        &mut self,
        source: &Image,
        region: Rect,
        dest: &Image,
        x: u32,
        y: u32,
    ) -> RenderResult {
        assert_eq!((region, x, y), (dest.bounds(), 0, 0));
        assert_eq!(source.sample_count(), dest.sample_count());
        assert_eq!(source.format(), dest.format());
        self.events.push("copy");
        Ok(())
    }

    fn resolve_color(&mut self, source: &Image, dest: &Image) -> RenderResult {
        assert_eq!((source.sample_count(), dest.sample_count()), (4, 1));
        self.resolve_formats.push([source.format(), dest.format()]);
        self.events.push("resolve");
        Ok(())
    }

    fn supports_resolve_region(&self, request: modern::ResolveRegion<'_>) -> bool {
        Some(request.mode) != self.unsupported_region
    }

    fn resolve_region(
        &mut self,
        request: modern::ResolveRegion<'_>,
        predicate: Option<&modern::Predicate>,
    ) -> RenderResult {
        self.resolve_formats
            .push([request.source.format(), request.dest.format()]);
        assert_eq!(request.extent(), Some([3, 2]));
        assert_eq!(request.origin, [2, 1]);
        assert_eq!([request.region.left, request.region.top], [1, 2]);
        assert!(predicate.is_none());
        self.events.push(match request.mode {
            modern::ResolveMode::Decompress => "decompress",
            modern::ResolveMode::Min => "min",
            modern::ResolveMode::Max => "max",
            modern::ResolveMode::Average => "average",
        });
        Ok(())
    }
}

fn device_for(gpu: &Gpu) -> Device {
    let adapter = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(1)])
        .unwrap()
        .enum_adapter(0)
        .unwrap();
    Devices::default().create(1, adapter, gpu).unwrap()
}

fn setup() -> (Gpu, Device, CommandList) {
    let gpu = Gpu::default();
    let device = device_for(&gpu);
    let allocator = device.create_command_allocator(QueueType::Direct).unwrap();
    let list = device.create_command_list(0, &allocator).unwrap();
    (gpu, device, list)
}

#[test]
fn vertex_waves_capture_before_native_fragment_wave_with_atomics() {
    use crate::graphics::{
        modern::{VertexAttribute, VertexFormat},
        programmable::Assembly,
    };
    let device = device_for(&Gpu {
        native_waves: true,
        software_waves: true,
        ..Default::default()
    });
    let pipeline = device
        .create_graphics_pipeline(
            include_bytes!("../../../../tests/support/dxil/wave.vs.dxil"),
            include_bytes!("../../../../tests/support/dxil/wave_atomic.ps.dxil"),
            Assembly::Triangles,
            &[0, 1].map(|location| VertexAttribute {
                location,
                offset: 16 * location,
                format: VertexFormat::Float4,
            }),
        )
        .unwrap();
    assert!(pipeline.vertex.uses_waves());
    assert!(pipeline.pipeline.source.contains("subgroupAdd("));
    assert!(pipeline.pipeline.source.contains("atomicAdd("));
    assert!(pipeline.geometry.is_some());
}

#[test]
fn pre_raster_waves_require_native_subgroups_even_with_quad_replay() {
    use crate::graphics::{
        modern::{InputTopology, VertexAttribute, VertexFormat},
        programmable::Assembly,
    };
    let attributes = [0, 1].map(|location| VertexAttribute {
        location,
        offset: 16 * location,
        format: VertexFormat::Float4,
    });
    for native_waves in [false, true] {
        let device = device_for(&Gpu {
            native_waves,
            software_waves: true,
            ..Default::default()
        });
        for stage in 0..4 {
            let mut shaders = crate::direct3d::d3d12::ShaderSet {
                vertex: include_bytes!("../../../../tests/support/dxil/passthrough.vs.dxil"),
                pixel: include_bytes!("../../../../tests/support/dxil/tint.ps.dxil"),
                ..Default::default()
            };
            let topology = if stage >= 2 {
                shaders.hull = if stage == 2 {
                    include_bytes!("../../../../tests/support/dxil/wave.hs.dxil")
                } else {
                    include_bytes!("../../../../tests/support/dxil/triangle.hs.dxil")
                };
                shaders.domain = if stage == 3 {
                    include_bytes!("../../../../tests/support/dxil/wave.ds.dxil")
                } else {
                    include_bytes!("../../../../tests/support/dxil/triangle.ds.dxil")
                };
                InputTopology::Patch(3)
            } else {
                if stage == 0 {
                    shaders.vertex = include_bytes!("../../../../tests/support/dxil/wave.vs.dxil");
                } else {
                    shaders.geometry =
                        include_bytes!("../../../../tests/support/dxil/wave.gs.dxil");
                }
                InputTopology::Regular(Assembly::Triangles)
            };
            let result = device
                .create_graphics_pipeline_stages(shaders, topology, &attributes)
                .map(|_| ());
            assert_eq!(
                result,
                if native_waves {
                    Ok(())
                } else {
                    Err(Error::UNSUPPORTED)
                },
                "stage {stage}"
            );
        }
    }
}

#[test]
fn pixel_wave_replay_respects_renderer_and_shader_requirements() {
    use crate::graphics::{
        modern::{VertexAttribute, VertexFormat},
        programmable::Assembly,
    };
    let vertex = crate::test_dxbc::position_only_vertex_shader();
    let pixel = include_bytes!("../../../../tests/support/dxil/wave.ps.dxil");
    let sample = include_bytes!("../../../../tests/support/dxil/wave_sample.ps.dxil");
    for (native_waves, software_waves) in [(false, false), (false, true), (true, false)] {
        let device = device_for(&Gpu {
            native_waves,
            software_waves,
            ..Default::default()
        });
        assert_eq!(device.supports_pixel_waves(), native_waves);
        let compile = |shader: &[u8]| {
            device
                .create_graphics_pipeline(
                    &vertex,
                    shader,
                    Assembly::Triangles,
                    &[VertexAttribute {
                        location: 0,
                        offset: 0,
                        format: VertexFormat::Float4,
                    }],
                )
                .map(|_| ())
        };
        let unsupported = Err(Error::UNSUPPORTED);
        assert_eq!(
            compile(pixel),
            if native_waves || software_waves {
                Ok(())
            } else {
                unsupported
            }
        );
        assert_eq!(
            compile(sample),
            if native_waves { Ok(()) } else { unsupported }
        );
    }
}

#[test]
fn depth_and_multisampled_copies_require_whole_matching_surfaces() {
    for (format, flags, samples) in [
        (PixelFormat::Abgr8888, 1, 4),
        (PixelFormat::Z24S8, 2, 1),
        (PixelFormat::Z24S8, 2, 4),
    ] {
        let (mut gpu, d, mut list) = setup();
        let create = |samples, state| {
            d.create_texture_2d([4, 4], format, samples, flags, state)
                .unwrap()
        };
        let source = create(samples, S::COPY_SOURCE);
        let dest = create(samples, S::COPY_DEST);
        let region = source.color.image.bounds();
        list.copy_texture_region(&dest, [0, 0], &source, region);
        list.close().unwrap();
        let group = Group::accept(&d, QueueType::Direct, 1, &[&list]).unwrap();
        group.execute(&mut gpu).unwrap();
        assert_eq!(gpu.events, ["copy"]);

        let allocator = d.create_command_allocator(QueueType::Direct).unwrap();
        let mut partial = d.create_command_list(0, &allocator).unwrap();
        partial.copy_texture_region(&dest, [0, 0], &source, Rect { right: 3, ..region });
        assert_eq!(partial.close(), Err(Error::INVALID_ARGUMENT));
        if samples == 4 {
            let allocator = d.create_command_allocator(QueueType::Direct).unwrap();
            let mut mismatch = d.create_command_list(0, &allocator).unwrap();
            mismatch.copy_texture_region(&create(1, S::COPY_DEST), [0, 0], &source, region);
            assert_eq!(mismatch.close(), Err(Error::INVALID_ARGUMENT));
        }
    }
}

#[test]
fn regional_resolves_validate_before_encoding_and_preserve_sample_counts() {
    use modern::{ResolveMode::*, TextureAspect::*};
    let rect = Rect {
        left: 1,
        top: 2,
        right: 4,
        bottom: 4,
    };
    let base = PixelFormat::Abgr8888;
    for valid in [false, true] {
        let (mut gpu, d, mut list) = setup();
        let src = d
            .create_texture_2d([4, 4], base, 4, 1, S::RESOLVE_SOURCE)
            .unwrap();
        let ms = d
            .create_texture_2d([5, 3], base, 4, 1, S::RESOLVE_DEST)
            .unwrap();
        let target_state = if valid { S::RESOLVE_DEST } else { S::COPY_DEST };
        let dst = d
            .create_texture_2d([5, 3], base, 1, 1, target_state)
            .unwrap();
        list.resolve_subresource_region(&src, [1, 2], &src, Some(rect), Color, Decompress);
        list.resolve_subresource_region(&ms, [2, 1], &src, Some(rect), Color, Decompress);
        for mode in [Min, Max, Average] {
            list.resolve_subresource_region(&dst, [2, 1], &src, Some(rect), Color, mode);
        }
        list.close().unwrap();
        let group = Group::accept(&d, QueueType::Direct, 1, &[&list]).unwrap();
        drop((list, src, ms, dst));
        if valid {
            // Reject even a late unsupported operation before encoding a
            // prefix. The same group must still be executable afterwards.
            gpu.unsupported_region = Some(Max);
            assert_eq!(group.execute(&mut gpu), Err(Error::UNSUPPORTED));
            assert!(gpu.events.is_empty());
            gpu.unsupported_region = None;
            group.execute(&mut gpu).unwrap();
            assert_eq!(gpu.events, ["decompress", "min", "max", "average"]);
        } else {
            assert_eq!(group.execute(&mut gpu), Err(Error::INVALID_ARGUMENT));
            assert!(gpu.events.is_empty());
        }
    }
    for (format, aspect, origin, mode) in [
        (base, Color, [u32::MAX, 0], Max),
        (base, Color, [3, 1], Min),
        (base, Color, [2, 1], Decompress),
        (base, Depth, [2, 1], Min),
        (PixelFormat::Z24S8, Stencil, [2, 1], Average),
        (
            PixelFormat::Typed(crate::graphics::TypedFormat::R32Uint),
            Color,
            [2, 1],
            Average,
        ),
    ] {
        let (_, d, mut list) = setup();
        let flags = if format.is_depth() { 2 } else { 1 };
        let src = d
            .create_texture_2d([4, 4], format, 4, flags, S::RESOLVE_SOURCE)
            .unwrap();
        let dst = d
            .create_texture_2d([5, 3], format, 1, flags, S::RESOLVE_DEST)
            .unwrap();
        list.resolve_subresource_region(&dst, origin, &src, Some(rect), aspect, mode);
        assert_eq!(list.close(), Err(Error::INVALID_ARGUMENT));
    }
}

#[test]
fn resolve_validates_the_entire_group_before_encoding_msaa_clears() {
    for transition in [false, true] {
        let (mut gpu, d, mut list) = setup();
        let color = d
            .create_texture_2d([16, 16], PixelFormat::Abgr8888, 4, 1, S::RENDER_TARGET)
            .unwrap();
        let depth = d
            .create_texture_2d([16, 16], PixelFormat::Z24S8, 4, 2, S::DEPTH_WRITE)
            .unwrap();
        let dst = d
            .create_render_target(16, 16, PixelFormat::Abgr8888, S::RESOLVE_DEST)
            .unwrap();
        list.clear_render_target(&color, [1.; 4]);
        list.clear_depth_stencil(&depth, Some(0.75), Some(7));
        if transition {
            list.transition_texture(
                &color,
                S::RENDER_TARGET,
                S::RESOLVE_SOURCE,
                Transition::Full,
            );
        }
        list.resolve_subresource(&dst, &color);
        list.close().unwrap();
        let group = Group::accept(&d, QueueType::Direct, 1, &[&list]).unwrap();
        drop((color, depth, dst, list));
        if transition {
            group.execute(&mut gpu).unwrap();
            assert_eq!(gpu.events, ["color", "depth", "resolve"]);
        } else {
            assert_eq!(group.execute(&mut gpu), Err(Error::INVALID_ARGUMENT));
            assert!(gpu.events.is_empty());
        }
    }
}

#[test]
fn typed_resolves_preserve_the_selected_family_member_and_plane_states() {
    use crate::direct3d::d3d12::texture::layout::Layout;
    let (mut gpu, device, mut list) = setup();
    let layout = Layout {
        dimension: 3,
        width: 8,
        height: 8,
        layers: 2,
        mips: 1,
        format: 27,
    };
    let src = device
        .create_texture_layout(layout, 4, 1, S::RESOLVE_SOURCE)
        .unwrap();
    let dst = device
        .create_texture_layout(layout, 1, 1, S::RESOLVE_DEST)
        .unwrap();
    let typed = device
        .create_texture_layout(
            Layout {
                format: 29,
                ..layout
            },
            1,
            1,
            S::RESOLVE_DEST,
        )
        .unwrap();
    for invalid in [0, 27, 87] {
        assert_eq!(
            list.resolve_typed((&dst, 1), (&src, 1), invalid, None),
            Err(Error::INVALID_ARGUMENT)
        );
    }
    assert_eq!(
        list.resolve_typed((&typed, 1), (&src, 1), 28, None),
        Err(Error::INVALID_ARGUMENT)
    );
    list.resolve_typed((&typed, 1), (&src, 1), 29, None)
        .unwrap();
    let region = Rect {
        left: 1,
        top: 2,
        right: 4,
        bottom: 4,
    };
    list.resolve_typed(
        (&dst, 1),
        (&src, 1),
        29,
        Some(([2, 1], Some(region), modern::ResolveMode::Average)),
    )
    .unwrap();
    list.close().unwrap();
    let group = Group::accept(&device, QueueType::Direct, 1, &[&list]).unwrap();
    drop((list, src, dst, typed));
    group.execute(&mut gpu).unwrap();
    assert_eq!(gpu.resolve_formats, [[PixelFormat::Abgr8888Srgb; 2]; 2]);
}

#[test]
fn two_and_sixteen_sample_support_agrees_for_formats_allocations_and_images() {
    use crate::direct3d::d3d12::texture::layout::Layout;
    let (_, device, _) = setup();
    let layout = Layout {
        dimension: 3,
        width: 512,
        height: 512,
        layers: 1,
        mips: 1,
        format: 28,
    };
    for samples in [2, 16] {
        for format in [19, 20, 27, 28, 39, 40, 44, 45, 53, 55, 90, 87] {
            assert_eq!(device.multisample_quality_levels(format, samples, 0), Ok(1));
            assert_eq!(device.multisample_quality_levels(format, samples, 1), Ok(0));
        }
        assert_eq!(device.multisample_quality_levels(70, samples, 0), Ok(0));
        assert_eq!(device.multisample_quality_levels(71, samples, 0), Ok(0));
        let image = device
            .create_texture_2d(
                [512, 512],
                PixelFormat::Abgr8888,
                samples,
                1,
                S::RENDER_TARGET,
            )
            .unwrap();
        assert_eq!(image.sample_count(), samples);
        let ms_alignment = 4 << 20;
        assert_eq!(
            layout.allocation(samples, 0),
            Some((ms_alignment * u64::from(samples.div_ceil(4)), ms_alignment))
        );
    }
    assert_eq!(device.multisample_quality_levels(28, 8, 0), Ok(0));
    assert!(matches!(
        device.create_texture_2d([512, 512], PixelFormat::Abgr8888, 8, 1, S::RENDER_TARGET),
        Err(Error::UNSUPPORTED)
    ));
}

#[test]
fn format_roles_follow_the_input_layout_and_committed_texture_path() {
    let (_, d, _) = setup();
    for code in [6, 7, 8, 28, 42, 57, 87] {
        assert_eq!(d.format_support(code).unwrap()[0] & 3, 3);
    }
    assert_eq!(d.format_support(6).unwrap()[0] & 8, 8);
    assert_eq!(d.format_support(28).unwrap()[0] & 8, 0);
    for code in [29, 91, 93] {
        assert_eq!(d.format_support(code).unwrap()[0] & 2, 0);
    }
    for family in [1, 9, 23, 27, 39, 53, 60, 70, 90, 97] {
        assert_eq!(d.format_support(family).unwrap(), [0x10_1020, 0]);
    }
    assert_eq!(d.format_support(28).unwrap()[0] & 0xf0, 0x20);
    assert_eq!(d.format_support(71).unwrap()[0] & 0x1030, 0x1020);
    assert_eq!(d.multisample_quality_levels(71, 1, 0).unwrap(), 1);
    assert_eq!(d.multisample_quality_levels(71, 4, 0).unwrap(), 0);
    assert_eq!(d.format_support(71).unwrap()[0] & 0x0265_c000, 0);
    for (depth, stencil) in [(21, 22), (46, 47)] {
        let sampler = 0x0480_0600;
        assert_eq!(d.format_support(depth).unwrap()[0] & sampler, sampler);
        assert_eq!(d.format_support(stencil).unwrap()[0] & sampler, 0);
        assert_eq!(d.format_support(stencil).unwrap()[0] & 0x40_0100, 0x40_0100);
    }
    assert_eq!(d.format_support(103).unwrap(), [0, 0]);
    assert_eq!(d.multisample_quality_levels(103, 1, 0).unwrap(), 0);
}

#[test]
fn sparse_pixel_outputs_preserve_the_attachment_indices_and_dynamic_state() {
    use crate::{
        direct3d::d3d12::{Element, HeapType, OutputState, ShaderSet},
        graphics::{
            SignedRect,
            modern::{LineRasterization, VertexFormat, Viewport},
            programmable::{Assembly, Raster},
        },
        test_dxbc as dxbc,
    };
    let (mut gpu, d, mut list) = setup();
    let sampling = modern::Sampling {
        count: 4,
        pattern: modern::SamplePattern::Center,
    };
    let mut output = OutputState {
        strip_cut: None,
        formats: vec![PixelFormat::Abgr8888; 3],
        depth: Some(PixelFormat::Z24S8),
        sampling,
        raster: Raster {
            depth_write: true,
            sample_mask: 5,
            ..Default::default()
        },
        outputs: Default::default(),
        alpha_to_coverage: false,
        bias_slope: 0.,
        bias_clamp: 0.,
        depth_clip: true,
        front_ccw: false,
        lines: LineRasterization::Aliased,
    };
    output.outputs[2].write_mask = 3;
    let pso = d
        .named_graphics_pipeline(
            ShaderSet {
                vertex: &dxbc::position_only_vertex_shader(),
                pixel: &dxbc::mrt_depth_pixel_shader(),
                ..Default::default()
            },
            crate::graphics::modern::InputTopology::Regular(Assembly::Triangles),
            &[Element {
                semantic: "POSITION".into(),
                index: 0,
                format: VertexFormat::Float4,
                offset: 0,
                slot: 0,
                instance_step: None,
            }],
            output,
        )
        .unwrap();
    let create = |format, flags, state| {
        d.committed_texture_with_flags(
            crate::direct3d::d3d12::texture::layout::Layout {
                width: 16,
                height: 16,
                dimension: 3,
                layers: 1,
                mips: 1,
                format,
            },
            sampling,
            flags,
            state,
            0,
        )
        .unwrap()
    };
    let colors = (0..3)
        .map(|_| create(28, 1, S::RENDER_TARGET))
        .collect::<Vec<_>>();
    let depth = create(45, 2, S::DEPTH_WRITE);
    let mismatch = d
        .create_texture_2d([16, 16], PixelFormat::Z24S8, 4, 2, S::DEPTH_WRITE)
        .unwrap();
    let alloc = d.create_command_allocator(QueueType::Direct).unwrap();
    let mut invalid = d.create_command_list(0, &alloc).unwrap();
    invalid.set_render_targets(&colors, Some(&mismatch));
    assert_eq!(invalid.close(), Err(Error::INVALID_ARGUMENT));
    let vb = d
        .create_buffer(HeapType::Upload, 48, S::GENERIC_READ)
        .unwrap();
    list.set_graphics_pipeline(&pso);
    list.set_render_targets(&colors, Some(&depth));
    list.set_viewports(
        &[Viewport {
            x: 0.,
            y: 0.,
            width: 16.,
            height: 16.,
            near: 0.,
            far: 1.,
        }; 2],
    );
    list.set_scissor_rects(&[SignedRect::new(0, 0, 16, 16), SignedRect::new(-1, 1, 4, 16)]);
    list.set_stencil_reference(0xf27);
    list.set_blend_factor([0.5; 4]);
    list.set_vertex_buffer(&vb, 0, 16);
    // Neither zero vertices nor zero instances creates depth data. The first
    // barriers may still use a different pattern from these empty draws.
    list.draw_instanced(0..0, 0..1);
    list.draw_instanced(0..3, 0..0);
    list.set_sample_positions(4, 1, &[[1, 2]; 4]);
    list.transition_texture(&depth, S::DEPTH_WRITE, S::DEPTH_READ, Transition::Full);
    list.transition_texture(&depth, S::DEPTH_READ, S::DEPTH_WRITE, Transition::Full);
    list.set_sample_positions(0, 0, &[]);
    list.draw_instanced(0..3, 0..1);
    list.close().unwrap();
    Group::accept(&d, QueueType::Direct, 1, &[&list])
        .unwrap()
        .execute(&mut gpu)
        .unwrap();
    assert_eq!(gpu.events, ["MRT"]);
    assert_eq!(
        depth.color.depth_positions.as_ref().unwrap().get(),
        DepthHistory::Written(None)
    );
}

#[test]
fn tessellated_geometry_capture_preserves_adjacent_gpu_words_without_rasterizing() {
    use crate::{
        direct3d::d3d12::{Element, HeapType, OutputState, ShaderSet},
        graphics::modern::{
            InputTopology, LineRasterization, VertexFormat, stages::StreamOutputElement,
        },
        test_dxbc as dxbc,
    };
    for word in [16, 4] {
        let (mut gpu, d, mut list) = setup();
        let (hull, domain) = dxbc::triangle_tessellation_shaders(1.);
        let pso = d
            .named_graphics_pipeline(
                ShaderSet {
                    vertex: &dxbc::vertex_shader(),
                    hull: &hull,
                    domain: &domain,
                    geometry: &dxbc::tessellated_triangle_geometry_shader(),
                    outputs: &[(
                        0,
                        StreamOutputElement {
                            semantic: Some("COLOR"),
                            semantic_index: 0,
                            first_component: 0,
                            components: 4,
                            output_slot: 0,
                        },
                    )],
                    strides: &[16],
                    ..Default::default()
                },
                InputTopology::Patch(0),
                &[("POSITION", 3), ("COLOR", 31)].map(|(name, slot)| Element {
                    semantic: name.into(),
                    index: 0,
                    format: VertexFormat::Float4,
                    offset: 0,
                    slot,
                    instance_step: (slot == 31).then_some(2),
                }),
                OutputState {
                    strip_cut: None,
                    formats: Vec::new(),
                    depth: None,
                    sampling: modern::Sampling::SINGLE,
                    raster: Default::default(),
                    outputs: Default::default(),
                    alpha_to_coverage: false,
                    bias_slope: 0.,
                    bias_clamp: 0.,
                    depth_clip: true,
                    front_ccw: false,
                    lines: LineRasterization::Aliased,
                },
            )
            .unwrap();
        assert!(pso.accepts_topology(Some(InputTopology::Patch(3))));
        assert!(!pso.accepts_topology(Some(InputTopology::Patch(2))));
        let vb = d
            .create_buffer(HeapType::Upload, 96, S::GENERIC_READ)
            .unwrap();
        let out = d
            .create_buffer(HeapType::Default, 128, S::STREAM_OUT)
            .unwrap();
        let table = pso.create_table().unwrap();
        assert!(table.geometry().is_ok() && table.hull().is_ok() && table.domain().is_ok());
        list.set_graphics_table(&table);
        list.set_vertex_buffer_view(3, &vb, 0, 48, 16);
        list.set_vertex_buffer_view(31, &vb, 48, 48, 16);
        list.set_stream_output(0, &out, 16, 96, &out, word);
        list.draw_instanced(0..3, 0..1);
        list.close().unwrap();
        let group = Group::accept(&d, QueueType::Direct, 1, &[&list]).unwrap();
        drop((list, out, vb, table));
        if word == 16 {
            assert_eq!(group.execute(&mut gpu), Err(Error::INVALID_ARGUMENT));
            assert!(gpu.events.is_empty());
        } else {
            group.execute(&mut gpu).unwrap();
            assert_eq!(
                gpu.events,
                [
                    "load vertices",
                    "load count",
                    "load data",
                    "capture",
                    "store data",
                    "store count"
                ]
            );
        }
    }
}

#[test]
fn selected_render_layers_validate_each_plane_before_a_read_only_depth_draw() {
    use crate::{
        direct3d::d3d12::{HeapType, texture::layout::Layout},
        graphics::{
            modern::{VertexAttribute, VertexFormat},
            programmable::Assembly,
        },
        test_dxbc as dxbc,
    };
    for (read_only, bad_layer) in [
        (3, false),
        (3, true),
        (1, false),
        (1, true),
        (2, false),
        (2, true),
    ] {
        let (mut gpu, d, mut list) = setup();
        let layout = Layout {
            dimension: 3,
            width: 8,
            height: 8,
            mips: 2,
            layers: 3,
            format: 28,
        };
        let colors = d
            .create_texture_layout(layout, 1, 1, S::RENDER_TARGET)
            .unwrap();
        let depth = d
            .create_texture_layout(
                Layout {
                    format: 45,
                    ..layout
                },
                1,
                2,
                S::DEPTH_READ,
            )
            .unwrap();
        assert!(colors.attachment_range(2, 0, 1, 0).is_err());
        assert!(colors.attachment_range(1, 2, 2, 0).is_err());
        assert!(colors.attachment_range(1, 1, 2, 1).is_err());
        let layer_ids = [3, 5].map(|n| {
            (
                colors.subresource(n).unwrap().color.image.id(),
                depth.subresource(n).unwrap().color.image.id(),
            )
        });
        let pso = d
            .create_graphics_pipeline(
                &dxbc::position_only_vertex_shader(),
                &dxbc::color_target_pixel_shader([1.; 4]),
                Assembly::Triangles,
                &[VertexAttribute {
                    location: 0,
                    format: VertexFormat::Float4,
                    offset: 0,
                }],
            )
            .unwrap();
        let vb = d
            .create_buffer(HeapType::Upload, 48, S::GENERIC_READ)
            .unwrap();
        let selected = |t: &crate::direct3d::d3d12::Texture, flags| {
            t.attachment(t.attachment_range(1, 1, u32::MAX, flags).unwrap())
                .unwrap()
        };
        list.set_attachments(
            vec![selected(&colors, 0)],
            Some(selected(&depth, read_only)),
        );
        list.set_graphics_pipeline(&pso);
        list.set_vertex_buffer(&vb, 0, 16);
        if read_only == 3 {
            list.transition_texture(
                &depth.subresource(if bad_layer { 5 } else { 1 }).unwrap(),
                S::DEPTH_READ,
                S::DEPTH_WRITE,
                Transition::Full,
            );
        } else {
            let writable = if read_only == 1 {
                modern::TextureAspect::Stencil
            } else {
                modern::TextureAspect::Depth
            };
            // In the invalid case, only the second selected layer is missing
            // the required write state for the writable aspect.
            for index in [3, if bad_layer { 1 } else { 5 }] {
                list.transition_texture_plane(
                    depth.subresource(index).unwrap(),
                    writable,
                    S::DEPTH_READ,
                    S::DEPTH_WRITE,
                    Transition::Full,
                );
            }
        }
        list.draw_instanced(0..3, 0..1);
        list.close().unwrap();
        let group = Group::accept(&d, QueueType::Direct, 1, &[&list]).unwrap();
        drop((list, colors, depth, vb));
        if bad_layer {
            assert_eq!(group.execute(&mut gpu), Err(Error::INVALID_ARGUMENT));
            assert!(gpu.layers.is_empty());
        } else {
            group.execute(&mut gpu).unwrap();
            assert_eq!(gpu.layers, layer_ids);
            assert_eq!(gpu.read_only, read_only);
        }
    }
}

#[test]
fn placed_texture_ranges_follow_the_last_image_and_charge_the_heap_once() {
    use crate::direct3d::d3d12::texture::{TextureHeap, layout::Layout};
    let (_, d, _) = setup();
    let usage = || {
        d.dxgi_device()
            .adapter()
            .query_video_memory_info(1, 0, 0)
            .unwrap()
            .current_usage
    };
    let heap = TextureHeap::new(&d, 196608, 65536, 0x44).unwrap();
    let shape = Layout {
        dimension: 3,
        width: 128,
        height: 128,
        layers: 1,
        mips: 2,
        format: 28,
    };
    let place = |offset, mips| {
        heap.place(
            &d,
            offset,
            Layout { mips, ..shape },
            modern::Sampling::SINGLE,
            0,
            S::COMMON,
        )
    };
    // The second mip spills into the next allocation page.
    let first = place(0, 2).unwrap();
    let mip = first.subresource(1).unwrap().interop_image().clone();
    let other = place(131072, 1).unwrap();
    assert_eq!(usage(), 196608);
    let alias = heap
        .place(&d, 0, shape, modern::Sampling::SINGLE, 0, S::COPY_SOURCE)
        .unwrap();
    assert!(!alias.same_object(&first));
    assert_eq!(alias.state(), S::COPY_SOURCE);
    assert_eq!(first.state(), S::COMMON);
    assert_eq!(alias.subresource(1).unwrap().interop_image().id(), mip.id());
    let overlap = place(65536, 2).unwrap();
    assert_ne!(overlap.interop_image().id(), first.interop_image().id());
    let different = place(0, 1).unwrap();
    assert_ne!(different.interop_image().id(), first.interop_image().id());
    assert!(matches!(place(131072, 2), Err(Error::INVALID_ARGUMENT)));
    drop((heap, first, other, alias, overlap, different));
    assert_eq!(usage(), 196608);
    drop(mip);
    assert_eq!(usage(), 0);
}

#[test]
fn forced_samples_and_inner_coverage_follow_pixel_frequency_and_raster_mode() {
    use crate::{
        direct3d::d3d12::{Element, OutputState, ShaderSet},
        graphics::{
            modern::VertexFormat,
            programmable::{
                Assembly::{Lines, TriangleStrip, Triangles},
                ConservativeRasterizationMode as Mode, Raster,
            },
        },
        test_dxbc as dxbc,
    };
    let (_, device, _) = setup();
    let vertex = dxbc::position_only_vertex_shader();
    let pipeline = |pixel: &[u8], forced, samples, conservative, topology| {
        device
            .named_graphics_pipeline(
                ShaderSet {
                    vertex: &vertex,
                    pixel,
                    ..Default::default()
                },
                modern::InputTopology::Regular(topology),
                &[Element {
                    semantic: "POSITION".into(),
                    index: 0,
                    format: VertexFormat::Float4,
                    offset: 0,
                    slot: 0,
                    instance_step: None,
                }],
                OutputState {
                    strip_cut: None,
                    formats: vec![PixelFormat::Abgr8888],
                    depth: None,
                    sampling: modern::Sampling {
                        count: samples,
                        ..modern::Sampling::SINGLE
                    },
                    raster: Raster {
                        forced_sample_count: forced,
                        conservative,
                        ..Default::default()
                    },
                    outputs: Default::default(),
                    alpha_to_coverage: false,
                    bias_slope: 0.,
                    bias_clamp: 0.,
                    depth_clip: true,
                    front_ccw: false,
                    lines: modern::LineRasterization::Aliased,
                },
            )
            .map(|_| ())
    };
    let coverage = dxbc::coverage_input_pixel_shader(1, false);
    let sampled = dxbc::coverage_input_pixel_shader(1, true);
    let output = dxbc::coverage_output_pixel_shader(1);
    let inner = dxbc::inner_coverage_pixel_shader();
    let error = Err(Error::INVALID_ARGUMENT);
    assert_eq!(pipeline(&coverage, 1, 4, Mode::Off, Triangles), Ok(()));
    assert_eq!(pipeline(&output, 1, 4, Mode::Off, Triangles), Ok(()));
    assert_eq!(pipeline(&coverage, 4, 1, Mode::Off, Triangles), Ok(()));
    assert_eq!(pipeline(&coverage, 4, 4, Mode::Off, Triangles), error);
    assert_eq!(pipeline(&sampled, 4, 1, Mode::Off, Triangles), error);
    assert_eq!(pipeline(&inner, 0, 1, Mode::Off, Triangles), error);
    assert_eq!(pipeline(&inner, 0, 1, Mode::On, Lines), error);
    assert_eq!(pipeline(&inner, 0, 1, Mode::On, TriangleStrip), Ok(()));
}

#[test]
fn buffer_targets_check_placed_ranges_before_draw_and_pin_only_the_recorded_view() {
    use crate::{
        direct3d::d3d12::HeapType,
        graphics::{
            TypedFormat,
            modern::{VertexAttribute, VertexFormat},
            programmable::Assembly,
        },
        test_dxbc as dxbc,
    };
    for invalid_state in [true, false] {
        let (mut gpu, d, mut list) = setup();
        let heap = d.create_buffer_heap(HeapType::Default, 131072).unwrap();
        let state = if invalid_state {
            S::COPY_DEST
        } else {
            S::COMMON
        };
        let b = d
            .create_placed_buffer_view(&heap, 65536, 32, state, 1)
            .unwrap();
        let rtv =
            |elements| d.create_buffer_render_target_view(&b, TypedFormat::Rgba8Unorm, elements);
        assert!(rtv(2..2).is_err());
        assert!(rtv(2..9).is_err());
        assert!(rtv(2..u32::MAX).is_err());
        let allocator = d.create_command_allocator(QueueType::Direct).unwrap();
        let mut duplicate = d.create_command_list(0, &allocator).unwrap();
        duplicate.set_buffer_render_targets(&[rtv(1..5).unwrap(), rtv(4..8).unwrap()]);
        assert_eq!(duplicate.close(), Err(Error::INVALID_ARGUMENT));
        list.set_buffer_render_targets(&[rtv(0..4).unwrap(), rtv(4..8).unwrap()]);
        list.set_buffer_render_targets(&[rtv(2..6).unwrap()]);
        let pipeline = d
            .create_graphics_pipeline(
                &dxbc::position_only_vertex_shader(),
                &dxbc::color_target_pixel_shader([0., 1., 0., 1.]),
                Assembly::Triangles,
                &[VertexAttribute {
                    location: 0,
                    offset: 0,
                    format: VertexFormat::Float4,
                }],
            )
            .unwrap();
        let vertices = d
            .create_buffer(HeapType::Upload, 48, S::GENERIC_READ)
            .unwrap();
        list.set_graphics_pipeline(&pipeline);
        list.set_vertex_buffer(&vertices, 0, 16);
        list.draw_instanced(0..3, 0..1);
        list.close().unwrap();
        let group = Group::accept(&d, QueueType::Direct, 1, &[&list]).unwrap();
        drop((heap, b, duplicate, list));
        if invalid_state {
            assert_eq!(group.execute(&mut gpu), Err(Error::INVALID_ARGUMENT));
            assert!(gpu.events.is_empty());
        } else {
            group.execute(&mut gpu).unwrap();
            assert_eq!(gpu.events, ["buffer"]);
        }
    }
}

#[test]
fn sample_positions_are_copied_inherited_by_bundles_and_checked_before_gpu_work() {
    use crate::{
        direct3d::d3d12::HeapType,
        graphics::{
            modern::{VertexAttribute, VertexFormat},
            programmable::Assembly,
        },
        test_dxbc as dxbc,
    };
    let (mut gpu, d, mut list) = setup();
    let new_list = |kind| {
        d.create_command_list(0, &d.create_command_allocator(kind).unwrap())
            .unwrap()
    };
    for kind in [QueueType::Compute, QueueType::Copy, QueueType::Bundle] {
        let mut bad = new_list(kind);
        bad.set_sample_positions(1, 1, &[[0, 0]]);
        assert_eq!(bad.close(), Err(Error::INVALID_ARGUMENT));
    }
    let mut bad = new_list(QueueType::Direct);
    bad.set_sample_positions(4, 1, &[[8, 0]; 4]);
    assert_eq!(bad.close(), Err(Error::INVALID_ARGUMENT));
    let color = d
        .create_texture_2d([4, 4], PixelFormat::Abgr8888, 4, 1, S::RENDER_TARGET)
        .unwrap();
    let pipeline = d
        .create_graphics_pipeline(
            &dxbc::position_only_vertex_shader(),
            &dxbc::color_target_pixel_shader([0., 1., 0., 1.]),
            Assembly::Triangles,
            &[VertexAttribute {
                location: 0,
                offset: 0,
                format: VertexFormat::Float4,
            }],
        )
        .unwrap();
    let vertices = d
        .create_buffer(HeapType::Upload, 48, S::GENERIC_READ)
        .unwrap();
    let mut bundle = new_list(QueueType::Bundle);
    bundle.set_graphics_pipeline(&pipeline);
    bundle.draw_instanced(0..3, 0..1);
    bundle.close().unwrap();
    let mut bad = new_list(QueueType::Direct);
    bad.set_render_target(&color);
    bad.clear_render_target(&color, [0.; 4]);
    bad.set_sample_positions(1, 4, &[[0, 0]; 4]);
    bad.execute_bundle(&bundle);
    bad.close().unwrap();
    assert_eq!(
        Group::accept(&d, QueueType::Direct, 1, &[&bad])
            .unwrap()
            .execute(&mut gpu),
        Err(Error::INVALID_ARGUMENT)
    );
    assert!(gpu.events.is_empty());
    let mut values = [[-8, 7], [7, -8], [0, 0], [-1, -1]];
    list.set_render_target(&color);
    list.set_vertex_buffer(&vertices, 0, 16);
    list.set_sample_positions(4, 1, &values);
    values.fill([0, 0]);
    list.execute_bundle(&bundle);
    list.draw_instanced(0..3, 0..1);
    list.set_sample_positions(1, 4, &values);
    list.set_sample_positions(0, 0, &[]);
    list.close().unwrap();
    Group::accept(&d, QueueType::Direct, 1, &[&list])
        .unwrap()
        .execute(&mut gpu)
        .unwrap();
    assert_eq!(gpu.events, ["custom", "custom"]);
}

#[test]
fn programmed_depth_history_is_transactional_and_follows_copied_storage() {
    let (mut gpu, d, mut list) = setup();
    let new_list = || {
        d.create_command_list(0, &d.create_command_allocator(QueueType::Direct).unwrap())
            .unwrap()
    };
    let depth = |state| {
        d.create_texture_2d([4, 4], PixelFormat::Z24S8, 4, 2, state)
            .unwrap()
    };
    let src = depth(S::COMMON);
    let dst = depth(S::COPY_DEST);
    let pattern = [[-8, 7], [7, -8], [0, 0], [-1, -1]];
    let submit = |mut list: CommandList, gpu: &mut Gpu| {
        list.close().unwrap();
        Group::accept(&d, QueueType::Direct, 1, &[&list])
            .unwrap()
            .execute(gpu)
    };
    let clear = |list: &mut CommandList| {
        list.set_sample_positions(4, 1, &pattern);
        list.transition_texture(&src, S::COMMON, S::DEPTH_WRITE, Transition::Full);
        list.clear_depth_stencil(&src, Some(0.75), Some(7));
    };
    clear(&mut list);
    list.set_sample_positions(0, 0, &[]);
    list.transition_texture(&src, S::DEPTH_WRITE, S::COPY_SOURCE, Transition::Full);
    assert_eq!(submit(list, &mut gpu), Err(Error::INVALID_ARGUMENT));
    assert!(gpu.events.is_empty());
    assert_eq!(src.state(), S::COMMON);
    assert_eq!(
        src.color.depth_positions.as_ref().unwrap().get(),
        DepthHistory::Unwritten
    );

    let mut copy = new_list();
    clear(&mut copy);
    copy.transition_texture(&src, S::DEPTH_WRITE, S::COPY_SOURCE, Transition::Full);
    copy.copy_texture_region(&dst, [0, 0], &src, src.color.image.bounds());
    submit(copy, &mut gpu).unwrap();
    assert_eq!(gpu.events, ["depth", "copy"]);
    let mut wrong = new_list();
    wrong.set_sample_positions(4, 1, &[[1, 1]; 4]);
    wrong.transition_texture(&dst, S::COPY_DEST, S::DEPTH_WRITE, Transition::Full);
    assert_eq!(submit(wrong, &mut gpu), Err(Error::INVALID_ARGUMENT));
    let mut next = new_list();
    next.set_sample_positions(4, 1, &pattern);
    next.transition_texture(&dst, S::COPY_DEST, S::DEPTH_WRITE, Transition::Full);
    next.set_sample_positions(0, 0, &[]);
    next.clear_depth_stencil(&dst, Some(0.75), Some(7));
    next.transition_texture(&dst, S::DEPTH_WRITE, S::COPY_SOURCE, Transition::Full);
    submit(next, &mut gpu).unwrap();
    assert_eq!(gpu.events, ["depth", "copy", "depth"]);
    let mut changed = new_list();
    changed.set_sample_positions(4, 1, &pattern);
    changed.transition_texture(&dst, S::COPY_SOURCE, S::DEPTH_WRITE, Transition::Full);
    assert_eq!(submit(changed, &mut gpu), Err(Error::INVALID_ARGUMENT));
    assert_eq!(dst.state(), S::COPY_SOURCE);
}

#[test]
fn predicated_depth_overwrite_cannot_publish_an_ambiguous_sample_pattern() {
    use crate::direct3d::d3d12::HeapType;
    for clear in [false, true] {
        let (mut gpu, d, mut list) = setup();
        let depth = d
            .create_texture_2d([4, 4], PixelFormat::Z24S8, 4, 2, S::DEPTH_WRITE)
            .unwrap();
        let condition = d
            .create_buffer(HeapType::Upload, 8, S::GENERIC_READ)
            .unwrap();
        condition.write(0, &[0; 8]).unwrap();
        list.set_sample_positions(4, 1, &[[2, 3]; 4]);
        list.clear_depth_stencil(&depth, Some(0.75), Some(7));
        list.set_predication(Some(&condition), 0, false);
        if clear {
            list.clear_state();
        } else {
            list.set_sample_positions(0, 0, &[]);
        }
        list.clear_depth_stencil(&depth, Some(0.75), Some(7));
        list.close().unwrap();
        let group = Group::accept(&d, QueueType::Direct, 1, &[&list]).unwrap();
        let result = group.execute(&mut gpu);
        let history = depth.color.depth_positions.as_ref().unwrap().get();
        if clear {
            result.unwrap();
            assert_eq!(gpu.events, ["depth", "depth"]);
            assert_eq!(history, DepthHistory::Written(None));
        } else {
            assert_eq!(result, Err(Error::UNSUPPORTED));
            assert!(gpu.events.is_empty());
            assert_eq!(history, DepthHistory::Unwritten);
        }
    }
}

#[test]
fn identical_depth_aliases_share_history_but_not_state() {
    use crate::direct3d::d3d12::TextureHeap;
    let (_, device, _) = setup();
    let heap = TextureHeap::new(&device, 65536, 65536, 0x84).unwrap();
    let create = |state| {
        heap.place_2d(&device, 0, [8, 8], PixelFormat::Z24S8, 2, state)
            .unwrap()
    };
    let first = create(S::DEPTH_WRITE);
    let second = create(S::DEPTH_READ);
    let mut states = GroupStates::default();
    let pattern = modern::SamplePositions::new(1, 1, &[[2, -3]]).unwrap();
    states
        .set_depth(&first.color, Some(&pattern), true)
        .unwrap();
    assert_eq!(
        states.set_depth(&first.color, None, true),
        Err(Error::UNSUPPORTED)
    );
    states.check_depth(&second.color, Some(&pattern)).unwrap();
    assert_eq!(
        states.check_depth(&second.color, None),
        Err(Error::INVALID_ARGUMENT)
    );
    states.publish(QueueType::Direct);
    drop(first);
    assert_eq!(second.state(), S::DEPTH_READ);
    GroupStates::default()
        .check_depth(&second.color, Some(&pattern))
        .unwrap();
}

#[test]
fn partial_stencil_copy_ignores_depth_pattern_and_requires_copy_states() {
    use modern::TextureAspect::{Depth, Stencil};
    let (mut gpu, device, mut list) = setup();
    let make = |state| {
        device
            .create_texture_2d([8, 8], PixelFormat::Z24S8, 4, 2, state)
            .unwrap()
    };
    let source = make(S::COPY_SOURCE);
    let dest = make(S::COPY_DEST);
    let rect = Rect {
        left: 1,
        top: 2,
        right: 4,
        bottom: 4,
    };
    list.set_sample_positions(4, 1, &[[2, 3]; 4]);
    list.copy_depth_stencil_plane(&dest, [2, 1], &source, rect, Stencil);
    list.set_sample_positions(0, 0, &[]);
    list.copy_depth_stencil_plane(&dest, [2, 1], &source, rect, Depth);
    list.close().unwrap();
    Group::accept(&device, QueueType::Direct, 1, &[&list])
        .unwrap()
        .execute(&mut gpu)
        .unwrap();
    assert_eq!(gpu.events, ["decompress", "decompress"]);
    assert_eq!(
        dest.color.depth_positions.as_ref().unwrap().get(),
        DepthHistory::Written(None)
    );
    let (_, _, mut bad) = setup();
    bad.copy_depth_stencil_plane(&dest, [2, 1], &source, rect, Depth);
    assert_eq!(bad.close(), Err(Error::INVALID_ARGUMENT));
}

#[test]
fn discard_only_releases_a_fully_covered_depth_plane_and_stages_the_change() {
    use crate::direct3d::d3d12::ResourceHandle;
    use modern::TextureAspect;
    for (plane, right, valid) in [(0, 4, true), (0, 3, false), (1, 4, false)] {
        let (mut gpu, d, mut list) = setup();
        let depth = d
            .create_texture_2d([4, 4], PixelFormat::Z24S8, 4, 2, S::DEPTH_WRITE)
            .unwrap();
        list.set_sample_positions(4, 1, &[[-8, 7], [7, -8], [0, 0], [-1, -1]]);
        list.clear_depth_stencil(&depth, Some(0.75), Some(7));
        list.set_sample_positions(0, 0, &[]);
        let full = depth.color.image.bounds();
        let mut rects = [
            Rect {
                left: 2,
                right,
                ..full
            },
            Rect { right: 2, ..full },
        ];
        list.discard_resource(
            ResourceHandle::Texture(depth.clone()),
            Some((plane, 1)),
            &mut rects,
        )
        .unwrap();
        list.transition_texture_plane(
            depth.clone(),
            TextureAspect::Depth,
            S::DEPTH_WRITE,
            S::COPY_SOURCE,
            Transition::Full,
        );
        list.close().unwrap();
        let result = Group::accept(&d, QueueType::Direct, 1, &[&list])
            .unwrap()
            .execute(&mut gpu);
        if valid {
            result.unwrap();
            assert_eq!(gpu.events, ["depth"]);
            assert_eq!(depth.state(), S::COPY_SOURCE);
        } else {
            assert_eq!(result, Err(Error::INVALID_ARGUMENT));
            assert!(gpu.events.is_empty());
            assert_eq!(depth.state(), S::DEPTH_WRITE);
        }
        assert_eq!(
            depth.color.depth_positions.as_ref().unwrap().get(),
            DepthHistory::Unwritten
        );
    }
}

#[test]
fn discard_respects_queue_classes_and_uav_state() {
    use crate::direct3d::d3d12::{HeapType, ResourceHandle};
    let (mut gpu, d, _) = setup();
    for (kind, flags, state, expected) in [
        (QueueType::Compute, 4, S::UNORDERED_ACCESS, true),
        (QueueType::Compute, 4, S::COPY_SOURCE, false),
        (QueueType::Compute, 0, S::COPY_DEST, false),
        (QueueType::Copy, 4, S::COPY_DEST, false),
        (QueueType::Bundle, 4, S::UNORDERED_ACCESS, false),
    ] {
        let buffer = d
            .create_buffer_with_flags(HeapType::Default, 64, state, flags)
            .unwrap();
        let mut list = d
            .create_command_list(0, &d.create_command_allocator(kind).unwrap())
            .unwrap();
        let recorded = list.discard_resource(ResourceHandle::Buffer(buffer), None, &mut []);
        if flags == 0 || kind != QueueType::Compute {
            assert_eq!(recorded, Err(Error::INVALID_ARGUMENT));
            continue;
        }
        recorded.unwrap();
        list.close().unwrap();
        let result = Group::accept(&d, kind, 1, &[&list])
            .unwrap()
            .execute(&mut gpu);
        assert_eq!(result.is_ok(), expected);
    }
}
