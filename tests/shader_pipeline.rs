use ringdx::shaders::{PipelineShader, ShaderModule, ShaderVersionPolicy::*, VertexLayout};
fn module(tokens: &[u32]) -> ShaderModule {
    ShaderModule::parse(
        D3d9,
        &tokens
            .iter()
            .flat_map(|x| x.to_le_bytes())
            .collect::<Vec<_>>(),
    )
    .unwrap()
}
fn validate(shader: &PipelineShader) {
    validate_source(shader.source())
}
fn validate_source(source: &str) {
    let ir = naga::front::wgsl::parse_str(source)
        .unwrap_or_else(|e| panic!("{}", e.emit_to_string(source)));
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&ir)
    .unwrap_or_else(|e| panic!("{}", e.emit_to_string(source)));
}
#[test]
fn sampled_atlas_uploads_validate_for_each_numeric_type() {
    for component in ["f32", "i32", "u32"] {
        validate_source(
            &include_str!("../src/webgpu/modern/textures/atlas_upload.wgsl")
                .replace("SCALAR", component),
        );
    }
}

#[test]
fn partial_precision_keeps_the_pixel_shader_arithmetic_path_at_f32() {
    // At this exponent, 1 + 2^-12 becomes exactly 1 in binary16.
    // RingDX uses the full-precision option for _pp operations. An early
    // narrowing at the MOV would turn the final white pixel black.
    let x = 1. + 1. / 4096.;
    assert_eq!((x - 1.) * 4096., 1.);
    assert_eq!(half::f16::from_f32(x).to_f32(), 1.);
    let layout = VertexLayout::from_fvf(D3d9, 0x104).unwrap();
    for profile in [0xffff0200, 0xffff0300] {
        let assemble = |modifier: u32| {
            let mut code = vec![profile];
            for (index, value) in [x, 1., 4096.].into_iter().enumerate() {
                code.extend([0x05000051, 0xa00f0000 | index as u32]);
                code.extend([value.to_bits(); 4]);
            }
            // mov[_pp] r0,c0 / sub r0,r0,c1 / mul r0,r0,c2 / mov oC0,r0
            code.extend([
                0x02000001,
                0x800f0000 | modifier,
                0xa0e40000,
                0x03000003,
                0x800f0000,
                0x80e40000,
                0xa0e40001,
                0x03000005,
                0x800f0000,
                0x80e40000,
                0xa0e40002,
                0x02000001,
                0x800f0800,
                0x80e40000,
                0xffff,
            ]);
            PipelineShader::assemble(None, Some(&module(&code)), &layout).unwrap()
        };
        let full = assemble(0);
        let partial = assemble(0x00200000);
        validate(&partial);
        assert_eq!(partial.source(), full.source());
        assert!(!partial.source().contains("quantizeToF16"));
    }
    // _pp is invalid in 1.x pixel shaders and on a vertex MOV.
    for rejected in [
        &[0xffff0101, 1, 0x802f0000, 0xa0e40000, 0xffff][..],
        &[0xfffe0200, 0x02000001, 0xc02f0000, 0xa0e40000, 0xffff],
    ] {
        let code: Vec<_> = rejected
            .iter()
            .copied()
            .flat_map(u32::to_le_bytes)
            .collect();
        let error = ShaderModule::parse(D3d9, &code).unwrap_err();
        assert_eq!(error.reason, "invalid executable destination modifier");
    }
}

