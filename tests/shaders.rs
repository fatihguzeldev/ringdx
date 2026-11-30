use ringdx::shaders::{
    Api, LinkedProgram, Shader, Stage, TextureDimension, VertexDeclaration, VertexFormat,
};

fn bytes(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|word| word.to_le_bytes()).collect()
}

const LEGACY_DECLARATION: &[u32] = &[
    0x2000_0000, // stream 0
    0x4003_0000, // v0 from float4
    0x4004_0005, // v5 from packed color
    0xffff_ffff,
];

const LEGACY_VERTEX: &[u32] = &[
    0xfffe_0101,
    1,
    0xc00f_0000,
    0x90e4_0000, // mov oPos, v0
    1,
    0xd00f_0000,
    0x90e4_0005, // mov oD0, v5
    0xffff,
];

#[test]
fn link_shader_model_one_with_native_vertex_declaration() {
    let declaration = VertexDeclaration::decode_d3d8(&bytes(LEGACY_DECLARATION)).unwrap();
    let vertex = Shader::decode(Api::D3d8, &bytes(LEGACY_VERTEX)).unwrap();
    let pixel = Shader::decode(
        Api::D3d8,
        &bytes(&[0xffff_0101, 1, 0x800f_0000, 0x90e4_0000, 0xffff]),
    )
    .unwrap();
    assert_eq!(vertex.stage(), Stage::Vertex);
    assert_eq!(pixel.stage(), Stage::Pixel);
    let program = LinkedProgram::link(&vertex, &pixel, &declaration).unwrap();
    assert_eq!(program.color_targets(), 1);
    assert_eq!(program.attributes()[0].format, VertexFormat::Float4);
    assert_eq!(program.attributes()[1].format, VertexFormat::Color);
    assert_eq!(program.attributes()[1].offset, 16);
    assert!(program.wgsl().contains("translated_vs"));
    assert!(program.wgsl().contains("translated_ps"));
    assert!(program.wgsl().contains(".zyxw"));
}

#[test]
fn rejects_lengths_undeclared_streams_and_read_only_writes() {
    let mut malformed = bytes(&[0xfffe_0200, 0x0300_0001, 0xc00f_0000, 0x90e4_0000, 0xffff]);
    assert!(Shader::decode(Api::D3d9, &malformed).is_err());
    malformed.push(1);
    assert!(Shader::decode(Api::D3d9, &malformed).is_err());
    assert!(
        Shader::decode(
            Api::D3d8,
            &bytes(&[0xfffe_0101, 1, 0x900f_0000, 0x90e4_0000, 0xffff])
        )
        .is_err()
    );
    assert!(
        Shader::decode(
            Api::D3d8,
            &bytes(&[0xfffe_0101, 1, 0xc00f_0000, 0x90e4_0000, 0xffff, 0])
        )
        .is_err()
    );
    assert!(VertexDeclaration::decode_d3d8(&bytes(&[0x4003_0000, 0xffff_ffff])).is_err());
}

#[test]
fn pixel_shader_two_sampler_reflection_and_masks() {
    let declaration = VertexDeclaration::decode_d3d8(&bytes(LEGACY_DECLARATION)).unwrap();
    let vertex = Shader::decode(
        Api::D3d8,
        &bytes(&[
            0xfffe_0101,
            1,
            0xc00f_0000,
            0x90e4_0000,
            1,
            0xe00f_0000,
            0x90e4_0005, // oT0
            0xffff,
        ]),
    )
    .unwrap();
    let pixel = Shader::decode(
        Api::D3d9,
        &bytes(&[
            0xffff_0200,
            0x0200_001f,
            0x8000_0000,
            0xb00f_0000, // dcl t0
            0x0200_001f,
            0x9000_0000,
            0xa00f_0801, // dcl_2d s1
            0x0300_0042,
            0x800f_0000,
            0xb0e4_0000,
            0xa0e4_0801, // texld r0,t0,s1
            0x0200_0001,
            0x8007_0001,
            0x80e4_0000, // mov r1.rgb,r0
            0x0200_0001,
            0x800f_0800,
            0x80e4_0001, // mov oC0,r1
            0xffff,
        ]),
    )
    .unwrap();
    let program = LinkedProgram::link(&vertex, &pixel, &declaration).unwrap();
    assert_eq!(program.samplers().len(), 1);
    let sampler = &program.samplers()[0];
    assert_eq!(
        (sampler.stage, sampler.slot, sampler.binding),
        (Stage::Pixel, 1, 2)
    );
    assert_eq!(sampler.dimension, TextureDimension::D2);
    assert!(program.wgsl().contains("textureSample("));
    assert!(program.wgsl().contains("r1.x = "));
    assert!(!program.wgsl().contains("r1.w = "));
}

