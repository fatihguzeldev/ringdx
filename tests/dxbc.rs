#[path = "support/dxbc.rs"]
mod fixtures;
#[path = "support/dxbc_fxc.rs"]
mod fxc;
#[path = "support/dxbc_level9.rs"]
mod level9;

use ringdx::shaders::{
    ShaderFault, ShaderStage,
    dxbc::{
        ComponentType, ConstantBuffer, Pipeline, ResourceStage, SamplePair, Shader, SystemValue,
    },
};

#[test]
fn vertex_and_domain_shaders_admit_unsigned_raster_routing_outputs() {
    let vertex = Shader::parse(&fixtures::routed_vertex_shader(1, 2), ShaderStage::Vertex).unwrap();
    let (_, domain) = fixtures::routed_domain_shaders(1, 2);
    let domain = ringdx::shaders::dxbc::DomainShader::parse(&domain).unwrap();
    for outputs in [vertex.outputs(), domain.outputs()] {
        assert_eq!(outputs[2].system_value, SystemValue::RenderTargetArrayIndex);
        assert_eq!(outputs[3].system_value, SystemValue::ViewportArrayIndex);
        assert!(
            outputs[2..]
                .iter()
                .all(|param| param.component_type == ComponentType::Uint && param.mask == 1)
        );
    }
}

#[test]
fn shader_inner_coverage_uses_the_scalar_system_input() {
    let shader =
        Shader::parse(&fixtures::inner_coverage_pixel_shader(), ShaderStage::Pixel).unwrap();
    assert_eq!(shader.inputs()[0].system_value, SystemValue::InnerCoverage);
    let source = shader.software_fragment_source().unwrap();
    naga::front::wgsl::parse_str(&source).unwrap();
    assert!(source.contains("vec4<u32>(input_coverage)"));
}

#[test]
fn shader_stencil_reference_uses_the_unsigned_output_register() {
    for (per_sample, early) in [(false, false), (true, false), (false, true)] {
        let shader = Shader::parse(
            &fixtures::stencil_reference_pixel_shader(per_sample, early),
            ShaderStage::Pixel,
        )
        .unwrap();
        assert!(shader.outputs().iter().any(|output| {
            output.system_value == SystemValue::StencilRef
                && output.component_type == ComponentType::Uint
                && output.mask == 1
        }));
        let source = shader.software_fragment_source().unwrap();
        naga::front::wgsl::parse_str(&source).unwrap();
        assert!(source.contains("out.stencil_ref = o_stencil_ref"));
        assert!(source.contains(".x & 255u"));
    }
}

#[test]
fn shader_rasterizer_ordered_flags_admit_raw_and_typed_pixel_uavs() {
    let shader = Shader::parse(
        &fixtures::rasterizer_ordered_uav_shader(),
        ShaderStage::Pixel,
    )
    .unwrap();
    let source = shader.software_fragment_source().unwrap();
    naga::front::wgsl::parse_str(&source).unwrap();
}

#[test]
fn clip_cull_distances_are_float_and_allow_distinct_modes_in_one_register() {
    let vs = Shader::parse(&fixtures::distance_vertex_shader(), ShaderStage::Vertex).unwrap();
    for allowed in [2, 3] {
        let ps = Shader::parse(
            &fixtures::distance_pixel_shader(allowed),
            ShaderStage::Pixel,
        )
        .unwrap();
        let pipeline = Pipeline::link(&vs, &ps).unwrap();
        let module = naga::front::wgsl::parse_str(pipeline.source()).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap();
    }
    assert!(Shader::parse(&fixtures::distance_pixel_shader(4), ShaderStage::Pixel).is_err());
}

#[test]
fn parses_full_pixel_constants_with_typed_uav_dimensions() {
    Shader::parse(
        &fixtures::constant_shader_typed_dimensions(3),
        ShaderStage::Pixel,
    )
    .unwrap();
}

#[test]
fn permits_float_uav_exchange_without_allowing_float_integer_atomics() {
    use ringdx::shaders::dxbc::ComputeShader;
    for dimension in [1, 3] {
        let shader =
            |exchange| fixtures::float_uav_exchange_shader(dimension, exchange, 0x8000_0000);
        ComputeShader::parse(&shader(true)).unwrap();
        assert!(ComputeShader::parse(&shader(false)).is_err());
    }
}

#[test]
fn coherent_admission_preserves_the_last_group_reads_after_fence() {
    use ringdx::shaders::dxbc::ComputeShader;
    for (coherent, texture) in [(false, false), (true, false), (true, true)] {
        let shader =
            ComputeShader::parse(&fixtures::coherent_compute_shader(coherent, texture)).unwrap();
        assert_eq!(shader.workgroup_size(), [2, 1, 1]);
        assert_eq!(shader.source().contains("cs_guest_group("), coherent);
        let module = naga::front::wgsl::parse_str(shader.source()).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap();
    }
}

#[test]
fn accepts_workgroup_uniform_barrier_control_and_rejects_per_lane_rendezvous() {
    use ringdx::shaders::dxbc::ComputeShader;
    for looped in [false, true] {
        let shader = ComputeShader::parse(&fixtures::conditional_coherent_compute_shader(
            false, looped,
        ))
        .unwrap();
        let module = naga::front::wgsl::parse_str(shader.source()).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap();
        assert!(
            ComputeShader::parse(&fixtures::conditional_coherent_compute_shader(true, looped))
                .is_err()
        );
    }
    let shader = ComputeShader::parse(&fixtures::conditional_full_tgsm_shader()).unwrap();
    assert_eq!(shader.workgroup_storage_bytes(), 32_768);
    let module = naga::front::wgsl::parse_str(shader.source()).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();
}

#[test]
fn splits_divergent_if_arms_at_pure_memory_fences() {
    use ringdx::shaders::dxbc::ComputeShader;
    for intervening in [false, true] {
        let shader =
            ComputeShader::parse(&fixtures::divergent_memory_fence_shader(intervening)).unwrap();
        let module = naga::front::wgsl::parse_str(shader.source()).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap();
    }
}

#[test]
fn schedules_workgroup_collectives_selected_by_computed_values() {
    use ringdx::shaders::dxbc::ComputeShader;
    for indexable in [false, true] {
        let shader =
            ComputeShader::parse(&fixtures::computed_selector_compute_fence(indexable, false))
                .unwrap_or_else(|error| panic!("indexable={indexable}: {error:?}"));
        assert_eq!(shader.workgroup_storage_bytes(), 8);
        let module = naga::front::wgsl::parse_str(shader.source()).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap();
    }
    assert_eq!(
        ComputeShader::parse(&fixtures::computed_selector_compute_fence(false, true))
            .unwrap_err()
            .reason,
        "DXBC thread-group barrier requires provably uniform control"
    );
}

#[test]
fn schedules_workgroup_collectives_selected_by_shared_memory() {
    use ringdx::shaders::dxbc::ComputeShader;
    for varying_address in [false, true] {
        let shader =
            ComputeShader::parse(&fixtures::shared_selector_compute_fence(varying_address))
                .unwrap();
        assert_eq!(shader.workgroup_storage_bytes(), 24);
        let module = naga::front::wgsl::parse_str(shader.source()).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap();
    }
}

#[test]
fn recognizes_workgroup_uniform_reads_from_read_only_resources() {
    use ringdx::shaders::dxbc::ComputeShader;
    assert!(ComputeShader::parse(&fixtures::read_only_compute_fence_shader(false)).is_ok());
    assert_eq!(
        ComputeShader::parse(&fixtures::read_only_compute_fence_shader(true))
            .unwrap_err()
            .reason,
        "DXBC thread-group barrier requires provably uniform control"
    );
}