#[test]
fn links_sampled_pixel_input_and_sparse_output_against_positiont() {
    let layout = VertexLayout::from_fvf(D3d9, 0x0104).unwrap();
    // ps_3_0: dcl_texcoord0 v0; dcl_2d s4; texld r3,v0,s4; mov oC2,r3
    let ps = module(&[
        0xffff0300, 0x0200001f, 0x80000005, 0x900f0000, 0x0200001f, 0x90000000, 0xa00f0804,
        0x03000042, 0x800f0003, 0x90e40000, 0xa0e40804, 0x02000001, 0x800f0802, 0x80e40003, 0xffff,
    ]);
    let shader = PipelineShader::assemble(None, Some(&ps), &layout).unwrap();
    validate(&shader);
    validate_source(&shader.polygon_source(true).unwrap());
    assert_eq!(shader.color_output_mask(), 4);
    assert!(shader.coverage_source(2).is_err());
    validate_source(&shader.coverage_source(0).unwrap());
    assert_eq!(shader.textures()[0].register, 4);
}
#[test]
fn implicit_cube_and_volume_samples_avoid_three_component_gradient_overloads() {
    let layout = VertexLayout::from_fvf(D3d9, 0x10104).unwrap();
    for (kind, operation) in [(3, "textureSampleBias("), (4, "textureSampleLevel(")] {
        // ps_2_0: dcl t0; dcl_cube/volume s0; texld r0,t0,s0; mov oC0,r0
        let ps = module(&[
            0xffff0200,
            0x0200001f,
            0x80000000,
            0xb00f0000,
            0x0200001f,
            0x80000000 | (kind << 27),
            0xa00f0800,
            0x03000042,
            0x800f0000,
            0xb0e40000,
            0xa0e40800,
            0x02000001,
            0x800f0800,
            0x80e40000,
            0xffff,
        ]);
        let shader = PipelineShader::assemble(None, Some(&ps), &layout).unwrap();
        validate(&shader);
        assert!(shader.source().contains(operation));
        assert!(!shader.source().contains("textureSampleGrad("));
    }
}

#[test]
fn mixed_shader_models_link_and_validate_vertex_register_remapping() {
    let layout = VertexLayout::from_fvf(D3d9, 0x42).unwrap();
    let vs = module(&[
        0xfffe0300, 0x0200001f, 0x80000000, 0x900f0006, 0x0200001f, 0x8000000a, 0x900f0003,
        0x0200001f, 0x80000000, 0xe00f0002, 0x0200001f, 0x8000000a, 0xe00f0007, 0x02000001,
        0xe00f0002, 0x90e40006, 0x02000001, 0xe00f0007, 0x90e40003, 0xffff,
    ]);
    let ps = module(&[0xffff0102, 1, 0x800f0000, 0x90e40000, 0xffff]);
    let shader = PipelineShader::assemble(Some(&vs), Some(&ps), &layout).unwrap();
    validate(&shader);
    assert_eq!(shader.inputs().len(), 2);
    assert!(shader.textures().is_empty());
}

#[test]
fn process_vertices_matches_expected_typed_repeat_masks_and_negative_relative_address() {
    use ringdx::shaders::ShaderUniforms;
    // vs_2_0: mova a0.x,c0.x; mov r0,c1[a0.x]; rep i0;
    // add r0.xy,r0,v0; endrep; mov oPos,r0
    let vs = module(&[
        0xfffe0200, 0x0200001f, 0x80000000, 0x900f0000, 0x0200002e, 0xb0010000, 0xa0000000,
        0x03000001, 0x800f0000, 0xa0e42001, 0xb0000000, 0x01000026, 0xf0e40000, 0x03000002,
        0x80030000, 0x80e40000, 0x90e40000, 39, 0x02000001, 0xc00f0000, 0x80e40000, 0xffff,
    ]);
    let mut u = ShaderUniforms::default();
    u.float[0] = [-1., 9., 8., 7.];
    u.int[0][0] = 3;
    let mut v = [[0.; 4]; 16];
    v[0] = [0.25, -2., 111., 222.];
    let out = vs.execute_vertex(&v, &u, |_, _| unreachable!()).unwrap();
    assert_eq!(out.len(), 1);
    assert_eq!(
        (out[0].usage, out[0].lanes, out[0].value),
        (0, 15, [-0.25, 3., 8., 7.])
    );
    let shader =
        PipelineShader::assemble(Some(&vs), None, &VertexLayout::from_fvf(D3d9, 2).unwrap())
            .unwrap();
    validate(&shader);
}

#[test]
fn packed_vertex_output_preserves_sentinels_and_unwritten_lanes() {
    use ringdx::shaders::AttributeFormat::*;
    let mut bgra = [17, 33, 65, 129, 9];
    D3dColor
        .pack(&mut bgra, [1., 0., 0.75, 0.25], 0b1001)
        .unwrap();
    assert_eq!(bgra, [17, 33, 255, 64, 9]);
    let before = bgra;
    assert!(Float2.pack(&mut bgra, [0.; 4], 1).is_err());
    assert_eq!(bgra, before);
    let mut packed = [0xff; 4];
    Dec3N.pack(&mut packed, [0., -1., 0.5, 0.], 2).unwrap();
    let r = Dec3N.unpack(&packed).unwrap();
    assert_eq!(r[1], -1.);
    assert_eq!(u32::from_le_bytes(packed) & !(1023 << 10), !(1023 << 10));
}