#[test]
fn shader_model_three_links_semantics_and_bounded_loops() {
    let declaration = VertexDeclaration::decode_d3d9(&[
        0, 0, 0, 0, 3, 0, 0, 0, // stream 0, POSITION0, FLOAT4
        255, 0, 0, 0, 17, 0, 0, 0,
    ])
    .unwrap();
    let vertex = Shader::decode(
        Api::D3d9,
        &bytes(&[
            0xfffe_0300,
            0x0200_001f,
            0x8000_0000,
            0x900f_0000, // dcl_position v0
            0x0200_001f,
            0x8000_0000,
            0xe00f_0003, // dcl_position o3
            0x0200_001f,
            0x8000_000a,
            0xe00f_0002, // dcl_color o2
            0x0500_0051,
            0xa00f_0000,
            0,
            0,
            0,
            0, // def c0
            0x0200_002e,
            0xb001_0000,
            0xa000_0000, // mova a0.x,c0.x
            0x0200_0001,
            0xe00f_0003,
            0x90e4_0000, // mov o3,v0
            0x0300_0001,
            0xe00f_0002,
            0xa0e4_2000,
            0xb000_0000, // mov o2,c0[a0.x]
            0xffff,
        ]),
    )
    .unwrap();
    let pixel = Shader::decode(
        Api::D3d9,
        &bytes(&[
            0xffff_0300,
            0x0200_001f,
            0x8000_000a,
            0x904f_0008, // dcl_color_centroid v8
            0x0500_0030,
            0xf00f_0000,
            2,
            0,
            1,
            0, // defi i0
            0x0200_002f,
            0xe001_0800,
            1, // defb b0
            0x0100_0026,
            0xf0e4_0000, // rep i0
            0x0100_0028,
            0xe0e4_0800, // if b0
            0x0200_0001,
            0x800f_0000,
            0x90e4_0008, // mov r0,v8
            43,          // endif
            39,          // endrep
            0x0200_0001,
            0x800f_0800,
            0x80e4_0000, // mov oC0,r0
            0x0200_0001,
            0x9001_0800,
            0x8000_0000, // mov oDepth,r0.x
            0xffff,
        ]),
    )
    .unwrap();
    let program = LinkedProgram::link(&vertex, &pixel, &declaration).unwrap();
    assert!(program.writes_depth());
    assert_eq!(program.attributes().len(), 1);
    assert!(
        program.wgsl().contains("clamp(loop_args2.x, 0, 255)")
            || program.wgsl().contains("clamp(loop_args0.x, 0, 255)")
    );
    assert!(
        program
            .wgsl()
            .contains("@interpolate(perspective, centroid)")
    );
    assert!(program.wgsl().contains("vs_const_f(0 + clamp(a0.x"));
}

#[test]
fn supports_fixed_transformed_vertex_layout() {
    let declaration = VertexDeclaration::decode_d3d9(&[
        0, 0, 0, 0, 3, 0, 9, 0, // stream 0, POSITIONT, FLOAT4
        0, 0, 16, 0, 4, 0, 10, 0, // stream 0, COLOR0, D3DCOLOR
        255, 0, 0, 0, 17, 0, 0, 0,
    ])
    .unwrap();
    let program = LinkedProgram::link_optional(None, None, &declaration).unwrap();
    assert_eq!(program.attributes().len(), 2);
    assert!(
        program
            .wgsl()
            .contains("native_position.xy - draw_viewport.zw")
    );
    assert!(program.wgsl().contains("1.0 / native_position.w"));
}

