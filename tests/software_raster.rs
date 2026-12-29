#[path = "support/software_raster.rs"]
mod raster;

#[test]
fn standard_sample_masks_assign_a_shared_edge_to_one_primitive() {
    use raster::{Case, coverage};
    for (samples, expected) in [(1, 0), (4, 0b0101), (8, 0b0010_1001)] {
        let first = Case::half_quad(samples);
        let second = Case::other_half(samples);
        assert_eq!(coverage(first), expected);
        assert_eq!(coverage(second), ((1 << samples) - 1) ^ expected);
    }
}

#[test]
fn homogeneous_near_clip_discards_the_outside_corner() {
    let clipping = raster::Case {
        vertices: [[-1., 1., -1., 1.], [1., 1., 1., 1.], [-1., -1., 1., 1.]],
        viewport: [0., 0., 2., 2.],
        ..raster::Case::half_quad(8)
    };
    assert_eq!(raster::coverage(clipping), 0b1101_0110);
    assert_eq!(
        raster::coverage(raster::Case {
            depth_clip: false,
            ..clipping
        }),
        255
    );
}

#[test]
fn gpu_raster_source_validates_with_core_wgsl() {
    let source = concat!(
        include_str!("../src/graphics/texel_encoding.wgsl"),
        include_str!("../src/webgpu/software_raster.wgsl"),
        include_str!("support/software_raster.wgsl"),
    );
    let module = naga::front::wgsl::parse_str(source).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();
}

#[path = "support/software_output.rs"]
mod output;

#[test]
fn ordered_samples_count_only_coverage_that_passes_depth_and_stencil() {
    let mut case = output::Case::overlapping();
    let forward = output::merge(case);
    assert_eq!(forward[..2], [2, 1]);
    assert_eq!(forward[12..], [5, 5, 4, 4, 9, 9, 0, 0]);
    case.operations.reverse();
    let reverse = output::merge(case);
    assert_eq!(reverse[..2], [4, 1]);
    assert_eq!(reverse[12..], [4, 4, 4, 4, 9, 9, 0, 0]);
}

#[test]
fn gpu_output_source_validates_with_core_wgsl() {
    let source = concat!(
        include_str!("../src/graphics/texel_encoding.wgsl"),
        include_str!("../src/webgpu/software_raster.wgsl"),
        include_str!("../src/webgpu/software_output.wgsl"),
        include_str!("support/software_output.wgsl"),
    );
    let module = naga::front::wgsl::parse_str(source).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();
}

#[path = "support/software_color.rs"]
mod color;

#[test]
fn color_merge_preserves_sample_order_bit_masks_and_unwritten_channels() {
    let cases = color::cases();
    let forward = color::merge(cases[0]);
    let reverse = color::merge(cases[1]);
    assert_eq!(forward[0], [32, 64, 96, 128]);
    assert_eq!(forward[1], [48, 64, 191, 255]);
    assert_eq!(reverse[1], [64, 64, 191, 255]);
    assert_ne!(forward[1], forward[7]);
}

#[test]
fn software_color_merge_source_validates_with_core_wgsl() {
    let source = concat!(
        include_str!("../src/graphics/texel_encoding.wgsl"),
        include_str!("../src/webgpu/software_raster.wgsl"),
        include_str!("../src/webgpu/software_output.wgsl"),
        include_str!("../src/graphics/normalized_color.wgsl"),
        include_str!("../src/webgpu/software_color.wgsl"),
        include_str!("support/software_color.wgsl"),
    );
    let module = naga::front::wgsl::parse_str(source).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();
}