#[test]
fn point_sprite_supplies_missing_texture_coordinates_to_pixel_stage() {
    let layout = VertexLayout::from_fvf(D3d9, 0x24).unwrap(); // XYZRHW | PSIZE, no UV stream
    let ps = module(&[
        0xffff0200, 0x0200001f, 0x80000000, 0xb00f0000, 0x02000001, 0x800f0800, 0xb0e40000, 0xffff,
    ]);
    assert!(PipelineShader::assemble(None, Some(&ps), &layout).is_err());
    let expanded = PipelineShader::assemble_with_points(None, Some(&ps), &layout, true).unwrap();
    assert!(expanded.point_expansion());
    validate(
        &PipelineShader::assemble_with_points(
            None,
            None,
            &VertexLayout::from_fvf(D3d9, 2).unwrap(),
            true,
        )
        .unwrap(),
    );
    validate(&expanded);
}
#[test]
fn conditional_forward_call_updates_the_callers_registers() {
    use ringdx::shaders::ShaderUniforms;
    // vs_2_0: mov r1,c2; callnz l3,b1; mov oPos,r1; ret; label l3; mul r1,r1,c3; ret
    let vs = module(&[
        0xfffe0200, 0x02000001, 0x800f0001, 0xa0e40002, 0x0200001a, 0xa0e41003, 0xe0e40801,
        0x02000001, 0xc00f0000, 0x80e40001, 28, 0x0100001e, 0xa0e41003, 0x03000005, 0x800f0001,
        0x80e40001, 0xa0e40003, 28, 0xffff,
    ]);
    let mut u = ShaderUniforms::default();
    u.float[2] = [1., 3., 5., 7.];
    u.float[3] = [2., 4., 6., 8.];
    let run = |u: &ShaderUniforms| {
        vs.execute_vertex(&[[0.; 4]; 16], u, |_, _| unreachable!())
            .unwrap()[0]
            .value
    };
    assert_eq!(run(&u), [1., 3., 5., 7.]);
    u.bool_[1][0] = 1;
    assert_eq!(run(&u), [2., 12., 30., 56.]);
    validate(
        &PipelineShader::assemble(Some(&vs), None, &VertexLayout::from_fvf(D3d9, 2).unwrap())
            .unwrap(),
    );
}
#[test]
fn shared_subroutines_use_the_execution_budget_of_the_taken_arm() {
    use ringdx::shaders::{ShaderFault, ShaderUniforms};
    // vs_3_0: accumulate c1 in r0 in a shared subroutine, then output r0.
    let program = |calls, additions, alternative| {
        let mut words = vec![
            0xfffe0300u32,
            0x0200001f,
            0x80000000,
            0xe00f0000,
            0x02000001,
            0x800f0000,
            0xa0e40000,
        ];
        if alternative != 0 {
            words.extend([0x01000028, 0xe0e40800]); // if b0
        }
        for _ in 0..calls {
            words.extend([0x01000019, 0xa0e41000]);
        }
        if alternative != 0 {
            words.push(42); // else
            for _ in 0..alternative {
                words.extend([0x01000019, 0xa0e41000]);
            }
            words.push(43);
        }
        words.extend([
            0x02000001, 0xe00f0000, 0x80e40000, 28, 0x0100001e, 0xa0e41000,
        ]);
        for _ in 0..additions {
            words.extend([0x03000002, 0x800f0000, 0x80e40000, 0xa0e40001]);
        }
        words.extend([28, 0xffff]);
        words
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>()
    };
    let vs = ShaderModule::parse(D3d9, &program(128, 80, 0)).unwrap();
    let mut uniforms = ShaderUniforms::default();
    uniforms.float[1] = [1.; 4];
    assert_eq!(
        vs.execute_vertex(&[[0.; 4]; 16], &uniforms, |_, _| unreachable!())
            .unwrap()[0]
            .value,
        [10240.; 4]
    );
    let layout = VertexLayout::from_fvf(D3d9, 2).unwrap();
    validate(&PipelineShader::assemble(Some(&vs), None, &layout).unwrap());
    let branched = ShaderModule::parse(D3d9, &program(320, 128, 256)).unwrap();
    for (condition, expected) in [(1, 40960.), (0, 32768.)] {
        uniforms.bool_[0][0] = condition;
        assert_eq!(
            branched
                .execute_vertex(&[[0.; 4]; 16], &uniforms, |_, _| unreachable!())
                .unwrap()[0]
                .value,
            [expected; 4]
        );
    }
    validate(&PipelineShader::assemble(Some(&branched), None, &layout).unwrap());
    let mut looped = program(1, 300, 0);
    // Insert rep i0 / endrep around the single call, keeping the output after it.
    looped.splice(9 * 4..9 * 4, 39u32.to_le_bytes());
    looped.splice(
        7 * 4..7 * 4,
        [0x01000026u32, 0xf0e40000]
            .into_iter()
            .flat_map(u32::to_le_bytes),
    );
    let looped = ShaderModule::parse(D3d9, &looped).unwrap();
    validate(&PipelineShader::assemble(Some(&looped), None, &layout).unwrap());
    for (count, expected) in [(200, 60000.), (255, 65100.)] {
        uniforms.int[0][0] = count;
        assert_eq!(
            looped
                .execute_vertex(&[[0.; 4]; 16], &uniforms, |_, _| unreachable!())
                .unwrap()[0]
                .value,
            [expected; 4]
        );
    }
    // Two separate groups of callnz share the same boolean. The second group
    // selects !b0: only one group runs, although the conservative maximum is 74k.
    let conditional = |second_condition| {
        let mut bytes = program(1, 256, 0);
        let before_return = bytes.len() - 8;
        bytes.splice(
            before_return..before_return,
            [0x02000001u32, 0xe00f0000, 0x80e40000]
                .into_iter()
                .flat_map(u32::to_le_bytes),
        );
        let mut calls = Vec::new();
        for (count, condition) in [(150, 0xe0e40800), (140, second_condition)] {
            for _ in 0..count {
                calls.extend(
                    [0x0200001au32, 0xa0e41000, condition]
                        .into_iter()
                        .flat_map(u32::to_le_bytes),
                );
            }
        }
        bytes.splice(7 * 4..9 * 4, calls);
        ShaderModule::parse(D3d9, &bytes).unwrap()
    };
    let correlated = conditional(0xede40800);
    validate(&PipelineShader::assemble(Some(&correlated), None, &layout).unwrap());
    for (condition, expected) in [(1, 38400.), (0, 35840.)] {
        uniforms.bool_[0][0] = condition;
        assert_eq!(
            correlated
                .execute_vertex(&[[0.; 4]; 16], &uniforms, |_, _| unreachable!())
                .unwrap()[0]
                .value,
            [expected; 4]
        );
    }
    // With both groups testing b0 instead, a false branch is still legal and a
    // true branch cannot run all 74,240 additions.
    let excessive = conditional(0xe0e40800);
    uniforms.bool_[0][0] = 1;
    let output = excessive
        .execute_vertex(&[[0.; 4]; 16], &uniforms, |_, _| unreachable!())
        .unwrap()[0]
        .value[0];
    assert!((64000.0..65536.0).contains(&output));

    let error = ShaderModule::parse(D3d9, &program(512, 128, 0)).unwrap_err();
    assert_eq!(error.fault, ShaderFault::Unsupported);
}