#[test]
fn invalid_texture_coordinates_report_error_instead_of_reaching_lowering() {
    let invalid = bytes(&[
        0xffff_0101,
        64,
        0x800f_0000, // illegal texcoord r0
        1,
        0x800f_0000,
        0x90e4_0000,
        0xffff,
    ]);
    let error = Shader::decode(Api::D3d8, &invalid).unwrap_err();
    assert_eq!(error.byte_offset(), 4);
}

#[test]
fn shader_model_one_d3d9_uses_dcl_semantics() {
    let declaration = VertexDeclaration::decode_d3d9(&[
        0, 0, 0, 0, 3, 0, 0, 0, // POSITION0 is first in the declaration
        255, 0, 0, 0, 17, 0, 0, 0,
    ])
    .unwrap();
    let vertex = Shader::decode(
        Api::D3d9,
        &bytes(&[
            0xfffe_0101,
            31,
            0x8000_0000,
            0x900f_0007, // dcl_position v7
            1,
            0xc00f_0000,
            0x90e4_0007, // mov oPos, v7
            0xffff,
        ]),
    )
    .unwrap();
    let program = LinkedProgram::link_optional(Some(&vertex), None, &declaration).unwrap();
    assert_eq!(program.attributes().len(), 1);
    assert!(program.wgsl().contains("var v7 = attribute0"));
}

#[test]
fn shader_model_three_packs_several_semantics_into_one_varying() {
    let declaration =
        VertexDeclaration::decode_d3d9(&[0, 0, 0, 0, 3, 0, 0, 0, 255, 0, 0, 0, 17, 0, 0, 0])
            .unwrap();
    let vertex = Shader::decode(
        Api::D3d9,
        &bytes(&[
            0xfffe_0300,
            0x0200_001f,
            0x8000_0000,
            0x900f_0000, // dcl_position v0
            0x0200_001f,
            0x8000_0000,
            0xe00f_0000, // dcl_position o0
            0x0200_001f,
            0x8000_0005,
            0xe003_0001, // dcl_texcoord0 o1.xy
            0x0200_001f,
            0x8001_0005,
            0xe00c_0001, // dcl_texcoord1 o1.zw
            0x0200_0001,
            0xe00f_0000,
            0x90e4_0000, // mov o0,v0
            0x0200_0001,
            0xe00f_0001,
            0x90e4_0000, // mov o1,v0
            0xffff,
        ]),
    )
    .unwrap();
    let pixel = Shader::decode(
        Api::D3d9,
        &bytes(&[
            0xffff_0300,
            0x0200_001f,
            0x8000_0005,
            0x9003_0003, // dcl_texcoord0 v3.xy
            0x0200_001f,
            0x8001_0005,
            0x900c_0003, // dcl_texcoord1 v3.zw
            0x0200_0001,
            0x800f_0800,
            0x90e4_0003, // mov oC0,v3
            0xffff,
        ]),
    )
    .unwrap();
    let program = LinkedProgram::link(&vertex, &pixel, &declaration).unwrap();
    assert!(
        program
            .wgsl()
            .contains("D3dVaryings(corrected_position, vary1)")
    );
    assert!(program.wgsl().contains("var v3 = input.varying0"));
}