#[test]
fn integrated_software_draw_accepts_core_wgsl() {
    let source = concat!(
        include_str!("../src/graphics/texel_encoding.wgsl"),
        include_str!("../src/webgpu/software_raster.wgsl"),
        include_str!("../src/webgpu/software_output.wgsl"),
        include_str!("../src/graphics/normalized_color.wgsl"),
        include_str!("../src/webgpu/software_color.wgsl"),
        "
struct DxSoftwareFragment { survives: bool, colors: array<vec4<u32>,8>, depth: f32, coverage:u32, stencil_ref:u32 }
const SOFTWARE_SAMPLE_FREQUENCY = false;
const SOFTWARE_HAS_PIXEL_SHADER = true;
const SOFTWARE_HAS_VERTEX_SHADER = true;
const SOFTWARE_CORNERS = 3u;
const SOFTWARE_COLOR_SLOTS = 2u;
const SOFTWARE_COLOR_ATTACHMENT = true;
const SOFTWARE_DEPTH_ATTACHMENT = true;
const SOFTWARE_WRITES_STENCIL_REF = false;
const SOFTWARE_FORCED_SAMPLES = 0u;
const SOFTWARE_CUSTOM_POSITIONS = false;
const SOFTWARE_CONSERVATIVE_RASTER = false;
const SOFTWARE_INNER_COVERAGE = false;
const SOFTWARE_PIPELINE_STATISTICS = true;
const SOFTWARE_OUTPUT_LOGIC = false;
const SOFTWARE_DUAL_SOURCE = false;
fn software_primitive_id(row: u32) -> u32 { return 0u; }
fn software_accepts_layer(row: u32) -> bool { return true; }
fn software_primitive_distances(row: u32) -> SoftwareDistances { return SoftwareDistances(); }
fn software_fragment(primitive:SoftwarePrimitive, row:u32, tri:RasterTriangle, w:vec3<f32>, pixel:vec2<i32>, centroid:vec2<i32>, sample:vec2<i32>, front_facing:bool, sample_index:u32, input_coverage:u32) -> DxSoftwareFragment {
    var result:DxSoftwareFragment;
    result.survives=true;
    result.depth=raster_interpolate(tri, sample, w).position.z;
    result.coverage=0xffffffffu;
    return result;
}
",
        include_str!("../src/webgpu/software/line.wgsl"),
        include_str!("../src/webgpu/software/draw.wgsl"),
        include_str!("../src/webgpu/software/draw/color_words.wgsl"),
        include_str!("../src/webgpu/software/draw/depth_words.wgsl"),
        include_str!("../src/webgpu/software/draw/color_attachment.wgsl"),
        include_str!("../src/webgpu/software/draw/depth_attachment.wgsl"),
        include_str!("../src/webgpu/software/draw/primitive_batch.wgsl"),
        include_str!("../src/webgpu/software/draw_parallel.wgsl"),
        include_str!("../src/webgpu/software/statistics.wgsl"),
        include_str!("../src/webgpu/software/viewport_default.wgsl"),
    )
    .replace(
        "/* SOFTWARE_STATISTIC_FIELDS */",
        "padding: u32, statistics: array<atomic<u32>, 22>,",
    );
    for (inline, provider) in [
        (
            false,
            include_str!("../src/webgpu/software/draw/captured_vertices.wgsl"),
        ),
        (
            true,
            concat!(
                include_str!("../src/graphics/ia_vertex.wgsl"),
                include_str!("../src/graphics/ia_primitive.wgsl"),
                include_str!("../src/webgpu/software/draw/inline_fetch.wgsl"),
                include_str!("../src/webgpu/software/draw/inline_vertices.wgsl"),
                include_str!("../src/webgpu/software/draw/inline_statistics.wgsl"),
                "
const SOFTWARE_INLINE_INDEXED = false;
const SOFTWARE_INLINE_STRIP = true;
const SOFTWARE_ADJACENCY_WIDTH = 0u;
const SOFTWARE_ADJACENCY_STEP = 1u;
const SOFTWARE_ADJACENCY_FLAGS = 0u;
fn inline_argument(slot: u32) -> u32 { return captured_arguments[slot]; }
fn inline_index(row: u32) -> u32 { return row; }
fn inline_is_cut(raw: u32) -> bool { return false; }
fn software_inline_inputs(vertex: vec2u, instance: u32) -> array<vec4u, 32> {
    var inputs: array<vec4u, 32>;
    inputs[0] = inline_decode(vec4u(vertex, instance, 0u), 0u, 4u, 0u);
    return inputs;
}
fn dx_software_vertex(inputs: array<vec4u, 32>) -> array<vec4u, 32> { return inputs; }
",
            ),
        ),
    ] {
        for mode in 0..if inline { 3 } else { 1 } {
            let counted = mode != 0;
            let entry = match mode {
                1 => concat!(
                    "fn stream_draw(base: u32) -> u32 { return base; }\n",
                    include_str!("../src/webgpu/software/draw/count_stream.wgsl")
                ),
                2 => concat!(
                    include_str!("../src/webgpu/software/draw/addressed.wgsl"),
                    include_str!("../src/webgpu/software/draw/count_stream.wgsl")
                ),
                _ => include_str!("../src/webgpu/software/draw/single_record.wgsl"),
            };
            for (count, programmed) in [(0, false), (8, false), (0, true), (8, true)] {
                let variant = format!("{source}\n{provider}\n{entry}").replace(
                    "const RASTER_EXTRA_CLIP_PLANES = 0u;",
                    &format!("const RASTER_EXTRA_CLIP_PLANES = {count}u;"),
                );
                let variant = if programmed {
                    variant
                        .replace(
                            "const SOFTWARE_CUSTOM_POSITIONS = false;",
                            "const SOFTWARE_CUSTOM_POSITIONS = true;",
                        )
                        .replace(
                            "const RASTER_SAMPLE_CAPACITY = 8u;",
                            "const RASTER_SAMPLE_CAPACITY = 16u;",
                        )
                        .replace("/* SOFTWARE_SAMPLE_TABLE */", "positions: vec4u,")
                        .replace(
                            "/* RASTER_POSITION_OVERRIDE */",
                            include_str!("../src/webgpu/software/draw/sample_positions.wgsl"),
                        )
                } else {
                    variant
                };
                let variant = if inline {
                    variant
                        .replace(
                            "rows: array<SoftwarePrimitive>,",
                            "@align(16) arguments: array<u32, 5>,",
                        )
                        .replace(
                            "captured_arguments",
                            if counted {
                                "stream_arguments"
                            } else {
                                "primitive_page.arguments"
                            },
                        )
                } else {
                    variant
                };
                let module = naga::front::wgsl::parse_str(&variant).unwrap();
                naga::valid::Validator::new(
                    naga::valid::ValidationFlags::all(),
                    naga::valid::Capabilities::SHADER_FLOAT16_IN_FLOAT32,
                )
                .validate(&module)
                .unwrap();
            }
        }
    }
}

#[test]
fn opaque_vertex_producer_source_validates_with_core_wgsl() {
    let source = concat!(
        include_str!("../src/webgpu/software/draw/ordered_vertex.wgsl"),
        include_str!("support/ordered_vertex.wgsl"),
    );
    let module = naga::front::wgsl::parse_str(source).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();
}

#[test]
fn depth_region_resolve_validates_with_core_wgsl() {
    for source in [
        include_str!("../src/webgpu/software/depth_region.wgsl"),
        include_str!("../src/webgpu/software/depth_region/linear.wgsl"),
    ] {
        let module = naga::front::wgsl::parse_str(source).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap();
    }
}

#[test]
fn color_region_resolve_validates_with_core_wgsl() {
    let source = concat!(
        include_str!("../src/graphics/texel_encoding.wgsl"),
        include_str!("../src/webgpu/software_raster.wgsl"),
        include_str!("../src/webgpu/software_output.wgsl"),
        include_str!("../src/graphics/normalized_color.wgsl"),
        include_str!("../src/webgpu/software_color.wgsl"),
        include_str!("../src/webgpu/software/resolve.wgsl"),
    );
    let module = naga::front::wgsl::parse_str(source).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();
}