#[test]
fn shared_pixel_calls_keep_branch_outputs_depth_and_uniform_gradients() {
    use ringdx::shaders::ShaderUniforms;
    // Each arm executes a different subroutine 256 times. Both write depth and
    // read derivatives, but b0 selects exactly one of their two color targets.
    let mut words = vec![
        0xffff0300, 0x0200001f, 0x8000000a, 0x900f0000, 0x01000028, 0xe0e40800,
    ];
    for id in 0..2 {
        for _ in 0..256 {
            words.extend([0x01000019, 0xa0e41000 + id]);
        }
        words.push(if id == 0 { 42 } else { 43 });
    }
    words.push(28);
    for id in 0..2 {
        words.extend([
            0x0100001e,
            0xa0e41000 + id,
            0x0200005b,
            0x800f0000,
            0x90e40000,
        ]);
        for _ in 0..128 {
            words.extend([0x03000002, 0x800f0000, 0x80e40000, 0xa0e40000]);
        }
        words.extend([
            0x02000001,
            0x800f0800 + 2 * id,
            0x80e40000,
            0x02000001,
            0x90010800,
            0x80000000,
            28,
        ]);
    }
    words.push(0xffff);
    let ps = module(&words);
    let layout = VertexLayout::from_fvf(D3d9, 0x44).unwrap();
    let shader = PipelineShader::assemble(None, Some(&ps), &layout).unwrap();
    assert_eq!(shader.color_output_mask(), 5);
    assert!(shader.depth_output());
    let mut bank = ShaderUniforms::default();
    assert_eq!(shader.active_color_outputs(&bank), 4);
    bank.bool_[0][0] = 1;
    assert_eq!(shader.active_color_outputs(&bank), 1);
    validate(&shader);
    // Independent b0 and !b0 branches require runtime metering. Their WGSL
    // derivative calls remain in uniform flow, and exactly one MRT is selected.
    let mut correlated = words.clone();
    let alternative = correlated.iter().position(|w| *w == 42).unwrap();
    correlated.splice(alternative..=alternative, [43, 0x01000028, 0xede40800]);
    let main_return = correlated.iter().position(|w| *w == 28).unwrap();
    correlated.splice(
        main_return..main_return,
        [0x02000001, 0x90010800, 0xa0000000],
    );
    let pipeline = PipelineShader::assemble(None, Some(&module(&correlated)), &layout).unwrap();
    validate(&pipeline);
    assert_eq!(pipeline.active_color_outputs(&bank), 1);
    bank.bool_[0][0] = 0;
    assert_eq!(pipeline.active_color_outputs(&bank), 4);
    // The second arm now writes no depth, even though the first still does.
    let n = words.len();
    words.drain(n - 5..n - 2);
    assert!(
        ShaderModule::parse(
            D3d9,
            &words
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect::<Vec<_>>()
        )
        .is_err()
    );
}