#[test]
fn legacy_dependent_matrix_texture_rows_and_depth() {
    let t = |i: u32| 0xb00f_0000 | i;
    let s = |i: u32| 0xb0e4_0000 | i;
    let decl = VertexDeclaration::decode_d3d8(&bytes(LEGACY_DECLARATION)).unwrap();
    for (version, sequence, slots, depth) in [
        (
            0x0101,
            vec![71, t(1), s(0), 72, t(2), s(0)],
            vec![0, 2],
            false,
        ),
        (0x0103, vec![71, t(1), s(0), 84, t(2), s(0)], vec![0], true),
        (0x0102, vec![83, t(1), s(0)], vec![0, 1], false),
        (
            0x0102,
            vec![73, t(1), s(0), 73, t(2), s(0), 86, t(3), s(0)],
            vec![0],
            false,
        ),
        (
            0x0101,
            vec![73, t(1), s(0), 73, t(2), s(0), 74, t(3), s(0)],
            vec![0, 3],
            false,
        ),
        (
            0x0101,
            vec![73, t(1), s(0), 73, t(2), s(0), 76, t(3), s(0), 0xa0e4_0000],
            vec![0, 3],
            false,
        ),
        (
            0x0101,
            vec![73, t(1), s(0), 73, t(2), s(0), 77, t(3), s(0)],
            vec![0, 3],
            false,
        ),
    ] {
        let mut words = vec![0xffff_0000 | version, 66, t(0)];
        words.extend(sequence);
        words.extend([1, 0x800f_0000, s(0), 0xffff]);
        let shader = Shader::decode(Api::D3d8, &bytes(&words)).unwrap();
        let program = LinkedProgram::link_optional(None, Some(&shader), &decl).unwrap();
        assert_eq!(
            program
                .samplers()
                .iter()
                .map(|entry| entry.slot)
                .collect::<Vec<_>>(),
            slots
        );
        assert_eq!(program.writes_depth(), depth);
        assert!(program.wgsl().contains("dot(original_t1.xyz, (t0).xyz)"));
    }

    let pixel = Shader::decode(
        Api::D3d8,
        &bytes(&[0xffff_0101, 66, t(0), 1, 0x800f_0000, s(0), 0xffff]),
    )
    .unwrap();
    for dimension in [
        TextureDimension::D2,
        TextureDimension::D3,
        TextureDimension::Cube,
    ] {
        let bound = pixel.with_legacy_sampler_dimensions(&[dimension]).unwrap();
        let program = LinkedProgram::link_optional(None, Some(&bound), &decl).unwrap();
        assert_eq!(program.samplers()[0].dimension, dimension);
        assert_eq!(bound.sampler_slots().collect::<Vec<_>>(), [0]);
    }

    for sequence in [
        vec![72, t(2), s(0)],
        vec![71, t(1), s(0)],
        vec![71, t(1), s(0), 72, t(3), s(0)],
        vec![73, t(1), s(0), 74, t(2), s(0)],
        vec![73, t(1), s(0), 73, t(2), s(0), 77, t(3), s(1)],
    ] {
        let mut words = vec![0xffff_0103, 66, t(0)];
        words.extend(sequence);
        words.extend([1, 0x800f_0000, s(0), 0xffff]);
        assert!(Shader::decode(Api::D3d8, &bytes(&words)).is_err());
    }
}

#[test]
fn shader_model_three_calls_expand_forward_with_a_bounded_call_stack() {
    const L0: u32 = 0xa0e4_1000;
    const L1: u32 = L0 + 1;
    let main = [
        0xffff_0300,
        0x0200_001a,
        L0,
        0xe0e4_0800,
        0x0200_0001,
        0x800f_0800,
        0x80e4_0000,
        28,
    ];
    let subprogram = [
        0x0100_001e,
        L0,
        0x0100_0019,
        L1,
        28,
        0x0100_001e,
        L1,
        0x0200_0001,
        0x800f_0000,
        0xa0e4_0000,
        28,
        0xffff,
    ];
    let valid = [main.as_slice(), subprogram.as_slice()].concat();
    let shader = Shader::decode(Api::D3d9, &bytes(&valid)).unwrap();
    let decl = VertexDeclaration::decode_d3d8(&bytes(LEGACY_DECLARATION)).unwrap();
    let program = LinkedProgram::link_optional(None, Some(&shader), &decl).unwrap();
    let branch = program
        .wgsl()
        .find("if ((vec4f(select(0.0, 1.0, ps_const_b(0)")
        .unwrap();
    assert!(program.wgsl()[branch..].contains("ps_const_f(0)"));
    assert_eq!(shader.bytes(), bytes(&valid));

    for (index, replacement) in [(2, L1 + 1), (11, L0), (14, L0), (7, 0), (15, 0x0000_001c)] {
        let mut invalid = valid.clone();
        invalid[index] = replacement;
        assert!(
            Shader::decode(Api::D3d9, &bytes(&invalid)).is_err(),
            "{index}"
        );
    }
}