#[test]
fn links_patch_only_tessellation_without_control_point_outputs() {
    use ringdx::shaders::dxbc::{DomainShader, HullShader};
    let (hull, domain) = fixtures::patch_only_tessellation_shaders();
    let hull = HullShader::parse(&hull).unwrap();
    let domain = DomainShader::parse(&domain).unwrap();
    assert_eq!(hull.layout().input_control_points, 3);
    assert_eq!(hull.layout().output_control_points, 0);
    assert_eq!(domain.control_point_count(), 0);
    hull.link_domain(&domain).unwrap();
    for source in [hull.source(), domain.source()] {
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
fn hull_patch_phases_can_read_a_subset_of_the_control_points() {
    use ringdx::shaders::dxbc::HullShader;

    let (shader, _) = fixtures::patch_only_tessellation_with_subsets(1);
    let shader = HullShader::parse(&shader).unwrap();
    let module = naga::front::wgsl::parse_str(shader.source()).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();
    let (outside_patch, _) = fixtures::patch_only_tessellation_with_subsets(4);
    assert!(HullShader::parse(&outside_patch).is_err());
}

#[test]
fn translates_ordinary_subroutines_with_bounded_returns_and_shader_registers() {
    use ringdx::shaders::dxbc::ComputeShader;
    for (bytes, shared_bytes) in [
        (fixtures::compute_ordinary_subroutine_shader(false, 1, 2), 0),
        (fixtures::compute_ordinary_subroutine_shader(true, 1, 2), 8),
        (fixtures::compute_subroutine_stack_limit_shader(), 0),
    ] {
        let compute = ComputeShader::parse(&bytes).unwrap();
        assert_eq!(compute.workgroup_storage_bytes(), shared_bytes);
        let module = naga::front::wgsl::parse_str(compute.source()).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap();
    }
    for (conditional, nested, reason) in [
        (7, 2, "unknown DXBC subroutine label"),
        (1, 1, "recursive DXBC subroutine"),
    ] {
        assert_eq!(
            ComputeShader::parse(&fixtures::compute_ordinary_subroutine_shader(
                false,
                conditional,
                nested
            ))
            .unwrap_err()
            .reason,
            reason,
        );
    }
    let vertex = Shader::parse(
        &fixtures::position_subroutine_vertex_shader(),
        ShaderStage::Vertex,
    )
    .unwrap();
    assert!(vertex.vertex_capture().is_ok());
    let pixel = Shader::parse(
        &fixtures::derivative_subroutine_pixel_shader(),
        ShaderStage::Pixel,
    )
    .unwrap();
    let pipeline = Pipeline::link(&vertex, &pixel).unwrap();
    naga::front::wgsl::parse_str(pipeline.source()).unwrap();
}

#[test]
fn schedules_compute_fences_after_divergent_loops_switches_and_returns() {
    use ringdx::shaders::dxbc::ComputeShader;
    for (bytecode, shared_bytes) in [
        (fixtures::divergent_loop_fence_shader(), 8),
        (fixtures::divergent_switch_fence_shader(), 8),
        (fixtures::retired_lane_full_tgsm_fence_shader(), 32_768),
    ] {
        let shader = ComputeShader::parse(&bytecode).unwrap();
        assert_eq!(shader.workgroup_storage_bytes(), shared_bytes);
        let module = naga::front::wgsl::parse_str(shader.source()).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap();
    }
}

#[test]
fn parses_device_memory_fences_in_pixel_shader_control_flow() {
    let shader = Shader::parse(
        &fixtures::fenced_pixel_uav_shader(0x4000, 2),
        ShaderStage::Pixel,
    )
    .unwrap();
    let vertex = Shader::parse(
        &fixtures::position_only_vertex_shader(),
        ShaderStage::Vertex,
    )
    .unwrap();
    let linked = Pipeline::link(&vertex, &shader).unwrap();
    assert!(!linked.source().contains("storageBarrier"));
    for flags in [0x1000, 0x2000, 0x4800, 0x5000] {
        assert!(
            Shader::parse(
                &fixtures::fenced_pixel_uav_shader(flags, 2),
                ShaderStage::Pixel
            )
            .is_err()
        );
    }
}

#[test]
fn captures_vertex_registers_and_links_them_back_to_the_pixel_stage() {
    let vertex = Shader::parse(&fixtures::vertex_shader(), ShaderStage::Vertex).unwrap();
    let pixel = Shader::parse(&fixtures::pixel_shader(), ShaderStage::Pixel).unwrap();
    let capture = vertex.vertex_capture().unwrap();
    assert_eq!(capture.input_registers, 2);
    assert_eq!(capture.output_registers, 2);
    let outputs = [
        ringdx::shaders::dxbc::Input {
            semantic: "SV_Position".into(),
            semantic_index: 0,
            location: 0,
            component_type: ComponentType::Float,
            mask: 15,
            system_value: SystemValue::Position,
        },
        ringdx::shaders::dxbc::Input {
            semantic: "COLOR".into(),
            semantic_index: 0,
            location: 1,
            component_type: ComponentType::Float,
            mask: 15,
            system_value: SystemValue::Arbitrary,
        },
    ];
    let pipeline = Pipeline::link_captured_outputs(&outputs, Some(&pixel)).unwrap();
    for source in [capture.program.source(), pipeline.source()] {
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
fn vertex_capture_reflects_sampled_resources_in_compute_wgsl() {
    for sample in [false, true] {
        let vertex = Shader::parse(
            &fixtures::textured_vertex_shader(sample),
            ShaderStage::Vertex,
        )
        .unwrap();
        let capture = vertex.vertex_capture().unwrap();
        let program = capture.program;
        assert_eq!(program.textures().len(), 1);
        assert_eq!(program.textures()[0].stage, ResourceStage::Vertex);
        assert_eq!(program.textures()[0].slot, 4);
        assert_eq!(program.samplers().len(), usize::from(sample));
        assert_eq!(program.uses_texture_load(), !sample);
        let module = naga::front::wgsl::parse_str(program.source()).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap();
    }
}

#[test]
fn compute_uses_dispatch_thread_and_structured_uav_bounds() {
    use ringdx::shaders::dxbc::{ComputeShader, StorageAccess, StorageKind, StorageUse};
    let code = fixtures::compute_fill_shader();
    let shader = ComputeShader::parse(&code).unwrap();
    assert_eq!(shader.workgroup_size(), [4, 1, 1]);
    assert_eq!(
        shader.storage_buffers(),
        &[StorageUse {
            slot: 0,
            access: StorageAccess::ReadWrite,
            kind: StorageKind::Structured { stride: 4 },
        }]
    );
    assert!(shader.constant_buffers().is_empty());
    assert!(shader.source().contains("@builtin(global_invocation_id)"));
    assert!(
        shader
            .source()
            .contains("@group(0) @binding(142) var<storage, read_write>")
    );
    assert!(
        shader
            .source()
            .contains("@group(0) @binding(150) var<uniform>")
    );
    assert!(shader.source().contains("address >= bounds.y / 1u"));
    let module = naga::front::wgsl::parse_str(shader.source()).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();
    assert_eq!(module.entry_points[0].name, "compute_main");
    assert!(ComputeShader::parse(&fixtures::vertex_shader()).is_err());
    assert!(Shader::parse(&code, ShaderStage::Vertex).is_err());
}

#[test]
fn compute_workgroup_memory_keeps_raw_and_structured_ranges_separate() {
    use ringdx::shaders::dxbc::ComputeShader;

    let bytes = fixtures::compute_workgroup_exchange_shader();
    let shader = ComputeShader::parse(&bytes).unwrap();
    assert_eq!(shader.workgroup_storage_bytes(), 32);
    assert_eq!(shader.storage_buffers().len(), 1);
    let source = shader.source();
    assert!(source.contains("var<workgroup> cs_shared: array<u32, 8>;"));
    assert!(source.contains("let bounds = vec2<u32>(0u, 4u);"));
    assert!(source.contains("let bounds = vec2<u32>(4u, 4u);"));
    assert_eq!(source.matches("workgroupBarrier();").count(), 2);
    assert!(source.contains("cs_store_g1("));
    assert!(source.contains("cs_load_g0("));
    let module = naga::front::wgsl::parse_str(source).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();

    let mut oversize = bytes;
    let declaration = oversize
        .windows(4)
        .position(|word| word == 0x0400_009fu32.to_le_bytes())
        .unwrap();
    oversize[declaration + 12..declaration + 16].copy_from_slice(&32768u32.to_le_bytes());
    assert_eq!(
        ComputeShader::parse(&oversize).unwrap_err().fault,
        ShaderFault::Invalid
    );
}

#[test]
fn translates_original_fxc_raw_uav_compute_shader() {
    use ringdx::shaders::dxbc::{ComputeShader, StorageKind};
    let shader = ComputeShader::parse(fxc::COMPUTE_RAW).unwrap();
    assert_eq!(shader.workgroup_size(), [16, 8, 3]);
    assert_eq!(shader.storage_buffers()[0].kind, StorageKind::Raw);
    let source = shader.source();
    for name in [
        "global_invocation_id",
        "workgroup_id",
        "local_invocation_id",
        "local_invocation_index",
        "cs_load142(",
        "cs_store142(",
        "storageBarrier();",
        "workgroupBarrier();",
    ] {
        assert!(source.contains(name), "{name}");
    }
    let module = naga::front::wgsl::parse_str(source).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();
}

#[test]
fn translates_original_fxc_workgroup_shader_at_full_precision() {
    use ringdx::shaders::dxbc::ComputeShader;

    let shader = ComputeShader::parse(fxc::WORKGROUP_SHARED).unwrap();
    assert_eq!(shader.workgroup_size(), [16, 8, 3]);
    assert_eq!(shader.workgroup_storage_bytes(), 384 * 16);
    assert_eq!(shader.storage_buffers().len(), 1);
    assert_eq!(shader.constant_buffers()[0].slot, 0);
    let source = shader.source();
    assert!(source.contains("var<workgroup> cs_shared: array<u32, 1536>;"));
    assert_eq!(source.matches("workgroupBarrier();").count(), 2);
    assert_eq!(source.matches("storageBarrier();").count(), 2);
    assert!(source.contains("dx_float_to_int("));
    let module = naga::front::wgsl::parse_str(source).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();
}

#[test]
fn lowers_original_fxc_shared_atomics_without_changing_the_uav_type() {
    use ringdx::shaders::dxbc::ComputeShader;

    let shader = ComputeShader::parse(fxc::WORKGROUP_ATOMICS).unwrap();
    assert_eq!(shader.workgroup_storage_bytes(), 384 * 20);
    assert_eq!(shader.storage_buffers().len(), 1);
    let source = shader.source();
    assert!(source.contains("var<workgroup> cs_shared: array<atomic<u32>, 1920>;"));
    assert!(source.contains("var<storage, read_write> cs_buffer142: array<u32>;"));
    assert!(source.contains("atomicOr(cell, value)"));
    assert!(source.contains("atomicCompareExchangeWeak(cell, compare, value)"));
    assert!(source.contains("atomicLoad(&cs_shared"));
    assert!(source.contains("atomicStore(&cs_shared"));
    let module = naga::front::wgsl::parse_str(source).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();
}

#[test]
fn structured_uav_atomics_share_memory_with_regular_stores() {
    use ringdx::shaders::dxbc::ComputeShader;

    let shader = ComputeShader::parse(&fixtures::compute_structured_atomic_shader()).unwrap();
    assert_eq!(shader.workgroup_storage_bytes(), 0);
    let source = shader.source();
    assert!(source.contains("var<storage, read_write> cs_buffer142: array<atomic<u32>>;"));
    assert!(source.contains("atomicStore(&cs_buffer142"));
    assert!(source.contains("min(bitcast<i32>(previous), bitcast<i32>(value))"));
    assert!(source.contains("previous.exchanged || seen != compare"));
    let module = naga::front::wgsl::parse_str(source).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();
}

#[test]
fn float_to_integer_clamps_overflow_and_clears_nan_before_float_conversion() {
    use ringdx::shaders::dxbc::ComputeShader;

    Shader::parse(fxc::FLOAT_TO_INTEGER, ShaderStage::Vertex).unwrap();
    let shader = ComputeShader::parse(&fixtures::compute_float_to_integer_shader()).unwrap();
    let source = shader.source();
    assert!(source.contains("select(0x4f800000u, 0x4f000000u, signed)"));
    assert!(source.contains("bitcast<vec4<f32>>(select(bits, zero, overflow))"));
    assert!(source.contains("magnitude > vec4<u32>(0x7f800000u)"));
    assert!(source.contains("select(vec4<u32>(0x7fffffffu), vec4<u32>(0x80000000u), negative)"));
    assert!(source.contains("vec4<u32>(0xffffffffu), overflow), zero, negative | nan"));
    let module = naga::front::wgsl::parse_str(source).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();
}

#[test]
fn validates_dxbc_bit_operations_in_compute() {
    let shader =
        ringdx::shaders::dxbc::ComputeShader::parse(&fixtures::compute_bit_operations_shader())
            .unwrap();
    let module = naga::front::wgsl::parse_str(shader.source()).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();
}

#[test]
fn validates_resinfo_without_a_sampler_for_each_texture_shape() {
    for dimension in 2..=10 {
        let shader = ringdx::shaders::dxbc::ComputeShader::parse(
            &fixtures::compute_texture_dimensions_shader(dimension, false),
        )
        .unwrap();
        assert_eq!(shader.textures().len(), 1);
        assert!(shader.samplers().is_empty());
        let module = naga::front::wgsl::parse_str(shader.source()).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::CUBE_ARRAY_TEXTURES,
        )
        .validate(&module)
        .unwrap();
    }
}

#[test]
fn links_original_fxc_register_indexed_constant_buffers() {
    let vertex = Shader::parse(
        &fixtures::constant_index_vertex_shader(1),
        ShaderStage::Vertex,
    )
    .unwrap();
    let pixel = Shader::parse(fxc::RELATIVE_CONSTANTS, ShaderStage::Pixel).unwrap();
    let pipeline = Pipeline::link(&vertex, &pixel).unwrap();
    let source = pipeline.source();
    assert!(source.contains("if index >= 16u { return vec4<u32>(0u); }"));
    assert!(source.contains("dx_read_cb_ps_1(r0.x).zzzz"));
    assert!(source.contains("dx_read_cb_ps_0(r0.x).wyyy"));
    assert_eq!(pipeline.constant_buffers().len(), 2);
    let module = naga::front::wgsl::parse_str(source).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();
}

#[test]
fn validates_register_indexed_temporary_reads_and_writes() {
    let vertex =
        Shader::parse(&fixtures::packed_index_vertex_shader(), ShaderStage::Vertex).unwrap();
    for code in [
        fxc::INDEXABLE_TEMP,
        &fixtures::indexable_write_pixel_shader(),
    ] {
        let pixel = Shader::parse(code, ShaderStage::Pixel).unwrap();
        let pipeline = Pipeline::link(&vertex, &pixel).unwrap();
        let source = pipeline.source();
        assert!(source.contains("x0[min(r0.x, x0_count - 1u)]"));
        if code != fxc::INDEXABLE_TEMP {
            assert!(source.contains("if dx_write_index1 < x0_count"));
        }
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
fn emits_original_fxc_loop_and_conditional_break() {
    let vertex = Shader::parse(&fixtures::loop_vertex_shader(), ShaderStage::Vertex).unwrap();
    let pixel = Shader::parse(fxc::LOOP, ShaderStage::Pixel).unwrap();
    let pipeline = Pipeline::link(&vertex, &pixel).unwrap();
    assert_eq!(pipeline.pixel_target_write_masks()[0], 1);
    let source = pipeline.source();
    assert!(source.contains("loop {"));
    assert!(source.contains("if r0.zzzz.x != 0u { break; }"));
    let module = naga::front::wgsl::parse_str(source).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();
}

#[test]
fn expands_geometry_stream_records_with_restart_and_register_masks() {
    use ringdx::shaders::dxbc::{GeometryInput, GeometryOutput, GeometryShader};

    let shader = GeometryShader::parse(&fixtures::geometry_point_to_triangle_shader()).unwrap();
    assert_eq!(shader.input_primitive(), GeometryInput::Point);
    assert_eq!(shader.output_topology(), GeometryOutput::TriangleStrip);
    assert_eq!(shader.max_vertices(), 3);
    assert_eq!(shader.instances(), 1);
    assert_eq!(shader.input_register_count(), 2);
    assert_eq!(shader.output_register_count(), 2);
    assert_eq!(shader.input_read_masks(), [15, 15]);
    assert!(!shader.uses_primitive_id());
    assert!(!shader.uses_instance_id());
    let source = shader.source();
    assert_eq!(source.matches("geom_count = geom_emit(").count(), 3);
    assert_eq!(source.matches("geom_count == geom_max_vertices").count(), 3);
    assert!(source.contains("geom_restart[0] = true;"));
    assert!(source.contains("vec4<u32>(select(0u, 1u, restart), stream, 0u, 0u)"));
    assert!(source.contains("select(geom_input_registers, geom_config.w, geom_config.w != 0u)"));
    assert!(source.contains("geom_capture_row * 1u * geom_input_stride"));
    assert!(source.contains(
        "select(0u, geom_parameters.first_primitive, geom_parameters.patch_count != 0u)"
    ));
    assert!(source.contains("geom_input_base + 0u * geom_input_stride + 1u"));
    let module = naga::front::wgsl::parse_str(source).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();
    assert_eq!(module.entry_points[0].name, "geometry_main");
}

#[test]
fn geometry_declares_the_pixel_viewport_index_system_value() {
    use ringdx::shaders::dxbc::{GeometryShader, SystemValue};

    let geometry = GeometryShader::parse(&fixtures::geometry_viewport_index_shader()).unwrap();
    assert!(geometry.stream_outputs(0).iter().any(|output| {
        output.system_value == SystemValue::ViewportArrayIndex
            && output.location == 2
            && output.mask == 1
    }));
    let pixel = Shader::parse(
        &fixtures::system_value_pixel_shader_at("SV_ViewportArrayIndex", 5, 2, 16),
        ShaderStage::Pixel,
    )
    .unwrap();
    Pipeline::link_captured_outputs(geometry.stream_outputs(0), Some(&pixel)).unwrap();
}

#[test]
fn geometry_stream_signatures_can_alias_physical_output_registers() {
    use ringdx::shaders::dxbc::{GeometryOutput, GeometryShader};

    let input = fixtures::geometry_multi_stream_shader();
    let shader = GeometryShader::parse(&input).unwrap();
    assert_eq!(shader.output_register_count(), 2);
    assert_eq!(shader.max_vertices(), 7);
    for (stream, semantic) in ["VALUE0", "COLOR", "VALUE2", "VALUE3"]
        .into_iter()
        .enumerate()
    {
        let stream = stream as u8;
        assert_eq!(
            shader.stream_topology(stream),
            Some(GeometryOutput::PointList)
        );
        assert_eq!(shader.stream_outputs(stream)[1].semantic, semantic);
        assert_eq!(shader.stream_outputs(stream)[1].location, 1);
    }
    let module = naga::front::wgsl::parse_str(shader.source()).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();
    let mut bad_topology = input.clone();
    let tagged = bad_topology
        .chunks_exact(4)
        .position(|word| word == 0x0100_085cu32.to_le_bytes())
        .unwrap()
        * 4;
    bad_topology[tagged..tagged + 4].copy_from_slice(&0x0100_185cu32.to_le_bytes());
    assert!(GeometryShader::parse(&bad_topology).is_err());
}

#[test]
fn geometry_hull_and_domain_reflect_texture_reads_in_compute_wgsl() {
    use ringdx::shaders::dxbc::{DomainShader, GeometryShader, HullShader};
    let (hull_code, domain_code) = fixtures::sampled_tessellation_shaders();
    let hull = HullShader::parse(&hull_code).unwrap();
    let domain = DomainShader::parse(&domain_code).unwrap();
    let geometry = GeometryShader::parse(&fixtures::sampled_geometry_shader()).unwrap();
    for (source, resources, stage, samples, loads) in [
        (
            geometry.source(),
            geometry.sampled_resources(),
            ResourceStage::Geometry,
            true,
            false,
        ),
        (
            hull.source(),
            hull.sampled_resources(),
            ResourceStage::Hull,
            true,
            true,
        ),
        (
            domain.source(),
            domain.sampled_resources(),
            ResourceStage::Domain,
            false,
            true,
        ),
    ] {
        assert_eq!(resources.textures.len(), 1);
        assert_eq!(resources.textures[0].stage, stage);
        assert_eq!(resources.textures[0].slot, 4);
        assert_eq!(resources.samplers.len(), usize::from(samples));
        assert_eq!(resources.uses_texture_load, loads);
        let binding = resources.textures[0].binding();
        assert_eq!(source.matches(&format!("var dx_tex{binding}:")).count(), 1);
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
fn geometry_hull_and_domain_share_bounded_buffer_srv_lowering() {
    use ringdx::shaders::dxbc::{
        DomainShader, GeometryShader, HullShader, StorageAccess, StorageKind, StorageUse,
    };
    let (hs, ds) = fixtures::buffer_tessellation_shaders();
    let gs = fixtures::buffer_geometry_shader();
    let hull = HullShader::parse(&hs).unwrap();
    let domain = DomainShader::parse(&ds).unwrap();
    let geometry = GeometryShader::parse(&gs).unwrap();
    let structured = StorageKind::Structured { stride: 24 };
    for (source, storage, kind) in [
        (hull.source(), hull.storage_buffers(), structured),
        (domain.source(), domain.storage_buffers(), StorageKind::Raw),
        (geometry.source(), geometry.storage_buffers(), structured),
    ] {
        assert_eq!(
            storage,
            &[StorageUse {
                slot: 4,
                access: StorageAccess::ReadOnly,
                kind
            }]
        );
        assert_eq!(
            source
                .matches("@group(1) @binding(18) var<storage, read>")
                .count(),
            1
        );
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
fn compute_and_captured_multisample_loads_use_sample_planes() {
    use ringdx::shaders::dxbc::{ComputeShader, GeometryShader};
    for samples in [0, 2, 4, 8] {
        let compute = ComputeShader::parse(&fixtures::compute_ms_load_shader(samples, 2)).unwrap();
        let geometry =
            GeometryShader::parse(&fixtures::multisampled_geometry_shader(samples)).unwrap();
        let vertex = Shader::parse(
            &fixtures::multisampled_vertex_shader(samples),
            ShaderStage::Vertex,
        )
        .unwrap();
        let capture = vertex.vertex_capture().unwrap();
        for (source, binding) in [
            (compute.source(), 4),
            (
                geometry.source(),
                geometry.sampled_resources().textures[0].binding(),
            ),
            (capture.program.source(), 148),
        ] {
            assert!(source.contains(&format!("dx_tex{binding}: texture_2d_array<f32>")));
            let module = naga::front::wgsl::parse_str(source).unwrap();
            naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::empty(),
            )
            .validate(&module)
            .unwrap();
        }
        if matches!(samples, 0 | 4) {
            let pixel = Shader::parse(
                &fixtures::multisample_texture_load_shader(samples, 2),
                ShaderStage::Pixel,
            )
            .unwrap();
            let render = Pipeline::link(&vertex, &pixel).unwrap();
            assert!(
                render
                    .source()
                    .contains("dx_tex148: texture_multisampled_2d<f32>")
            );
            assert!(
                render
                    .source()
                    .contains("dx_tex4: texture_multisampled_2d<f32>")
            );
        }
    }
}

#[test]
fn geometry_output_limit_counts_declared_components() {
    use ringdx::shaders::dxbc::GeometryShader;

    let mut bytes = fixtures::geometry_point_to_triangle_shader();
    let count_declaration = bytes
        .chunks_exact(4)
        .position(|word| word == 0x0200_005eu32.to_le_bytes())
        .unwrap()
        * 4
        + 4;
    bytes[count_declaration..count_declaration + 4].copy_from_slice(&128u32.to_le_bytes());
    assert!(GeometryShader::parse(&bytes).is_ok());
    bytes[count_declaration..count_declaration + 4].copy_from_slice(&129u32.to_le_bytes());
    assert_eq!(
        GeometryShader::parse(&bytes).unwrap_err().fault,
        ShaderFault::Invalid
    );
}

#[test]
fn geometry_primitive_id_resets_for_each_graphics_instance() {
    use ringdx::shaders::dxbc::GeometryShader;

    let shader = GeometryShader::parse(&fixtures::geometry_system_ids_shader()).unwrap();
    assert_eq!(shader.instances(), 2);
    assert!(shader.uses_primitive_id());
    assert!(shader.uses_instance_id());
    let source = shader.source();
    assert!(source.contains("geom_primitive_row = geom_invocation / 2u"));
    assert!(source.contains("row % max(instances, 1u)"));
    assert!(source.contains("geom_draw_arguments[4] + lo"));
    assert!(source.contains("@group(0) @binding(19) var<storage, read> geom_patch_counts"));
    assert!(source.contains("geom_instance = geom_invocation % 2u"));
    let module = naga::front::wgsl::parse_str(source).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();
}

#[test]
fn geometry_reads_all_thirty_two_control_points_from_an_untessellated_patch() {
    use ringdx::shaders::dxbc::{GeometryInput, GeometryShader};

    let geometry = GeometryShader::parse(&fixtures::geometry_shader_for_patch(32)).unwrap();
    assert_eq!(geometry.input_primitive(), GeometryInput::Patch(32));
    assert!(
        geometry
            .source()
            .contains("geom_input_base + 31u * geom_input_stride")
    );
    let module = naga::front::wgsl::parse_str(geometry.source()).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();
}

#[test]
fn geometry_relative_vertex_access_is_bounded_to_its_primitive() {
    use ringdx::shaders::dxbc::{GeometryInput, GeometryShader};

    let shader = GeometryShader::parse(&fixtures::geometry_select_line_vertex_shader(0)).unwrap();
    assert_eq!(shader.input_primitive(), GeometryInput::Line);
    assert_eq!(shader.input_read_masks(), [15]);
    let source = shader.source();
    assert!(source.contains("if vertex >= 2u { return vec4<u32>(0u); }"));
    assert!(source.contains(
        "geom_read(geom_input_base, geom_input_stride, (r0.x + 1u), 0u, vec2<u32>(0u, 1u))"
    ));
    let module = naga::front::wgsl::parse_str(source).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();
}

#[test]
fn links_signed_and_unsigned_render_target_outputs_without_float_conversion() {
    use ringdx::shaders::dxbc::ComponentType;
    let vertex = Shader::parse(&fixtures::vertex_shader(), ShaderStage::Vertex).unwrap();
    for (signed, ty, name) in [
        (false, ComponentType::Uint, "u32"),
        (true, ComponentType::Sint, "i32"),
    ] {
        let code = fixtures::integer_target_pixel_shader(signed, [u32::MAX, 0x1234_5678, 0, 1]);
        let pixel = Shader::parse(&code, ShaderStage::Pixel).unwrap();
        let pipeline = Pipeline::link(&vertex, &pixel).unwrap();
        assert_eq!(pipeline.pixel_target_components()[0], Some(ty));
        let source = pipeline.source();
        assert!(source.contains(&format!("@location(0) color0: vec4<{name}>")));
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
fn geometry_relative_attribute_access_reflects_every_register_in_its_range() {
    use ringdx::shaders::dxbc::GeometryShader;

    let bytes = fixtures::geometry_select_line_attribute_shader();
    let shader = GeometryShader::parse(&bytes).unwrap();
    assert_eq!(shader.input_read_masks(), [15, 15]);
    let source = shader.source();
    assert!(source.contains("const geom_range_1 = vec2<u32>(0u, 2u);"));
    assert!(source.contains("slot < range.x || slot >= range.y || slot >= stride"));
    assert!(source.contains(
        "geom_read(geom_input_base, geom_input_stride, (r0.x + 1u), (r0.y + 1u), geom_range_1)"
    ));
    let module = naga::front::wgsl::parse_str(source).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();

    let mut missing_range = bytes;
    let operand = missing_range
        .windows(4)
        .position(|word| word == 0x06e0_1e46u32.to_le_bytes())
        .unwrap();
    missing_range[operand + 16..operand + 20].copy_from_slice(&2u32.to_le_bytes());
    assert_eq!(
        GeometryShader::parse(&missing_range).unwrap_err().fault,
        ShaderFault::Invalid
    );
}

#[test]
fn emits_original_fxc_domain_shader_with_indexed_patch_data() {
    use ringdx::shaders::dxbc::{DomainShader, TessellationDomain};

    let shader = DomainShader::parse(fxc::DOMAIN).unwrap();
    assert_eq!(shader.domain(), TessellationDomain::Quad);
    assert_eq!(shader.control_point_count(), 16);
    assert_eq!(shader.control_register_count(), 1);
    assert_eq!(shader.patch_register_count(), 10);
    assert_eq!(shader.output_register_count(), 1);
    assert_eq!(shader.control_read_masks(), [7]);
    assert_eq!(shader.patch_read_masks(), [1, 1, 1, 1, 1, 1, 15, 7, 7, 7]);
    let source = shader.source();
    assert!(source.contains("@binding(5) var<uniform> cb_ds_0:"));
    assert!(source.contains("vec4<u32>(work.xyz, 0u)"));
    assert!(source.contains("if vertex >= 16u"));
    assert!(source.contains("domain_patch_range_7 = vec2<u32>(7u, 10u)"));
    let module = naga::front::wgsl::parse_str(source).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();
    assert_eq!(module.entry_points[0].name, "domain_main");
}

#[test]
fn emits_original_fxc_hull_control_fork_and_join_phases() {
    use ringdx::shaders::dxbc::{
        HullPhaseKind, HullShader, TessellationDomain, TessellationOutput, TessellationPartitioning,
    };

    let shader = HullShader::parse(fxc::HULL).unwrap();
    let layout = shader.layout();
    assert_eq!(layout.domain, TessellationDomain::Quad);
    assert_eq!(layout.partitioning, TessellationPartitioning::FractionalOdd);
    assert_eq!(layout.output, TessellationOutput::TrianglesClockwise);
    assert_eq!(
        [layout.input_control_points, layout.output_control_points],
        [32, 16]
    );
    assert_eq!(layout.maximum_tessellation_factor, 3.0);
    assert_eq!(shader.register_counts(), [1, 1, 7]);
    assert_eq!(
        shader.phases(),
        &[
            (HullPhaseKind::ControlPoint, 16),
            (HullPhaseKind::Fork, 4),
            (HullPhaseKind::Fork, 1),
            (HullPhaseKind::Join, 2),
        ]
    );
    assert_eq!(shader.input_read_masks()[0], 15);
    let source = shader.source();
    assert!(source.contains("let primitive = hull_config.w + id.x;"));
    assert!(source.contains("hull_cp_read(hull_cp_input_base,"));
    assert!(source.contains("hull_out_range_4 = vec2<u32>(4u, 6u);"));
    assert!(source.contains("hull_patch[hull_patch_base + 6u]"));
    let module = naga::front::wgsl::parse_str(source).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();
    assert_eq!(module.entry_points[0].name, "hull_main");
}

#[test]
fn coverage_special_registers_link_for_pixel_and_sample_frequency() {
    let vertex = Shader::parse(&fixtures::vertex_shader(), ShaderStage::Vertex).unwrap();
    for (bytecode, reads, writes) in [
        (
            fixtures::coverage_input_pixel_shader(0x05, false),
            true,
            false,
        ),
        (
            fixtures::coverage_input_pixel_shader(0x05, true),
            true,
            false,
        ),
        (fixtures::coverage_output_pixel_shader(0x82), false, true),
    ] {
        let pixel = Shader::parse(&bytecode, ShaderStage::Pixel).unwrap();
        let pipeline = Pipeline::link(&vertex, &pixel).unwrap();
        assert_eq!(pipeline.reads_coverage(), reads);
        assert_eq!(pipeline.writes_coverage(), writes);
        let module = naga::front::wgsl::parse_str(pipeline.source()).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::MULTISAMPLED_SHADING,
        )
        .validate(&module)
        .unwrap();
    }
}

#[test]
fn executes_pixel_shader_with_raw_inputs_and_outputs_in_compute() {
    let raw_pixel = Shader::parse(&fixtures::mrt_depth_pixel_shader(), ShaderStage::Pixel).unwrap();
    let mut source = raw_pixel.software_fragment_source().unwrap();
    assert!(source.contains("out.colors[0] = o0"));
    assert!(source.contains("out.colors[2] = o2"));
    assert!(source.contains("out.depth = bitcast<f32>(o_depth.x)"));
    source.push_str(
        r#"
        @group(1) @binding(0) var<storage, read_write> results: array<vec4<u32>>;
        @compute @workgroup_size(1) fn probe() {
            var values: array<vec4<u32>, 32>;
            let result = dx_software_fragment(values, 0.75, 0xffffffffu);
            if result.survives {
                results[0] = result.colors[2];
                results[1].x = bitcast<u32>(result.depth);
            }
        }
        "#,
    );
    let module = naga::front::wgsl::parse_str(&source).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();
}

#[test]
fn links_matching_triangle_patch_programs_and_raster_outputs() {
    use ringdx::shaders::dxbc::{DomainShader, HullShader};

    let (hull, domain) = fixtures::triangle_tessellation_shaders(2.0);
    let hull = HullShader::parse(&hull).unwrap();
    let domain = DomainShader::parse(&domain).unwrap();
    hull.link_domain(&domain).unwrap();
    let unrelated = DomainShader::parse(fxc::DOMAIN).unwrap();
    assert!(hull.link_domain(&unrelated).is_err());
    assert_eq!(hull.register_counts(), [2, 2, 4]);
    assert_eq!(domain.control_read_masks(), [15, 15]);
    let pixel = Shader::parse(&fixtures::pixel_shader(), ShaderStage::Pixel).unwrap();
    let raster = Pipeline::link_captured_outputs(domain.outputs(), Some(&pixel)).unwrap();
    for source in [hull.source(), domain.source(), raster.source()] {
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
fn links_sparse_partial_color_targets_and_fragment_depth() {
    let vertex = Shader::parse(&fixtures::vertex_shader(), ShaderStage::Vertex).unwrap();
    let code = fixtures::mrt_depth_pixel_shader();
    let pixel = Shader::parse(&code, ShaderStage::Pixel).unwrap();
    let pipeline = Pipeline::link(&vertex, &pixel).unwrap();
    assert_eq!(pipeline.pixel_target_mask(), 0b0000_0101);
    assert_eq!(
        pipeline.pixel_target_write_masks(),
        [15, 0, 3, 0, 0, 0, 0, 0]
    );
    assert!(pipeline.writes_depth());
    let source = pipeline.source();
    assert!(source.contains("@location(0) color0"));
    assert!(!source.contains("@location(1) color1"));
    assert!(source.contains("@location(2) color2"));
    assert!(source.contains("@builtin(frag_depth) depth: f32"));
    assert!(source.contains("o_depth.x ="));
    let no_pixel = Pipeline::link_without_pixel(&vertex).unwrap();
    assert_eq!(no_pixel.pixel_target_mask(), 0);
    assert!(!no_pixel.writes_depth());
    for pipeline in [&pipeline, &no_pixel] {
        let module = naga::front::wgsl::parse_str(pipeline.source()).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap();
    }
}

#[test]
fn links_fxc_level_nine_texture_sample_with_live_bindings() {
    let vertex = Shader::parse(level9::VERTEX_9_1, ShaderStage::Vertex).unwrap();
    let pixel = Shader::parse(level9::TEXTURE_9_1, ShaderStage::Pixel).unwrap();
    let pipeline = Pipeline::link(&vertex, &pixel).unwrap();
    assert_eq!(pipeline.varying_count(), 2);
    assert!(!pipeline.uses_texture_load());
    assert_eq!(
        pipeline.sample_pairs(),
        [SamplePair {
            stage: ShaderStage::Pixel.into(),
            texture_slot: 0,
            sampler_slot: 0,
            comparison: false,
            gather: false,
            filters: true,
        }]
    );
    let [texture] = pipeline.textures() else {
        panic!("expected a single texture");
    };
    let [sampler] = pipeline.samplers() else {
        panic!("expected a single sampler");
    };
    assert_eq!(
        (texture.stage, texture.slot, texture.binding()),
        (ResourceStage::Pixel, 0, 0)
    );
    assert_eq!(
        (sampler.stage, sampler.slot, sampler.binding()),
        (ResourceStage::Pixel, 0, 128)
    );
    let module = naga::front::wgsl::parse_str(pipeline.source()).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();
    assert!(
        pipeline
            .source()
            .contains("textureSample(dx_tex0, dx_samp128,")
    );
}

#[test]
fn rejects_sampling_undeclared_texture_or_sampler() {
    let bytes = level9::TEXTURE_9_1;
    let sample = bytes
        .windows(4)
        .position(|word| word == 0x0900_0045u32.to_le_bytes())
        .unwrap();
    for word in [sample + 24, sample + 32] {
        let mut damaged = bytes.to_vec();
        damaged[word..word + 4].copy_from_slice(&1u32.to_le_bytes());
        assert_eq!(
            Shader::parse(&damaged, ShaderStage::Pixel)
                .unwrap_err()
                .fault,
            ShaderFault::Invalid,
        );
    }
}

#[test]
fn samples_cube_and_volume_with_three_coordinates_and_result_swizzle() {
    use ringdx::shaders::dxbc::TextureDimension;

    let vertex = Shader::parse(&fixtures::vertex_shader(), ShaderStage::Vertex).unwrap();
    for (token, dimension, binding_type) in [
        (5, TextureDimension::D3, "texture_3d<f32>"),
        (6, TextureDimension::Cube, "texture_cube<f32>"),
    ] {
        let bytes = fixtures::sample_pixel_shader(token);
        let pixel = Shader::parse(&bytes, ShaderStage::Pixel).unwrap();
        let pipeline = Pipeline::link(&vertex, &pixel).unwrap();
        assert_eq!(pipeline.textures()[0].dimension, dimension);
        assert!(pipeline.source().contains(binding_type));
        assert!(!pipeline.source().contains("dx_texture_components("));
        assert!(
            pipeline
                .source()
                .contains("dx_load_alpha: array<vec4<u32>, 176>")
        );
        assert!(pipeline.source().lines().any(|line| {
            line.contains("bitcast<vec4<u32>>(")
                && line.contains(".xyz)")
                && line.contains(").zyxw")
        }));
        let module = naga::front::wgsl::parse_str(pipeline.source()).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap();
    }
}

#[test]
fn samples_logical_resource_arrays_with_rounded_clamped_layers() {
    use ringdx::shaders::dxbc::TextureDimension;

    let vertex = Shader::parse(&fixtures::vertex_shader(), ShaderStage::Vertex).unwrap();
    for (token, dimension, ty, layer) in [
        (2, TextureDimension::D1, "texture_2d", None),
        (7, TextureDimension::D1Array, "texture_2d_array", Some('y')),
        (8, TextureDimension::D2Array, "texture_2d_array", Some('z')),
        (
            10,
            TextureDimension::CubeArray,
            "texture_cube_array",
            Some('w'),
        ),
    ] {
        let pixel =
            Shader::parse(&fixtures::sample_pixel_shader(token), ShaderStage::Pixel).unwrap();
        let pipeline = Pipeline::link(&vertex, &pixel).unwrap();
        assert_eq!(pipeline.textures()[0].dimension, dimension);
        let source = pipeline.source();
        assert!(source.contains(&format!("var dx_tex4: {ty}<f32>;")));
        if let Some(layer) = layer {
            assert!(source.contains("fn dx_sample_layer4(value: f32) -> i32"));
            assert!(source.contains(&format!(".{layer})")));
        }
        if matches!(dimension, TextureDimension::D1 | TextureDimension::D1Array) {
            assert!(source.contains(".x, 0.5)"));
        }
        let module = naga::front::wgsl::parse_str(source).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::CUBE_ARRAY_TEXTURES,
        )
        .validate(&module)
        .unwrap();
    }
}

#[test]
fn links_original_fxc_sample_with_resource_opcode_extensions() {
    let vertex = Shader::parse(
        &fixtures::texture_coordinate_vertex_shader(),
        ShaderStage::Vertex,
    )
    .unwrap();
    let pixel = Shader::parse(fxc::SAMPLE, ShaderStage::Pixel).unwrap();
    let pipeline = Pipeline::link(&vertex, &pixel).unwrap();
    assert_eq!(pipeline.textures()[0].slot, 3);
    assert_eq!(pipeline.samplers()[0].slot, 5);
    assert_eq!(pipeline.constant_buffers()[0].registers, 3);
    let source = pipeline.source();
    assert!(source.contains("textureSample(dx_tex3, dx_samp133,"));
    let module = naga::front::wgsl::parse_str(source).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();
}

#[test]
fn vertex_shader_samples_with_an_explicit_level_or_gradients() {
    let pixel = Shader::parse(&fixtures::pixel_shader(), ShaderStage::Pixel).unwrap();
    for (gradient, builtin) in [(false, "textureSampleLevel"), (true, "textureSampleGrad")] {
        let vertex = Shader::parse(
            &fixtures::explicit_texture_vertex_shader(gradient),
            ShaderStage::Vertex,
        )
        .unwrap();
        let pipeline = Pipeline::link(&vertex, &pixel).unwrap();
        assert_eq!(pipeline.varying_count(), 1);
        assert_eq!(pipeline.textures()[0].stage, ResourceStage::Vertex);
        assert_eq!(pipeline.samplers()[0].stage, ResourceStage::Vertex);
        let source = pipeline.source();
        assert!(source.contains(&format!("{builtin}(dx_tex148, dx_samp274,")));
        assert!(source.contains("i32(textureNumLayers(dx_tex148)) - 1"));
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
fn loads_logical_array_layers_and_individual_msaa_samples() {
    use ringdx::shaders::dxbc::TextureDimension;

    let vertex = Shader::parse(&fixtures::vertex_shader(), ShaderStage::Vertex).unwrap();
    for (bytes, dimension, expected, checks) in [
        (
            fixtures::array_texture_load_shader(7),
            TextureDimension::D1Array,
            0,
            [
                "address.y >= textureNumLayers(tex)",
                "vec2<i32>(i32(address.x), 0), i32(address.y), i32(address.w)",
            ],
        ),
        (
            fixtures::array_texture_load_shader(8),
            TextureDimension::D2Array,
            0,
            [
                "address.z >= textureNumLayers(tex)",
                "vec2<i32>(address.xy), i32(address.z), i32(address.w)",
            ],
        ),
        (
            fixtures::multisample_texture_load_shader(4, 2),
            TextureDimension::D2Ms,
            4,
            [
                "sample >= textureNumSamples(tex)",
                "vec2<i32>(address.xy), i32(sample)",
            ],
        ),
        (
            fixtures::multisample_texture_load_shader(2, 1),
            TextureDimension::D2Ms,
            2,
            [
                "sample >= textureNumLayers(tex)",
                "vec2<i32>(address.xy), i32(sample), 0",
            ],
        ),
        (
            fixtures::multisample_texture_load_shader(8, 7),
            TextureDimension::D2Ms,
            8,
            [
                "sample >= textureNumLayers(tex)",
                "vec2<i32>(address.xy), i32(sample), 0",
            ],
        ),
        (
            fixtures::multisample_texture_load_shader(0, 2),
            TextureDimension::D2Ms,
            0,
            [
                "sample >= textureNumSamples(tex)",
                "vec2<i32>(address.xy), i32(sample)",
            ],
        ),
    ] {
        let pixel = Shader::parse(&bytes, ShaderStage::Pixel).unwrap();
        let pipeline = Pipeline::link(&vertex, &pixel).unwrap();
        assert_eq!(pipeline.textures()[0].dimension, dimension);
        assert_eq!(pipeline.textures()[0].samples, expected);
        assert!(pipeline.uses_texture_load());
        assert!(pipeline.samplers().is_empty());
        let source = pipeline.source();
        assert!(checks.iter().all(|check| source.contains(check)));
        if dimension != TextureDimension::D2Ms {
            assert!(source.contains("vec4<u32>(4294967295u, 0u, 0u, 0u)"));
        }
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
fn loads_two_and_three_dimensional_textures_without_sampler_bindings() {
    let vertex = Shader::parse(&fixtures::load_vertex_shader(127), ShaderStage::Vertex).unwrap();
    for (dimension, lanes) in [(3, "xy"), (5, "xyz")] {
        let bytes = fixtures::load_pixel_shader(dimension, [0, 1, u32::MAX, 99]);
        let pixel = Shader::parse(&bytes, ShaderStage::Pixel).unwrap();
        let pipeline = Pipeline::link(&vertex, &pixel).unwrap();
        assert!(pipeline.uses_texture_load());
        assert!(pipeline.samplers().is_empty());
        assert!(pipeline.sample_pairs().is_empty());
        assert_eq!(pipeline.textures()[1].slot, 4);
        let source = pipeline.source();
        assert!(source.contains("address.w >= levels"));
        assert!(source.contains(&format!(
            "address.{lanes} >= textureDimensions(tex, address.w)"
        )));
        assert!(
            source.contains("@group(2) @binding(288) var<uniform> dx_load_alpha: array<vec4<u32>,")
        );
        assert!(source.contains("dx_load_alpha[0].w >> 31u"));
        assert!(source.contains("dx_load_alpha[1].x >> 4u"));
        assert!(source.contains("0x00000063u)"));
        assert!(source.contains(".zyxw"));
        assert!(source.contains("vec4<f32>(0, 0, 0, fallback_alpha)"));
        let module = naga::front::wgsl::parse_str(source).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap();
    }
    let cube = fixtures::load_pixel_shader(6, [0; 4]);
    assert_eq!(
        Shader::parse(&cube, ShaderStage::Pixel).unwrap_err().fault,
        ShaderFault::Invalid
    );
}

#[test]
fn typed_texture_load_preserves_integer_lanes_and_fallback_alpha() {
    use ringdx::shaders::dxbc::TextureComponent;

    let vertex = Shader::parse(&fixtures::vertex_shader(), ShaderStage::Vertex).unwrap();
    for (word, component, scalar) in [
        (0x3333u32, TextureComponent::Sint, "i32"),
        (0x4444u32, TextureComponent::Uint, "u32"),
    ] {
        let set_type = |mut bytes: Vec<u8>| {
            let decl = bytes
                .windows(4)
                .position(|word| word == 0x0400_1858u32.to_le_bytes())
                .unwrap();
            bytes[decl + 12..decl + 16].copy_from_slice(&word.to_le_bytes());
            bytes
        };
        let pixel = Shader::parse(
            &set_type(fixtures::load_pixel_shader(3, [0; 4])),
            ShaderStage::Pixel,
        )
        .unwrap();
        let pipeline = Pipeline::link(&vertex, &pixel).unwrap();
        assert_eq!(pipeline.textures()[0].component, component);
        let source = pipeline.source();
        assert!(source.contains(&format!("var dx_tex4: texture_2d<{scalar}>;")));
        assert!(source.contains(&format!("{scalar}(((dx_load_alpha[1].x >> 4u) & 1u))")));
        let module = naga::front::wgsl::parse_str(source).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap();
        let sample = set_type(fixtures::sample_pixel_shader(3));
        assert!(Shader::parse(&sample, ShaderStage::Pixel).is_err());
    }
}

#[test]
fn biased_samples_read_the_explicit_bias_and_reflect_the_same_pair() {
    let vertex = Shader::parse(&fixtures::vertex_shader(), ShaderStage::Vertex).unwrap();
    let pixel = Shader::parse(&fixtures::sample_bias_pixel_shader(), ShaderStage::Pixel).unwrap();
    let pipeline = Pipeline::link(&vertex, &pixel).unwrap();
    assert_eq!(
        pipeline.sample_pairs(),
        [SamplePair {
            stage: ShaderStage::Pixel.into(),
            texture_slot: 4,
            sampler_slot: 2,
            comparison: false,
            gather: false,
            filters: true,
        }]
    );
    let source = pipeline.source();
    assert!(source.contains("textureSampleBias(dx_tex4, dx_samp130"));
    assert!(source.contains("0x3f800000u).xxxx).x"));
    let module = naga::front::wgsl::parse_str(source).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();
}

#[test]
fn reflects_comparison_sampler_in_both_sampling_forms() {
    let vertex = Shader::parse(&fixtures::vertex_shader(), ShaderStage::Vertex).unwrap();
    for bytes in [
        fixtures::comparison_pixel_shader(3, [0.5; 4], 0.5, false),
        fixtures::comparison_pixel_shader(3, [0.5; 4], 0.5, true),
        fixtures::comparison_pixel_shader(6, [1.0; 4], 0.5, false),
        fixtures::comparison_pixel_shader(10, [1.0; 4], 0.5, true),
        fixtures::mixed_comparison_cube_pixel_shader(),
    ] {
        let shader = Shader::parse(&bytes, ShaderStage::Pixel).unwrap();
        let pipeline = Pipeline::link(&vertex, &shader).unwrap();
        assert!(pipeline.samplers()[0].comparison);
        assert!(pipeline.sample_pairs()[0].comparison);
        let source = pipeline.source();
        assert!(!source.contains("var dx_samp130"));
        let source = source
            .replace("/* Direct3D sampler addressing source", "")
            .replace("Direct3D sampler addressing source */", "");
        let module = naga::front::wgsl::parse_str(&source).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap();
    }
}

#[test]
fn texture_gathers_reflect_raw_color_and_compare_taps_without_native_filtering() {
    let vertex = Shader::parse(&fixtures::vertex_shader(), ShaderStage::Vertex).unwrap();
    for (dim, channel, reference, offset, integer) in [
        (3, 1, None, None, false),
        (8, 0, None, Some([-2, 1]), true),
        (3, 0, Some(0.5), Some([1, 0]), false),
        (6, 0, Some(0.5), None, false),
        (10, 0, None, None, true),
    ] {
        let bytes =
            fixtures::gather_pixel_shader(dim, [0.5; 4], channel, reference, offset, integer);
        let shader = Shader::parse(&bytes, ShaderStage::Pixel).unwrap();
        let pipeline = Pipeline::link(&vertex, &shader).unwrap();
        let binding = pipeline.sample_pairs()[0];
        assert!(binding.gather);
        assert!(!binding.filters);
        assert_eq!(binding.comparison, reference.is_some());
        let source = pipeline
            .source()
            .replace("/* Direct3D sampler addressing source", "")
            .replace("Direct3D sampler addressing source */", "");
        let module = naga::front::wgsl::parse_str(&source).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap();
    }
}

#[test]
fn branches_sample_direct_inputs_with_derivatives_taken_outside_control_flow() {
    let vertex = Shader::parse(&fixtures::vertex_shader(), ShaderStage::Vertex).unwrap();
    let bytes = fixtures::conditional_sample_pixel_shader(false);
    let shader = Shader::parse(&bytes, ShaderStage::Pixel).unwrap();
    let pipeline = Pipeline::link(&vertex, &shader).unwrap();
    let source = pipeline.source();
    let gradient = source.find("dpdx(").unwrap();
    let branch = source.find("if v1.xxxx.x != 0u").unwrap();
    let sample = source[branch..].find("dx_sample_").unwrap();
    assert!(gradient < branch && sample > 0);
    assert!(source[..branch].contains("textureSampleGrad("));
    assert!(!source.contains("textureSample("));
    let module = naga::front::wgsl::parse_str(source).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();
    let bytes = fixtures::conditional_sample_pixel_shader(true);
    let shader = Shader::parse(&bytes, ShaderStage::Pixel).unwrap();
    let pipeline = Pipeline::link(&vertex, &shader).unwrap();
    let source = pipeline.source();
    let branch = source.find("if v1.xxxx.x != 0u").unwrap();
    let sample = source[branch..].find("dx_sample_").unwrap();
    assert!(sample > 0);
    assert!(source[..branch].contains("textureSample("));
    assert!(source.starts_with("diagnostic(off, derivative_uniformity);\n"));
    assert!(!source.contains("@diagnostic("));
    let module = naga::front::wgsl::parse_str(source).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();
}

#[test]
fn compares_float_lanes_and_selects_raw_register_bits() {
    let vertex = Shader::parse(&fixtures::vertex_shader(), ShaderStage::Vertex).unwrap();
    let pixel = Shader::parse(&fixtures::conditional_pixel_shader(), ShaderStage::Pixel).unwrap();
    let pipeline = Pipeline::link(&vertex, &pixel).unwrap();
    let module = naga::front::wgsl::parse_str(pipeline.source()).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();
    let wgsl = pipeline.source();
    assert!(wgsl.contains("dx_less(vec4<u32>(0x7fc00000u, 0x80000000u, 0x80000001u, 0xbf000000u)"));
    assert!(wgsl.contains("r0 != vec4<u32>(0u)"));
}

#[test]
fn sincos_captures_aliased_source_and_accepts_null_destination() {
    let vertex = Shader::parse(&fixtures::vertex_shader(), ShaderStage::Vertex).unwrap();
    for keep_sine in [true, false] {
        let bytes = fixtures::sincos_pixel_shader(keep_sine);
        let pixel = Shader::parse(&bytes, ShaderStage::Pixel).unwrap();
        let pipeline = Pipeline::link(&vertex, &pixel).unwrap();
        let source = pipeline.source();
        assert!(source.contains("let angle1 = dx_float(r0.xxxx);"));
        assert_eq!(source.contains("(sin(angle1))"), keep_sine);
        assert!(source.contains("(cos(angle1))"));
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
fn validates_if_else_writes_and_pixel_discard() {
    let vertex = Shader::parse(&fixtures::vertex_shader(), ShaderStage::Vertex).unwrap();
    let bytes = fixtures::branching_pixel_shader();
    let shader = Shader::parse(&bytes, ShaderStage::Pixel).unwrap();
    let pipeline = Pipeline::link(&vertex, &shader).unwrap();
    let module = naga::front::wgsl::parse_str(pipeline.source()).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();
    assert!(pipeline.source().contains("if v1.xxxx.x != 0u"));
    assert!(
        pipeline
            .source()
            .contains("if v1.wwww.x == 0u { discard; }")
    );

    let mut damaged = bytes;
    let else_token = 0x0100_0012u32.to_le_bytes();
    let offset = damaged
        .windows(4)
        .position(|word| word == else_token)
        .unwrap();
    damaged[offset..offset + 4].copy_from_slice(&0x0100_003au32.to_le_bytes());
    let error = Shader::parse(&damaged, ShaderStage::Pixel).unwrap_err();
    assert_eq!(error.fault, ShaderFault::Invalid);
    assert_eq!(error.reason, "DXBC source is unavailable or unwritten");
}

#[test]
fn links_original_fxc_level_nine_shaders() {
    use ringdx::shaders::dxbc::DownlevelProfile;

    let vertex = Shader::parse(level9::VERTEX_9_1, ShaderStage::Vertex).unwrap();
    assert_eq!(vertex.version(), (4, 0));
    assert_eq!(vertex.downlevel_profile(), Some(DownlevelProfile::Level9_1));
    for (bytecode, profile) in [
        (level9::COLOR_9_1, DownlevelProfile::Level9_1),
        (level9::COLOR_9_3, DownlevelProfile::Level9_3),
    ] {
        let pixel = Shader::parse(bytecode, ShaderStage::Pixel).unwrap();
        assert_eq!(pixel.downlevel_profile(), Some(profile));
        let pipeline = Pipeline::link(&vertex, &pixel).unwrap();
        assert_eq!(pipeline.varying_count(), 1);
        assert_eq!(pipeline.constant_buffers()[0].registers, 8);
        let module = naga::front::wgsl::parse_str(pipeline.source()).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap();
    }
    let shader = Shader::parse(&fixtures::vertex_shader(), ShaderStage::Vertex).unwrap();
    assert_eq!(shader.downlevel_profile(), None);
}

#[test]
fn rejects_malformed_aon9_parts_before_profile_admission() {
    let bytes = level9::COLOR_9_1;
    let start = bytes.windows(4).position(|word| word == b"Aon9").unwrap() + 8;
    let code =
        start + u32::from_le_bytes(bytes[start + 12..start + 16].try_into().unwrap()) as usize;
    for (offset, replacement) in [
        (start, 4u32),
        (start + 12, u32::MAX),
        (start + 12, 16),
        (start + 4, 0xfffe_0200),
        (start + 16, 0xfffc_0001),
        (start + 28, 0x0020_0001),
        (code, 0xfffe_0200),
        (code + 4, 0x0f00_001f),
        (code + 28, 0),
    ] {
        let mut damaged = bytes.to_vec();
        damaged[offset..offset + 4].copy_from_slice(&replacement.to_le_bytes());
        assert_eq!(
            Shader::parse(&damaged, ShaderStage::Pixel)
                .unwrap_err()
                .fault,
            ShaderFault::Invalid,
            "word at offset {offset}",
        );
    }
    let mut damaged = bytes.to_vec();
    let shdr = damaged.windows(4).position(|word| word == b"SHDR").unwrap() + 8;
    damaged[shdr] = 0x41;
    assert_eq!(
        Shader::parse(&damaged, ShaderStage::Pixel)
            .unwrap_err()
            .fault,
        ShaderFault::Invalid,
    );
}

#[test]
fn aon9_cannot_enable_a_downlevel_fragment_position_read() {
    let mut shader = fixtures::pixel_shader();
    let shdr = shader.windows(4).position(|word| word == b"SHEX").unwrap() + 8;
    shader[shdr] = 0x40;
    let mul = shader
        .windows(4)
        .position(|word| word == 0x0a00_0038u32.to_le_bytes())
        .unwrap();
    shader[mul + 16..mul + 20].copy_from_slice(&0u32.to_le_bytes());
    assert!(Shader::parse(&shader, ShaderStage::Pixel).is_ok());

    // Attach a real Aon9 chunk to a standard SM4 shader that reads the position.
    let oracle = level9::COLOR_9_1;
    let aon9 = oracle.windows(4).position(|word| word == b"Aon9").unwrap();
    let length = u32::from_le_bytes(oracle[aon9 + 4..aon9 + 8].try_into().unwrap()) as usize;
    let bytes = &oracle[aon9..aon9 + 8 + length];
    let count = u32::from_le_bytes(shader[28..32].try_into().unwrap()) as usize;
    let table_end = 32 + count * 4;
    for at in (32..table_end).step_by(4) {
        let offset = u32::from_le_bytes(shader[at..at + 4].try_into().unwrap()) + 4;
        shader[at..at + 4].copy_from_slice(&offset.to_le_bytes());
    }
    let new_part = shader.len() as u32 + 4;
    shader.splice(table_end..table_end, new_part.to_le_bytes());
    shader.extend_from_slice(bytes);
    let size = shader.len() as u32;
    shader[24..28].copy_from_slice(&size.to_le_bytes());
    shader[28..32].copy_from_slice(&((count + 1) as u32).to_le_bytes());
    let error = Shader::parse(&shader, ShaderStage::Pixel).unwrap_err();
    assert_eq!(error.reason, "unsupported DXBC downlevel inputs");
}

#[test]
fn reflects_live_interstage_locations_without_counting_builtins() {
    let (vertex, pixel) = fixtures::varying_shaders(17);
    let vertex = Shader::parse(&vertex, ShaderStage::Vertex).unwrap();
    let pixel = Shader::parse(&pixel, ShaderStage::Pixel).unwrap();
    let pipeline = Pipeline::link(&vertex, &pixel).unwrap();
    assert_eq!(pipeline.varying_count(), 17);
    assert!(pipeline.source().contains("@builtin(position)"));
    assert!(pipeline.source().contains("@location(16) a16"));
    assert!(!pipeline.source().contains("@location(17)"));
}

#[test]
fn extrema_are_lowered_as_bit_operations_before_fragment_output() {
    let vertex = Shader::parse(&fixtures::vertex_shader(), ShaderStage::Vertex).unwrap();
    let pixel = Shader::parse(&fixtures::extrema_pixel_shader(), ShaderStage::Pixel).unwrap();
    let pipeline = Pipeline::link(&vertex, &pixel).unwrap();
    assert!(pipeline.source().contains("dx_extremum("));
    let module = naga::front::wgsl::parse_str(pipeline.source()).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();
}

#[test]
fn applies_offsets_only_to_accessed_vertex_and_instance_ids() {
    let vertex = Shader::parse(&fixtures::id_vertex_shader(), ShaderStage::Vertex).unwrap();
    let pixel = Shader::parse(&fixtures::flat_pixel_shader(), ShaderStage::Pixel).unwrap();
    let pipeline = Pipeline::link(&vertex, &pixel).unwrap();
    assert!(pipeline.uses_vertex_id() && pipeline.uses_instance_id());
    let source = pipeline.source();
    assert!(source.contains("@group(1) @binding(0) var<uniform> dx_draw_offsets"));
    assert!(source.contains("a1 - dx_draw_offsets.x"));
    assert!(source.contains("a2 - dx_draw_offsets.y"));
    let module = naga::front::wgsl::parse_str(source).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();

    let basic = Shader::parse(&fixtures::vertex_shader(), ShaderStage::Vertex).unwrap();
    let pipeline = Pipeline::link(&basic, &pixel).unwrap();
    assert!(!pipeline.uses_vertex_id() && !pipeline.uses_instance_id());
    assert!(!pipeline.source().contains("dx_draw_offsets"));
}

#[test]
fn geometry_vertex_capture_preserves_the_builtin_input_lanes() {
    let vertex = Shader::parse(
        &fixtures::id_vertex_shader_in_lanes([2, 3]),
        ShaderStage::Vertex,
    )
    .unwrap();
    let pixel = Shader::parse(&fixtures::flat_pixel_shader(), ShaderStage::Pixel).unwrap();
    let pipeline = Pipeline::link(&vertex, &pixel).unwrap();
    let linked = pipeline.source();
    assert!(linked.contains("dx_run_vertex(a0,a1 - dx_draw_offsets.x,a2 - dx_draw_offsets.y)"));
    assert!(
        linked.contains(
            "dx_run_vertex(a0,dx_ia_index(a1, dx_ia_index_bounds),a2 - dx_draw_offsets.y)"
        )
    );
    assert!(linked.contains("v1.z = bitcast<u32>(a1);"));
    assert!(linked.contains("v2.w = bitcast<u32>(a2);"));

    let capture = vertex.vertex_capture().unwrap();
    let source = capture.program.source();
    assert!(source.contains("v1.z = bitcast<u32>(system.x);"));
    assert!(source.contains("v2.w = bitcast<u32>(system.y);"));
    let module = naga::front::wgsl::parse_str(source).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();
}

#[test]
fn links_same_slot_constant_buffers_as_distinct_uniforms() {
    let vertex = Shader::parse(&fixtures::constant_vertex_shader(), ShaderStage::Vertex).unwrap();
    let pixel = Shader::parse(&fixtures::constant_pixel_shader(), ShaderStage::Pixel).unwrap();
    let pipeline = Pipeline::link(&vertex, &pixel).unwrap();
    assert_eq!(
        pipeline.constant_buffers(),
        &[
            ConstantBuffer {
                stage: ShaderStage::Vertex,
                slot: 1,
                registers: 1
            },
            ConstantBuffer {
                stage: ShaderStage::Pixel,
                slot: 1,
                registers: 1
            },
        ]
    );
    let module = naga::front::wgsl::parse_str(pipeline.source()).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();
    let bindings = module
        .global_variables
        .iter()
        .filter_map(|(_, global)| {
            global
                .binding
                .as_ref()
                .map(|binding| (binding.group, binding.binding))
        })
        .collect::<Vec<_>>();
    assert_eq!(bindings, [(0, 1), (0, 15)]);
}

#[test]
fn rejects_a_constant_read_outside_the_declared_register_file() {
    let mut pixel = fixtures::constant_pixel_shader();
    let reference = [0x0020_8e46_u32, 1, 0]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect::<Vec<_>>();
    let offset = pixel
        .windows(reference.len())
        .position(|window| window == reference)
        .unwrap();
    pixel[offset + 8..offset + 12].copy_from_slice(&1u32.to_le_bytes());
    let error = Shader::parse(&pixel, ShaderStage::Pixel).unwrap_err();
    assert_eq!(error.fault, ShaderFault::Invalid);
    assert_eq!(error.reason, "DXBC source is unavailable or unwritten");
}

#[test]
fn links_shader_models_four_and_five_and_validates_generated_wgsl() {
    let vertex = Shader::parse(&fixtures::vertex_shader(), ShaderStage::Vertex).unwrap();
    let pixel = Shader::parse(&fixtures::pixel_shader(), ShaderStage::Pixel).unwrap();
    assert_eq!(vertex.version(), (4, 0));
    assert_eq!(pixel.version(), (5, 0));
    assert_eq!(vertex.inputs().len(), 2);
    let position = &vertex.inputs()[0];
    assert_eq!(position.semantic, "POSITION");
    assert_eq!(position.component_type, ComponentType::Float);
    assert_eq!(position.system_value, SystemValue::Arbitrary);
    assert_eq!(position.location, 0);
    assert_eq!(position.mask, 15);
    assert_eq!(pixel.inputs()[0].system_value, SystemValue::Position);

    let pipeline = Pipeline::link(&vertex, &pixel).unwrap();
    let module = naga::front::wgsl::parse_str(pipeline.source()).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();
    assert_eq!(module.entry_points[0].name, "vertex_main");
    assert_eq!(module.entry_points[1].name, "pixel_main");
    assert!(pipeline.source().contains("0x3f000000u"));
}

#[test]
fn every_truncated_container_is_rejected() {
    let mut bytecode = fixtures::vertex_shader();
    while !bytecode.is_empty() {
        bytecode.pop();
        assert!(Shader::parse(&bytecode, ShaderStage::Vertex).is_err());
    }
}

#[test]
fn rejects_shader_model_five_opcode_in_four_profile() {
    for version in [0x40, 0x41] {
        let bytecode = fixtures::reciprocal_pixel_shader(version);
        let result = Shader::parse(&bytecode, ShaderStage::Pixel);
        assert_eq!(result.unwrap_err().fault, ShaderFault::Invalid);
    }
    let bytecode = fixtures::reciprocal_pixel_shader(0x50);
    assert!(Shader::parse(&bytecode, ShaderStage::Pixel).is_ok());
}

#[test]
fn lowers_pixel_derivative_opcodes_at_the_correct_shader_model() {
    let vertex = Shader::parse(&fixtures::vertex_shader(), ShaderStage::Vertex).unwrap();
    for (version, x, y, functions) in [
        (0x40, 11, 12, ["dpdx", "dpdy"]),
        (0x50, 122, 124, ["dpdxCoarse", "dpdyCoarse"]),
        (0x50, 123, 125, ["dpdxFine", "dpdyFine"]),
    ] {
        let bytecode = fixtures::derivative_pixel_shader(version, x, y);
        let pixel = Shader::parse(&bytecode, ShaderStage::Pixel).unwrap();
        let pipeline = Pipeline::link(&vertex, &pixel).unwrap();
        for name in functions {
            assert!(pipeline.source().contains(&format!("{name}(dx_float(")));
        }
        let module = naga::front::wgsl::parse_str(pipeline.source()).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap();
    }
    let bytecode = fixtures::derivative_pixel_shader(0x41, 123, 125);
    assert_eq!(
        Shader::parse(&bytecode, ShaderStage::Pixel)
            .unwrap_err()
            .fault,
        ShaderFault::Invalid
    );
}

#[test]
fn grouped_dxbc_switch_cases_reconverge_before_derivatives() {
    let vertex = Shader::parse(&fixtures::vertex_shader(), ShaderStage::Vertex).unwrap();
    let bytecode = fixtures::switch_derivative_pixel_shader();
    let pixel = Shader::parse(&bytecode, ShaderStage::Pixel).unwrap();
    let pipeline = Pipeline::link(&vertex, &pixel).unwrap();
    for source in [
        pipeline.source(),
        &pixel.software_fragment_source().unwrap(),
    ] {
        assert!(source.contains("case 2u, default:"));
        let module = naga::front::wgsl::parse_str(source).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap();
    }
    let mut duplicate = bytecode;
    let labels = duplicate
        .windows(4)
        .position(|bytes| bytes == 0x0300_0006u32.to_le_bytes())
        .unwrap();
    duplicate[labels + 8..labels + 12].copy_from_slice(&1u32.to_le_bytes());
    let error = Shader::parse(&duplicate, ShaderStage::Pixel).unwrap_err();
    assert_eq!(error.fault, ShaderFault::Invalid);
}

#[test]
fn returns_from_nested_dxbc_control_flow_keep_pixel_outputs() {
    let vertex = Shader::parse(&fixtures::vertex_shader(), ShaderStage::Vertex).unwrap();
    let pixel = Shader::parse(&fixtures::early_return_pixel_shader(), ShaderStage::Pixel).unwrap();
    let pipeline = Pipeline::link(&vertex, &pixel).unwrap();
    assert_eq!(pipeline.pixel_target_write_masks()[0], 15);
    for source in [
        pipeline.source(),
        &pixel.software_fragment_source().unwrap(),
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
fn flushes_arithmetic_denormals_at_both_register_edges() {
    let vertex = Shader::parse(&fixtures::vertex_shader(), ShaderStage::Vertex).unwrap();
    let pixel = Shader::parse(&fixtures::denorm_pixel_shader(), ShaderStage::Pixel).unwrap();
    let pipeline = Pipeline::link(&vertex, &pixel).unwrap();
    assert!(
        pipeline
            .source()
            .contains("dx_flush_denorm(bitcast<vec4<u32>>(dx_float(")
    );
    assert!(pipeline.source().contains("r0.yyyy | vec4<u32>"));
    let module = naga::front::wgsl::parse_str(pipeline.source()).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();
}

#[test]
fn bounds_semantic_scan_before_allocating_its_name() {
    let valid = "A".repeat(1024);
    let valid_shader = fixtures::vertex_shader_with_input_name(&valid);
    let parsed = Shader::parse(&valid_shader, ShaderStage::Vertex).unwrap();
    assert_eq!(parsed.inputs()[0].semantic, valid);

    let excessive = fixtures::vertex_shader_with_input_name(&"A".repeat(1025));
    let error = Shader::parse(&excessive, ShaderStage::Vertex).unwrap_err();
    assert_eq!(error.fault, ShaderFault::Unsupported);
}

#[test]
fn overlapping_chunks_reject_without_reading_the_program() {
    let mut bytecode = fixtures::vertex_shader();
    let input_offset = bytecode[32..36].to_vec();
    bytecode[36..40].copy_from_slice(&input_offset);
    let error = Shader::parse(&bytecode, ShaderStage::Vertex).unwrap_err();
    assert_eq!(error.fault, ShaderFault::Invalid);
}

#[test]
fn rejects_stage_and_signature_mismatches() {
    assert_eq!(
        Shader::parse(&fixtures::vertex_shader(), ShaderStage::Pixel)
            .unwrap_err()
            .fault,
        ShaderFault::Invalid
    );
    let vertex = Shader::parse(&fixtures::vertex_shader(), ShaderStage::Vertex).unwrap();
    let mut blob = fixtures::pixel_shader();
    let color = blob
        .windows(6)
        .position(|bytes| bytes == b"COLOR\0")
        .unwrap();
    blob[color..color + 5].copy_from_slice(b"OTHER");
    let pixel = Shader::parse(&blob, ShaderStage::Pixel).unwrap();
    assert_eq!(
        Pipeline::link(&vertex, &pixel).unwrap_err().fault,
        ShaderFault::Invalid
    );
}

#[test]
fn integer_texture_probe_links_signed_and_unsigned_comparisons() {
    let vertex = Shader::parse(&fixtures::vertex_shader(), ShaderStage::Vertex).unwrap();
    for signed in [false, true] {
        let pixel = Shader::parse(
            &fixtures::check_integer_texture_shader(signed, [0xffff_fffe, 0, 0, 1]),
            ShaderStage::Pixel,
        )
        .unwrap();
        let pipeline = Pipeline::link(&vertex, &pixel).unwrap();
        let module = naga::front::wgsl::parse_str(pipeline.source()).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap();
    }
}

#[test]
fn structured_uav_counters_reflect_order_and_lower_scalar_wrap() {
    use ringdx::shaders::dxbc::{ComputeShader, CounterMode, CounterUse};

    for (preserve, consume, mode) in [
        (false, false, CounterMode::Append),
        (false, true, CounterMode::Append),
        (true, false, CounterMode::Counter),
        (true, true, CounterMode::Counter),
    ] {
        let shader =
            ComputeShader::parse(&fixtures::compute_counter_shader(preserve, consume)).unwrap();
        assert_eq!(
            shader.counters(),
            &[CounterUse {
                slot: 0,
                mode,
                increment: Some(!consume)
            }]
        );
        assert!(shader.source().contains("@binding(151)"));
        assert!(shader.source().contains(if consume {
            "cs_decrement(0u)"
        } else {
            "cs_increment(0u)"
        }));
        let module = naga::front::wgsl::parse_str(shader.source()).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap();
    }
}

#[test]
fn links_all_fourteen_graphics_constant_slots_per_stage() {
    let (vertex, pixel) = fixtures::full_graphics_constants();
    let vertex = Shader::parse(&vertex, ShaderStage::Vertex).unwrap();
    let pixel = Shader::parse(&pixel, ShaderStage::Pixel).unwrap();
    let pipeline = Pipeline::link(&vertex, &pixel).unwrap();
    assert_eq!(pipeline.constant_buffers().len(), 28);
}

#[test]
fn compute_reads_sampled_textures_with_compute_stage_bindings() {
    use ringdx::shaders::dxbc::{ComputeShader, ResourceStage};
    for sample in [false, true] {
        let shader = ComputeShader::parse(&fixtures::compute_texture_shader(sample)).unwrap();
        assert_eq!(shader.textures().len(), 1);
        assert_eq!(shader.textures()[0].stage, ResourceStage::Compute);
        assert_eq!(shader.textures()[0].binding(), 4);
        assert_eq!(shader.uses_texture_load(), !sample);
        assert_eq!(shader.samplers().len(), usize::from(sample));
        if sample {
            assert_eq!(shader.samplers()[0].stage, ResourceStage::Compute);
            assert_eq!(shader.samplers()[0].binding(), 130);
            assert!(shader.source().contains("textureSampleLevel"));
        }
        let module = naga::front::wgsl::parse_str(shader.source()).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap();
    }
}

#[test]
fn compute_reflects_a_typed_texture_uav_and_validates_full_stores() {
    use ringdx::shaders::dxbc::{ComputeShader, TextureComponent, TextureDimension};
    for (token, component) in [
        (0x5555, TextureComponent::Float),
        (0x4444, TextureComponent::Uint),
        (0x3333, TextureComponent::Sint),
    ] {
        let shader =
            ComputeShader::parse(&fixtures::compute_typed_uav_shader(token, 15, true)).unwrap();
        let [binding] = shader.storage_textures() else {
            panic!("expected one typed UAV");
        };
        assert_eq!(binding.slot, 3);
        assert_eq!(binding.dimension, TextureDimension::D2);
        assert_eq!(binding.component, component);
        assert!(binding.read && binding.write && !binding.atomic());
        let module = naga::front::wgsl::parse_str(shader.source()).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap();
        assert!(ComputeShader::parse(&fixtures::compute_typed_uav_shader(token, 1, true)).is_err());
    }
}

#[test]
fn typed_texture_atomics_distinguish_integer_formats_and_keep_null_bindings_valid() {
    use ringdx::shaders::dxbc::{ComputeShader, TextureComponent, TextureDimension};
    for (token, component) in [
        (0x4444, TextureComponent::Uint),
        (0x3333, TextureComponent::Sint),
    ] {
        let shader = ComputeShader::parse(&fixtures::compute_typed_texture_atomics(token)).unwrap();
        let [use_] = shader.storage_textures() else {
            panic!("expected one typed atomic resource");
        };
        assert_eq!(use_.dimension, TextureDimension::D2Array);
        assert_eq!(use_.component, component);
        assert!(use_.read && use_.write && use_.atomic());
        let module = naga::front::wgsl::parse_str(shader.source()).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap();
    }
    assert!(ComputeShader::parse(&fixtures::compute_typed_texture_atomics(0x5555)).is_err());
}

#[test]
fn pixel_uav_code_links_raw_load_store_and_atomic_on_fragment_resources() {
    use ringdx::shaders::dxbc::{StorageAccess, StorageKind};
    let vertex = Shader::parse(
        &fixtures::position_only_vertex_shader(),
        ShaderStage::Vertex,
    )
    .unwrap();
    let pixel = Shader::parse(&fixtures::pixel_raw_uav_shader(), ShaderStage::Pixel).unwrap();
    let linked = Pipeline::link(&vertex, &pixel).unwrap();
    assert_eq!(linked.pixel_unordered_access().len(), 1);
    let binding = linked.pixel_unordered_access()[0];
    assert_eq!(
        (binding.slot, binding.kind, binding.access),
        (1, StorageKind::Raw, StorageAccess::ReadWrite)
    );
    assert!(linked.source().contains("atomicLoad"));
    assert!(linked.source().contains("atomicStore"));
    let module = naga::front::wgsl::parse_str(linked.source()).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();
}

#[test]
fn preserves_pixel_early_depth_stencil_declaration() {
    let vertex = Shader::parse(
        &fixtures::position_only_vertex_shader(),
        ShaderStage::Vertex,
    )
    .unwrap();
    let pixel = Shader::parse(
        &fixtures::early_depth_pixel_uav_shader(),
        ShaderStage::Pixel,
    )
    .unwrap();
    let linked = Pipeline::link(&vertex, &pixel).unwrap();
    assert!(linked.forces_early_depth_stencil());
    assert!(linked.writes_depth());
    let program = pixel.software_fragment_source().unwrap();
    naga::front::wgsl::parse_str(&program).unwrap();
}

#[test]
fn links_pixel_append_and_consume_with_one_counter_binding() {
    let vertex = Shader::parse(
        &fixtures::position_only_vertex_shader(),
        ShaderStage::Vertex,
    )
    .unwrap();
    for consume in [false, true] {
        let pixel = Shader::parse(
            &fixtures::pixel_buffer_counter_shader(consume),
            ShaderStage::Pixel,
        )
        .unwrap();
        let linked = Pipeline::link(&vertex, &pixel).unwrap();
        assert_eq!(linked.pixel_uav_counter_mask(), 1 << 1);
        assert!(linked.source().contains(if consume {
            "cs_decrement(1u)"
        } else {
            "cs_increment(1u)"
        }));
        let module = naga::front::wgsl::parse_str(linked.source()).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap();
    }
}

#[test]
fn reflects_pixel_typed_texture_access_and_atomic_mode() {
    let vertex = Shader::parse(
        &fixtures::position_only_vertex_shader(),
        ShaderStage::Vertex,
    )
    .unwrap();
    for array in [false, true] {
        let pixel = Shader::parse(
            &fixtures::pixel_typed_texture_uav_shader(array),
            ShaderStage::Pixel,
        )
        .unwrap();
        let linked = Pipeline::link(&vertex, &pixel).unwrap();
        let [storage] = linked.pixel_storage_textures() else {
            panic!("one typed texture UAV");
        };
        assert_eq!(storage.slot, 3);
        assert!(storage.read && storage.write);
        assert_eq!(storage.atomic(), array);
        naga::front::wgsl::parse_str(linked.source()).unwrap();
    }
}

#[test]
fn typed_buffer_reads_and_writes_share_storage_with_buffer_atomics() {
    use ringdx::shaders::dxbc::ComputeShader;

    let compute = ComputeShader::parse(&fixtures::compute_typed_buffer_shader()).unwrap();
    assert_eq!(compute.storage_buffers().len(), 2);
    let vertex = Shader::parse(
        &fixtures::position_only_vertex_shader(),
        ShaderStage::Vertex,
    )
    .unwrap();
    let pixel = Shader::parse(
        &fixtures::pixel_typed_buffer_atomic_shader(),
        ShaderStage::Pixel,
    )
    .unwrap();
    let pipeline = Pipeline::link(&vertex, &pixel).unwrap();
    assert_eq!(pipeline.pixel_unordered_access().len(), 1);
    for source in [compute.source(), pipeline.source()] {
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
fn raster_buffer_t0_does_not_alias_the_other_stage_or_vertex_capture() {
    for (vs, ps) in [
        fixtures::typed_buffer_raster_shaders(),
        fixtures::raw_structured_raster_shaders(),
    ] {
        let vs = Shader::parse(&vs, ShaderStage::Vertex).unwrap();
        let ps = Shader::parse(&ps, ShaderStage::Pixel).unwrap();
        let pipeline = Pipeline::link(&vs, &ps).unwrap();
        let capture = vs.vertex_capture().unwrap();
        assert_eq!(capture.program.storage_buffers()[0].slot, 1);
        assert_eq!(capture.program.storage_buffers()[2].slot, 0);
        for source in [pipeline.source(), capture.program.source()] {
            let module = naga::front::wgsl::parse_str(source).unwrap();
            naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::empty(),
            )
            .validate(&module)
            .unwrap();
        }
    }
}

#[test]
fn buffer_info_keeps_query_only_views_live_and_validates_extensions() {
    use ringdx::shaders::dxbc::ComputeShader;

    let mut bytes = fixtures::compute_buffer_dimensions_shader();
    let source = ComputeShader::parse(&bytes).unwrap();
    assert_eq!(
        source
            .storage_buffers()
            .iter()
            .map(|buffer| buffer.slot)
            .collect::<Vec<_>>(),
        [2, 3, 4, 0],
    );
    let module = naga::front::wgsl::parse_str(source.source()).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();

    let opcode = 0x8600_0079u32.to_le_bytes();
    let extension = bytes.windows(4).position(|word| word == opcode).unwrap() + 4;
    bytes[extension..extension + 4].copy_from_slice(&(2 | (12u32 << 6)).to_le_bytes());
    assert_eq!(
        ComputeShader::parse(&bytes).unwrap_err().reason,
        "DXBC buffer query shape"
    );
}

#[test]
fn resolves_dx11_class_tables_and_interface_object_offsets() {
    use ringdx::shaders::dxbc::{
        ClassBinding, ClassOffsets, read_class_linkage, specialize_class_linkage,
    };

    let bytes = fixtures::class_linked_pixel_shader();
    let reflection = read_class_linkage(&bytes).unwrap().unwrap();
    let mut bindings = reflection.default_bindings().unwrap();
    assert_eq!(bindings.len(), 2);
    assert!(specialize_class_linkage(&bytes, &bindings[..1]).is_err());
    bindings[0].offsets.constant_vector = 1;
    bindings[1] = ClassBinding {
        type_id: 1,
        offsets: ClassOffsets::default(),
    };
    let specialized = specialize_class_linkage(&bytes, &bindings).unwrap();
    assert!(read_class_linkage(&specialized).unwrap().is_none());
    let vertex = Shader::parse(&fixtures::vertex_shader(), ShaderStage::Vertex).unwrap();
    let pixel = Shader::parse(&specialized, ShaderStage::Pixel).unwrap();
    let pipeline = Pipeline::link(&vertex, &pixel).unwrap();
    let module = naga::front::wgsl::parse_str(pipeline.source()).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();

    bindings[1].type_id = 2;
    assert!(specialize_class_linkage(&bytes, &bindings).is_err());
    bindings[1].type_id = 1;
    bindings[1].offsets.constant_vector = 4096;
    assert!(specialize_class_linkage(&bytes, &bindings).is_err());
}

#[test]
fn preserves_ordinary_calls_in_class_specialization() {
    use ringdx::shaders::dxbc::{read_class_linkage, specialize_class_linkage};
    let original = fixtures::class_linked_ordinary_subroutine_shader();
    let linkage = read_class_linkage(&original).unwrap().unwrap();
    let specialized =
        specialize_class_linkage(&original, &linkage.default_bindings().unwrap()).unwrap();
    let vertex = Shader::parse(&fixtures::vertex_shader(), ShaderStage::Vertex).unwrap();
    let pixel = Shader::parse(&specialized, ShaderStage::Pixel).unwrap();
    let linked = Pipeline::link(&vertex, &pixel).unwrap();
    let module = naga::front::wgsl::parse_str(linked.source()).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();
}

#[test]
fn reads_actual_fxc_class_resource_offsets() {
    use ringdx::shaders::dxbc::{
        ClassBinding, ClassOffsets, read_class_linkage, specialize_class_linkage,
    };

    let bytes = fxc::INTERFACE_ARRAY;
    let reflection = read_class_linkage(bytes).unwrap().unwrap();
    let mut bindings = reflection.default_bindings().unwrap();
    for binding in &mut bindings {
        binding.offsets = ClassOffsets {
            constant_buffer: 2,
            constant_vector: 0,
            texture: 4,
            sampler: 2,
        };
    }
    bindings[0] = ClassBinding {
        type_id: 1,
        offsets: ClassOffsets {
            constant_buffer: 1,
            constant_vector: 1,
            texture: 5,
            sampler: 6,
        },
    };
    let specialized = specialize_class_linkage(bytes, &bindings).unwrap();
    let pixel = Shader::parse(&specialized, ShaderStage::Pixel).unwrap();
    let vertex = Shader::parse(&fixtures::vertex_shader(), ShaderStage::Vertex).unwrap();
    let pipeline = Pipeline::link(&vertex, &pixel).unwrap();
    let textures: Vec<_> = pipeline
        .textures()
        .iter()
        .map(|texture| texture.slot)
        .collect();
    assert_eq!(textures, [4, 5]);
    let samplers: Vec<_> = pipeline
        .samplers()
        .iter()
        .map(|sampler| sampler.slot)
        .collect();
    assert_eq!(samplers, [2, 6]);
    let module = naga::front::wgsl::parse_str(pipeline.source()).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();
}

#[test]
fn class_return_exits_only_the_callee_across_nested_loop_and_switch() {
    use ringdx::shaders::dxbc::{read_class_linkage, specialize_class_linkage};

    let bytes = fixtures::class_linked_early_return_shader();
    let linkage = read_class_linkage(&bytes).unwrap().unwrap();
    let mut invalid = bytes.clone();
    let write = [0x0500_0036u32, 0x0010_0012, 0, 0x4001, 0x3f00_0000]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect::<Vec<_>>();
    let at = bytes
        .windows(write.len())
        .position(|packet| packet == write)
        .unwrap();
    invalid[at + 8..at + 12].copy_from_slice(&2u32.to_le_bytes());
    assert!(specialize_class_linkage(&invalid, &linkage.default_bindings().unwrap()).is_err());

    let specialized =
        specialize_class_linkage(&bytes, &linkage.default_bindings().unwrap()).unwrap();
    let pixel = Shader::parse(&specialized, ShaderStage::Pixel).unwrap();
    let vertex = Shader::parse(&fixtures::vertex_shader(), ShaderStage::Vertex).unwrap();
    let pipeline = Pipeline::link(&vertex, &pixel).unwrap();
    let module = naga::front::wgsl::parse_str(pipeline.source()).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();
}

#[test]
fn validation_class_bindings_choose_distinct_resource_types_and_skip_static_slots() {
    use ringdx::shaders::dxbc::{TextureDimension, read_class_linkage, specialize_class_linkage};

    let bytes = fixtures::class_linked_mixed_resource_shader();
    let linkage = read_class_linkage(&bytes).unwrap().unwrap();
    let lower = |bindings| {
        let specialized = specialize_class_linkage(&bytes, bindings)?;
        let pixel = Shader::parse(&specialized, ShaderStage::Pixel)?;
        let vertex = Shader::parse(&fixtures::vertex_shader(), ShaderStage::Vertex)?;
        Pipeline::link(&vertex, &pixel)
    };

    let mut explicit = linkage.default_bindings().unwrap();
    explicit[0].offsets.texture = 4;
    explicit[1].offsets.texture = 5;
    assert!(lower(&explicit).is_ok());

    let defaults = linkage.default_bindings().unwrap();
    let pipeline = lower(&defaults).unwrap();
    let textures: Vec<_> = pipeline
        .textures()
        .iter()
        .map(|binding| (binding.slot, binding.dimension))
        .collect();
    assert_eq!(
        textures,
        [(1, TextureDimension::D2), (2, TextureDimension::D3)]
    );
}

#[test]
fn linked_large_method_is_lowered_once_across_253_equivalent_slots() {
    use ringdx::shaders::dxbc::{read_class_linkage, specialize_class_linkage};

    let bytes = fixtures::class_linked_large_shared_method_shader();
    let linkage = read_class_linkage(&bytes).unwrap().unwrap();
    assert_eq!(linkage.interface_slot_count(), 253);
    let specialized =
        specialize_class_linkage(&bytes, &linkage.default_bindings().unwrap()).unwrap();
    assert!(specialized.len() < bytes.len());
    Shader::parse(&specialized, ShaderStage::Pixel).unwrap();
}

#[test]
fn resolves_interior_interface_pointers_and_this_reads_in_main() {
    use ringdx::shaders::dxbc::{ClassBinding, ClassOffsets, specialize_class_linkage};

    let bytes = fixtures::class_linked_interior_pointer_shader();
    let specialized = specialize_class_linkage(
        &bytes,
        &[
            ClassBinding {
                type_id: 0,
                offsets: ClassOffsets::default(),
            },
            ClassBinding {
                type_id: 1,
                offsets: ClassOffsets {
                    constant_vector: 1,
                    ..ClassOffsets::default()
                },
            },
        ],
    )
    .unwrap();
    let pixel = Shader::parse(&specialized, ShaderStage::Pixel).unwrap();
    let vertex = Shader::parse(&fixtures::vertex_shader(), ShaderStage::Vertex).unwrap();
    let pipeline = Pipeline::link(&vertex, &pixel).unwrap();
    assert!(pipeline.source().contains("0x3f400000u"));
    assert!(!pipeline.source().contains("0x3e800000u"));
    let module = naga::front::wgsl::parse_str(pipeline.source()).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();
}

#[test]
fn fxc_dynamic_immediate_constant_buffer_is_a_bounded_shader_literal() {
    let shader = Shader::parse(fxc::IMMEDIATE_CONSTANT_BUFFER, ShaderStage::Pixel).unwrap();
    let mut outputs = shader.inputs().to_vec();
    outputs.push(ringdx::shaders::dxbc::Input {
        semantic: "SV_Position".into(),
        semantic_index: 0,
        location: 5,
        component_type: ComponentType::Float,
        mask: 15,
        system_value: SystemValue::Position,
    });
    let pipeline = Pipeline::link_captured_outputs(&outputs, Some(&shader)).unwrap();
    let module = naga::front::wgsl::parse_str(pipeline.source()).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();
    assert!(pipeline.constant_buffers().is_empty());

    let mut malformed = fxc::IMMEDIATE_CONSTANT_BUFFER.to_vec();
    let token = 0x1835u32.to_le_bytes();
    let at = malformed.windows(4).position(|word| word == token).unwrap();
    malformed[at + 4..at + 8].copy_from_slice(&17u32.to_le_bytes());
    assert!(Shader::parse(&malformed, ShaderStage::Pixel).is_err());
}

#[test]
fn runtime_this_and_guest_immediate_buffer_keep_separate_bounds() {
    use ringdx::shaders::dxbc::{read_class_linkage, specialize_class_linkage};

    let bytes = fixtures::class_runtime_offset_shader(4096);
    let linkage = read_class_linkage(&bytes).unwrap().unwrap();
    let mut bindings = linkage.default_bindings().unwrap();
    bindings[1].offsets.constant_vector = 1;
    let specialized = specialize_class_linkage(&bytes, &bindings).unwrap();
    let pixel = Shader::parse(&specialized, ShaderStage::Pixel).unwrap();
    let vertex = Shader::parse(&fixtures::vertex_shader(), ShaderStage::Vertex).unwrap();
    let pipeline = Pipeline::link(&vertex, &pixel).unwrap();
    let module = naga::front::wgsl::parse_str(pipeline.source()).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();
}

#[test]
fn supports_uniform_relative_constant_buffer_slots_and_vectors() {
    let bytes = fixtures::uniform_cb_slot_pixel_shader();
    let pixel = Shader::parse(&bytes, ShaderStage::Pixel).unwrap();
    let vertex = Shader::parse(&fixtures::vertex_shader(), ShaderStage::Vertex).unwrap();
    let pipeline = Pipeline::link(&vertex, &pixel).unwrap();
    let slots: Vec<_> = pipeline
        .constant_buffers()
        .iter()
        .map(|cb| cb.slot)
        .collect();
    assert_eq!(slots, [0, 3, 5]);
    let module = naga::front::wgsl::parse_str(pipeline.source()).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();
}

#[test]
fn class_array_sampling_and_typed_loads_reflect_only_the_declared_members() {
    use ringdx::shaders::dxbc::{
        TextureComponent, TextureDimension, read_class_linkage, specialize_class_linkage,
    };

    for (dimension, expected, integer) in [
        (3, TextureDimension::D2, false),
        (5, TextureDimension::D3, false),
        (3, TextureDimension::D2, true),
    ] {
        let bytes = fixtures::class_runtime_texture_array_shader(dimension, integer);
        let linkage = read_class_linkage(&bytes).unwrap().unwrap();
        let mut bindings = linkage.default_bindings().unwrap();
        bindings[0].offsets.texture = 4;
        bindings[0].offsets.sampler = 2;
        let specialized = specialize_class_linkage(&bytes, &bindings).unwrap();
        let pixel = Shader::parse(&specialized, ShaderStage::Pixel).unwrap();
        let vertex = Shader::parse(&fixtures::vertex_shader(), ShaderStage::Vertex).unwrap();
        let pipeline = Pipeline::link(&vertex, &pixel).unwrap();
        let component = if integer {
            TextureComponent::Uint
        } else {
            TextureComponent::Float
        };
        let textures: Vec<_> = pipeline
            .textures()
            .iter()
            .map(|texture| (texture.slot, texture.dimension, texture.component))
            .collect();
        assert_eq!(
            textures,
            [(4, expected, component), (5, expected, component)]
        );
        let samplers: Vec<_> = pipeline.samplers().iter().map(|s| s.slot).collect();
        assert_eq!(samplers, if integer { &[][..] } else { &[2, 3][..] });
        let module = naga::front::wgsl::parse_str(pipeline.source()).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap();
    }
}

#[test]
fn declares_only_shape_compatible_uniform_texture_and_sampler_slots() {
    use ringdx::shaders::dxbc::TextureDimension;

    let vertex = Shader::parse(&fixtures::vertex_shader(), ShaderStage::Vertex).unwrap();
    for (dimension, expected) in [
        (3, TextureDimension::D2),
        (5, TextureDimension::D3),
        (8, TextureDimension::D2Array),
    ] {
        let bytes = fixtures::uniform_texture_sampler_slots_shader(dimension);
        let pixel = Shader::parse(&bytes, ShaderStage::Pixel).unwrap();
        let pipeline = Pipeline::link(&vertex, &pixel).unwrap();
        let textures: Vec<_> = pipeline
            .textures()
            .iter()
            .map(|texture| (texture.slot, texture.dimension))
            .collect();
        assert_eq!(textures, [(4, expected), (7, expected)]);
        let samplers: Vec<_> = pipeline
            .samplers()
            .iter()
            .map(|sampler| sampler.slot)
            .collect();
        assert_eq!(samplers, [2, 6]);
        let module = naga::front::wgsl::parse_str(pipeline.source()).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap();
    }

    let bytes = fixtures::uniform_raw_buffer_slots_shader();
    let pixel = Shader::parse(&bytes, ShaderStage::Pixel).unwrap();
    let pipeline = Pipeline::link(&vertex, &pixel).unwrap();
    let module = naga::front::wgsl::parse_str(pipeline.source()).unwrap();
    let storage = module
        .global_variables
        .iter()
        .filter(|(_, variable)| matches!(variable.space, naga::AddressSpace::Storage { .. }))
        .count();
    assert_eq!(storage, 2);
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();
}

#[test]
fn class_linkage_keeps_explicitly_declared_uniform_resources() {
    use ringdx::shaders::dxbc::{read_class_linkage, specialize_class_linkage};

    let bytes = fixtures::uniform_slots_with_class_shader(3);
    let linkage = read_class_linkage(&bytes).unwrap().unwrap();
    let bindings = linkage.default_bindings().unwrap();
    let specialized = specialize_class_linkage(&bytes, &bindings).unwrap();
    let pixel = Shader::parse(&specialized, ShaderStage::Pixel).unwrap();
    let vertex = Shader::parse(&fixtures::vertex_shader(), ShaderStage::Vertex).unwrap();
    let pipeline = Pipeline::link(&vertex, &pixel).unwrap();
    assert_eq!(pipeline.textures().len(), 2);
    assert_eq!(pipeline.samplers().len(), 2);
    assert_eq!(pipeline.constant_buffers().len(), 3);
    let module = naga::front::wgsl::parse_str(pipeline.source()).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();
}

#[test]
fn shader_reflects_dynamic_constant_slots_of_linked_classes() {
    use ringdx::shaders::dxbc::{read_class_linkage, specialize_class_linkage};

    let bytes = fixtures::class_runtime_cb_slot_shader();
    let linkage = read_class_linkage(&bytes).unwrap().unwrap();
    let mut bindings = linkage.default_bindings().unwrap();
    bindings[0].offsets.constant_buffer = 3;
    bindings[0].offsets.constant_vector = 2;
    bindings[1].offsets.constant_buffer = 5;
    bindings[1].offsets.constant_vector = 4;
    let specialized = specialize_class_linkage(&bytes, &bindings).unwrap();
    let pixel = Shader::parse(&specialized, ShaderStage::Pixel).unwrap();
    let vertex = Shader::parse(&fixtures::vertex_shader(), ShaderStage::Vertex).unwrap();
    let pipeline = Pipeline::link(&vertex, &pixel).unwrap();
    let mut slots: Vec<_> = pipeline
        .constant_buffers()
        .iter()
        .map(|cb| (cb.slot, cb.registers))
        .collect();
    slots.sort_unstable();
    assert_eq!(slots, [(0, 1), (3, 4), (5, 6)]);
    let module = naga::front::wgsl::parse_str(pipeline.source()).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();
}

#[test]
fn lod_query_accepts_sm41_or_later_and_uses_sampler_state_without_a_native_sampler() {
    assert!(Shader::parse(&fixtures::lod_pixel_shader(0x40, 3), ShaderStage::Pixel).is_err());
    let vertex = Shader::parse(&fixtures::vertex_shader(), ShaderStage::Vertex).unwrap();
    for dimension in [2, 3, 5, 6, 7, 8, 10] {
        let bytes = fixtures::lod_pixel_shader(0x41, dimension);
        let pixel = Shader::parse(&bytes, ShaderStage::Pixel).unwrap();
        let pipeline = Pipeline::link(&vertex, &pixel).unwrap();
        assert_eq!(pipeline.textures()[0].slot, 4);
        assert_eq!(pipeline.samplers()[0].slot, 2);
        assert!(!pipeline.sample_pairs()[0].filters);
        let source = pipeline
            .source()
            .replace("/* Direct3D sampler addressing source", "")
            .replace("Direct3D sampler addressing source */", "");
        let module = naga::front::wgsl::parse_str(&source).unwrap();
        assert!(module.global_variables.iter().all(|(_, var)| {
            !matches!(module.types[var.ty].inner, naga::TypeInner::Sampler { .. })
        }));
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::CUBE_ARRAY_TEXTURES,
        )
        .validate(&module)
        .unwrap();
    }
}

#[test]
fn component_mapping_requires_four_valid_selectors_and_the_initialization_bit() {
    use ringdx::graphics::modern::ComponentMapping;
    assert_eq!(
        ComponentMapping::new(0x1688),
        Some(ComponentMapping::default())
    );
    assert_eq!(ComponentMapping::new(0x1000).unwrap().bits(), 0x1000);
    for invalid in [0, 0x688, 0x1006, 0x1000 | 7 << 9, 0x3688, 0x1_1688] {
        assert!(ComponentMapping::new(invalid).is_none());
    }
}