#[test]
fn fixed_vertex_lighting_and_independent_texture_stages_form_a_valid_pipeline() {
    use ringdx::shaders::{FixedStage, SamplerDimension};
    let layout = VertexLayout::from_fvf(D3d9, 0x252).unwrap();
    let mut stages = [FixedStage::default(); 8];
    stages[0] = FixedStage {
        rgb: 4 | 2 << 8 | 1 << 16,
        alpha: 2 | 2 << 8,
        texture: Some(SamplerDimension::D2),
        ..Default::default()
    };
    stages[1] = FixedStage {
        rgb: 26 | 2 << 8 | 5 << 16 | 6 << 24,
        alpha: 3 | 1 << 16,
        coordinates: 3 << 16,
        transform: 3 | 256,
        texture: Some(SamplerDimension::Cube),
        ..Default::default()
    };
    let s = PipelineShader::assemble_with_state(None, None, &layout, None, &stages).unwrap();
    validate(&s);
    assert_eq!(
        s.textures()
            .iter()
            .map(|t| (t.register, t.dimension))
            .collect::<Vec<_>>(),
        [(0, SamplerDimension::D2), (1, SamplerDimension::Cube)]
    );
    stages[1].transform = 256 | 7;
    assert!(PipelineShader::assemble_with_state(None, None, &layout, None, &stages).is_err());
}