#[test]
fn bump_texture_reads_use_the_destination_stage_matrix_and_luminance() {
    let decl = VertexDeclaration::decode_d3d8(&bytes(LEGACY_DECLARATION)).unwrap();
    for op in [67, 68] {
        let code = [
            0xffff0101, 66, 0xb00f0000, op, 0xb00f0001, 0xb0e40000, 1, 0x800f0000, 0xb0e40001,
            0xffff,
        ];
        let shader = Shader::decode(Api::D3d8, &bytes(&code)).unwrap();
        let program = LinkedProgram::link_optional(None, Some(&shader), &decl).unwrap();
        assert!(program.wgsl().contains("pixel_constants.bump[1][0]"));
        assert_eq!(
            program.wgsl().contains("pixel_constants.bump[1][1]"),
            op == 68
        );
        let mut invalid = code;
        invalid[8] = 0xb0e40000;
        assert!(Shader::decode(Api::D3d8, &bytes(&invalid)).is_err());
    }
    let code = [
        0xffff0104, 66, 0x800f0000, 0xb0e40000, 89, 0x80030001, 0x80e40000, 0x80e40000, 0xfffd, 1,
        0x800f0000, 0x80440001, 0xffff,
    ];
    let shader = Shader::decode(Api::D3d8, &bytes(&code)).unwrap();
    let program = LinkedProgram::link_optional(None, Some(&shader), &decl).unwrap();
    assert!(program.wgsl().contains("pixel_constants.bump[1][0]"));
    let mut invalid = code;
    invalid[5] = 0x800f0001;
    assert!(Shader::decode(Api::D3d8, &bytes(&invalid)).is_err());
}

#[test]
fn legacy_profiles_apply_slot_budgets_and_register_initialization() {
    let mut vs = vec![0xfffe0101];
    vs.resize(128, 0); // 127 nops and a move fit in 128 slots.
    vs.extend([1, 0xc00f0000, 0x90e40000, 0xffff]);
    assert!(Shader::decode(Api::D3d8, &bytes(&vs)).is_ok());
    vs.insert(1, 0);
    assert!(Shader::decode(Api::D3d8, &bytes(&vs)).is_err());
    for (source, ok) in [(0xa0e4005f, true), (0xa0e40060, false), (0x80e40000, false)] {
        assert_eq!(
            Shader::decode(
                Api::D3d8,
                &bytes(&[0xfffe0101, 1, 0xc00f0000, source, 0xffff])
            )
            .is_ok(),
            ok
        );
    }
    let mut ps = vec![0xffff0101];
    for _ in 0..8 {
        ps.extend([1, 0x800f0000, 0x90e40000]);
    }
    ps.push(0xffff);
    assert!(Shader::decode(Api::D3d8, &bytes(&ps)).is_ok());
    ps.splice(1..1, [1, 0x800f0000, 0x90e40000]);
    assert!(Shader::decode(Api::D3d8, &bytes(&ps)).is_err());
    assert!(
        Shader::decode(
            Api::D3d8,
            &bytes(&[0xffff0104, 1, 0x800f0000, 0x90e40000, 0xffff])
        )
        .is_ok()
    );
    assert!(
        Shader::decode(
            Api::D3d8,
            &bytes(&[
                0xffff0104, 1, 0x800f0000, 0x90e40000, 0xfffd, 1, 0x800f0000, 0x90e40000, 0xffff
            ])
        )
        .is_err()
    );
}