#[test]
fn dependent_matrix_reads_reflect_only_the_final_texture_and_keep_depth_separate() {
    use ringdx::shaders::{FixedStage, SamplerDimension};
    let layout = VertexLayout::from_fvf(D3d9, 0x404).unwrap();
    let mut state = [FixedStage::default(); 8];
    state[3].texture = Some(SamplerDimension::Cube);
    // tex t0; texm3x3pad t1,t0; texm3x3pad t2,t0; texm3x3spec t3,t0,c1; mov r0,t3
    let raw = [
        0xffff0103, 66, 0xb00f0000, 73, 0xb00f0001, 0xb0e40000, 73, 0xb00f0002, 0xb0e40000, 76,
        0xb00f0003, 0xb0e40000, 0xa0e40001, 1, 0x800f0000, 0xb0e40003, 0xffff,
    ];
    let source =
        PipelineShader::assemble_with_state(None, Some(&module(&raw)), &layout, None, &state)
            .unwrap();
    validate(&source);
    assert_eq!(
        source
            .textures()
            .iter()
            .map(|s| s.register)
            .collect::<Vec<_>>(),
        [0, 3]
    );
    assert_eq!(source.textures()[1].dimension, SamplerDimension::Cube);
    let mut bad = raw;
    bad[7] = 0xb00f0001;
    assert!(
        ShaderModule::parse(
            D3d9,
            &bad.into_iter()
                .flat_map(u32::to_le_bytes)
                .collect::<Vec<_>>()
        )
        .is_err()
    );
    // tex t0; texm3x2pad t1,t0; texm3x2depth t2,t0; mov r0,t0
    let depth = module(&[
        0xffff0103, 66, 0xb00f0000, 71, 0xb00f0001, 0xb0e40000, 84, 0xb00f0002, 0xb0e40000, 1,
        0x800f0000, 0xb0e40000, 0xffff,
    ]);
    let attached = PipelineShader::assemble(None, Some(&depth), &layout).unwrap();
    validate(&attached);
    assert!(attached.depth_output());
    // A detached shader can still write color, discard and contribute to queries.
    for ps in [
        depth,
        module(&[0xffff0300, 0x02000001, 0x90010800, 0xa0000000, 0xffff]),
    ] {
        let detached = PipelineShader::assemble_with_state(
            None,
            Some(&ps),
            &layout,
            ringdx::shaders::Rasterization {
                ignore_shader_depth: true,
                ..Default::default()
            },
            &[ringdx::shaders::FixedStage::default(); 8],
        )
        .unwrap();
        validate(&detached);
        validate_source(&detached.coverage_source(1).unwrap());
        assert!(!detached.depth_output());
    }
}
#[test]
fn loop_index_routes_two_distinct_inputs_to_declared_outputs() {
    use ringdx::shaders::ShaderUniforms;
    let vs = module(&[
        0xfffe0300, 0x0200001f, 0x80000000, 0x900f0000, 0x0200001f, 0x8000000a, 0x900f0001,
        0x0200001f, 0x80000000, 0xe00f0000, 0x0200001f, 0x80000005, 0xe00f0001, 0x0200001f,
        0x8000000a, 0xe00f0002, 0x02000001, 0xe00f0000, 0x90e40000, 0x0200001b, 0xf0e40800,
        0xf0e40000, 0x04000001, 0xe00f2001, 0xf0000800, 0x90e42000, 0xf0000800, 29, 0xffff,
    ]);
    let mut u = ShaderUniforms::default();
    u.int[0] = [2, 0, 1, 0];
    let mut v = [[0.; 4]; 16];
    v[0] = [1., 2., 3., 4.];
    v[1] = [0.25, 0.5, 0.75, 1.];
    let result = vs.execute_vertex(&v, &u, |_, _| unreachable!()).unwrap();
    assert_eq!(
        result
            .iter()
            .map(|r| (r.usage, r.value))
            .collect::<Vec<_>>(),
        [(0, v[0]), (5, v[0]), (10, v[1])]
    );
    validate(
        &PipelineShader::assemble(
            Some(&vs),
            None,
            &VertexLayout::from_fvf(D3d9, 0x42).unwrap(),
        )
        .unwrap(),
    );
}

#[test]
fn packed_shader_interpolators_preserve_masks_and_flat_color() {
    use ringdx::shaders::{FixedStage, Rasterization};
    // o1.xy = COLOR0, o1.zw = TEXCOORD0. The pixel shader remaps both to v2.
    let vs = module(&[
        0xfffe0300, 0x0200001f, 0x80000000, 0xe00f0000, 0x0200001f, 0x8000000a, 0xe0030001,
        0x0200001f, 0x80000005, 0xe00c0001, 0x02000001, 0xe00f0000, 0xa0e40000, 0x02000001,
        0xe00f0001, 0xa0e40001, 0xffff,
    ]);
    let raw = [
        0xffff0300, 0x0200001f, 0x8000000a, 0x90030002, 0x0200001f, 0x80000005, 0x900c0002,
        0x02000001, 0x800f0800, 0x90e40002, 0xffff,
    ];
    let layout = VertexLayout::from_fvf(D3d9, 2).unwrap();
    let make = |ps: &ShaderModule| {
        PipelineShader::assemble_with_state(
            Some(&vs),
            Some(ps),
            &layout,
            Rasterization {
                points: None,
                flat_colors: true,
                depth_bias: true,
                ..Default::default()
            },
            &[FixedStage::default(); 8],
        )
    };
    let shader = make(&module(&raw)).unwrap();
    validate(&shader);
    assert!(
        shader
            .source()
            .contains("@interpolate(flat,first) v0:vec4f")
    );
    assert!(!shader.source().contains("v1:vec4f") && !shader.source().contains("mix(ff.fog_color"));
    let mut bad = raw;
    bad[6] = 0x90040002;
    bad[3] = 0x900b0002; // COLOR reads .w which its VS semantic does not declare.
    assert!(make(&module(&bad)).is_err());
    bad = raw;
    bad[6] = 0x900c0004;
    let mut split = bad.to_vec();
    split.splice(7..7, [0x03000002, 0x800f0000, 0x90e40004, 0x90e40002]);
    assert!(make(&module(&split)).is_err());
}