#[test]
fn model_three_indexes_declared_inputs_and_vertex_outputs() {
    let decl = VertexDeclaration::decode_d3d8(&bytes(LEGACY_DECLARATION)).unwrap();
    let shader = [
        0xfffe0300, 0x0200001f, 0x80000000, 0x900f0000, // position v0
        0x0200001f, 0x8000000a, 0x900f0001, // color v1
        0x0200001f, 0x80000000, 0xe00f0000, // position o0
        0x0200001f, 0x8000000a, 0xe00f0001, // color o1
        0x05000030, 0xf00f0000, 1, 1, 1, 0, // i0 = count 1, start 1, step 1
        0x02000001, 0xe00f0000, 0x90e40000, 0x0200001b, 0xf0e40800, 0xf0e40000, // loop aL,i0
        0x04000001, 0xe00f2000, 0xf0000800, 0x90e42000, 0xf0000800, // mov o0[aL],v0[aL]
        29, 0xffff,
    ];
    let vs = Shader::decode(Api::D3d9, &bytes(&shader)).unwrap();
    let program = LinkedProgram::link_optional(Some(&vs), None, &decl).unwrap();
    assert_eq!(program.attributes().len(), 2);
    assert!(program.wgsl().contains("relative_inputs[1] = v1"));
    assert!(program.wgsl().contains("switch (0 + loop_address0.x)"));
    let mut invalid = shader;
    invalid[27] = 0xb0000000; // relative output cannot select a0
    assert!(Shader::decode(Api::D3d9, &bytes(&invalid)).is_err());
}

#[test]
fn shader_three_sparse_outputs_mask_unwritten_render_targets() {
    let declaration = VertexDeclaration::decode_d3d8(&bytes(LEGACY_DECLARATION)).unwrap();
    for (register, expected) in [(0x800f0802, 3), (0x90010800, 0)] {
        let code = [0xffff0300, 0x02000001, register, 0xa0000000, 0xffff];
        let shader = Shader::decode(Api::D3d9, &bytes(&code)).unwrap();
        let program = LinkedProgram::link_optional(None, Some(&shader), &declaration).unwrap();
        assert_eq!(program.color_targets(), expected);
        assert!(!program.writes_color(0));
        assert!(!program.writes_color(1));
        assert_eq!(program.writes_color(2), expected == 3);
        assert_eq!(program.writes_depth(), expected == 0);
    }
}

#[test]
fn gradients_in_uniform_pixel_flow_are_accepted() {
    let code = [
        0xffff0300, 0x0200001f, 0x8000000a, 0x900f0000, 0x02000001, 0x800f0000, 0x90e40000,
        0x01000028, 0xe0e40800, // if b0
        0x0200005b, 0x800f0000, 0x90e40000, // dsx r0,v0
        43, 0x02000001, 0x800f0800, 0x80e40000, 0xffff,
    ];
    assert!(Shader::decode(Api::D3d9, &bytes(&code)).is_ok());
    let mut divergent = code;
    divergent[8] = 0xb0e41000; // if p0
    assert!(Shader::decode(Api::D3d9, &bytes(&divergent)).is_err());
}

#[test]
fn early_pixel_shaders_clip_against_interpolated_coordinates_after_sampling() {
    let declaration =
        VertexDeclaration::decode_d3d8(&bytes(&[0x20000000, 0x40020000, 0x40010007, 0xffffffff]))
            .unwrap();
    let pixel = Shader::decode(
        Api::D3d8,
        &bytes(&[
            0xffff0101, 66, 0xb00f0000, 65, 0xb00f0000, 1, 0x800f0000, 0xb0e40000, 0xffff,
        ]),
    )
    .unwrap();
    let linked = LinkedProgram::link_optional(None, Some(&pixel), &declaration).unwrap();
    assert!(linked.wgsl().contains("any(original_t0.xyz < vec3f(0.0))"));
}

#[test]
fn deeply_nested_shader_loops_accept_short_runtime_counts() {
    let declaration = VertexDeclaration::decode_d3d8(&bytes(LEGACY_DECLARATION)).unwrap();
    for local_count in [true, false] {
        let mut code = vec![0xffff0300];
        if local_count {
            code.extend([0x05000030, 0xf00f0000, 1, 0, 0, 0]);
        }
        for _ in 0..3 {
            code.extend([0x01000026, 0xf0e40000]);
        }
        code.extend([
            0x02000001, 0x800f0000, 0xa0e40000, 39, 39, 39, 0x02000001, 0x800f0800, 0x80e40000,
            0xffff,
        ]);
        let pixel = Shader::decode(Api::D3d9, &bytes(&code)).unwrap();
        let linked = LinkedProgram::link_optional(None, Some(&pixel), &declaration).unwrap();
        assert_eq!(linked.wgsl().contains("loop_budget"), !local_count);
    }
}