#[test]
fn explicit_vertex_and_gradient_pixel_reads_validate_for_all_sampler_dimensions() {
    let layout = VertexLayout::from_fvf(D3d9, 2).unwrap();
    for dim in [2, 3, 4] {
        let sampler = 0x80000000 | (dim << 27);
        let vs = module(&[
            0xfffe0300, 0x0200001f, sampler, 0xa00f0800, 0x0200001f, 0x80000000, 0xe00f0000,
            0x0300005f, 0x800f0000, 0xa0e40000, 0xa0e40800, 0x02000001, 0xe00f0000, 0x80e40000,
            0xffff,
        ]);
        let ps = module(&[
            0xffff0300, 0x0200001f, sampler, 0xa00f0800, 0x0500005d, 0x800f0800, 0xa0e40000,
            0xa0e40800, 0xa0e40001, 0xa0e40002, 0xffff,
        ]);
        let shader = PipelineShader::assemble(Some(&vs), Some(&ps), &layout).unwrap();
        validate(&shader);
        assert_eq!(shader.textures().len(), 2);
    }
}

#[test]
fn fixed_vertex_matrices_are_visible_only_to_compatible_vertex_layouts() {
    for bits in [0x1008, 0x801a, 0x42] {
        let layout = VertexLayout::from_fvf(D3d9, bits).unwrap();
        let program = PipelineShader::assemble(None, None, &layout).unwrap();
        validate(&program);
        assert_eq!(
            program.source().contains("var<uniform> world_matrices"),
            bits != 0x42
        );
    }
}

#[test]
fn pixel_flow_resolves_static_render_target_writes_and_uniform_derivatives() {
    use ringdx::shaders::ShaderUniforms;
    let layout = VertexLayout::from_fvf(D3d9, 0x44).unwrap();
    // if b0: mov oC0,c0; else: rep i0; mov oC2,c1; endrep; endif
    let ps = module(&[
        0xffff0300, 0x01000028, 0xe0e40800, 0x02000001, 0x800f0800, 0xa0e40000, 42, 0x01000026,
        0xf0e40000, 0x02000001, 0x800f0802, 0xa0e40001, 39, 43, 0xffff,
    ]);
    let pipeline = PipelineShader::assemble(None, Some(&ps), &layout).unwrap();
    let mut bank = ShaderUniforms::default();
    assert_eq!(pipeline.active_color_outputs(&bank), 0);
    bank.int[0][0] = 6;
    assert_eq!(pipeline.active_color_outputs(&bank), 4);
    bank.bool_[0][0] = 1;
    assert_eq!(pipeline.active_color_outputs(&bank), 1);
    validate(&pipeline);
    let mut code = [
        0xffff0300, 0x0200001f, 0x8000000a, 0x900f0000, 0x02010029, 0xa0000000, 0xa0000001,
        0x0200005b, 0x800f0000, 0x90e40000, 43, 0x02000001, 0x800f0800, 0x80e40000, 0xffff,
    ];
    validate(&PipelineShader::assemble(None, Some(&module(&code)), &layout).unwrap());
    code[9] = 0x80e40000; // derivatives of mutable temporaries are illegal in a varying branch.
    let parse = |c: &[u32]| {
        ShaderModule::parse(
            D3d9,
            &c.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<_>>(),
        )
    };
    assert!(parse(&code).is_err());
    code[7] = 0x02000001;
    code[8] = 0x800f0800;
    assert!(parse(&code).is_err());
}

#[test]
fn directdraw_native_blits_and_layer_keys_validate() {
    validate_source(include_str!("../src/webgpu/composite.wgsl"));
}
