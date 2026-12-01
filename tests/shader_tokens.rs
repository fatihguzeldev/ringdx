use ringdx::shaders::{ShaderFault, ShaderModule, ShaderStage, ShaderVersionPolicy::*};

fn bytes(tokens: &[u32]) -> Vec<u8> {
    tokens.iter().flat_map(|t| t.to_le_bytes()).collect()
}
#[test]
fn phase_and_version_belong_to_installed_runtime() {
    // ps_1_4: texcrd r0.rgb,t1 / phase / mov r0,r0.x
    let raw = bytes(&[
        0xffff0104,
        64,
        0x8007_0000,
        0xb0e4_0001,
        0xfffd,
        1,
        0x800f_0000,
        0x8000_0000,
        0xffff,
    ]);
    assert_eq!(
        ShaderModule::parse(D3d8, &raw).unwrap_err().fault,
        ShaderFault::Unsupported
    );
    let parsed = ShaderModule::parse(D3d81, &raw).unwrap();
    assert_eq!(
        (parsed.stage(), parsed.version()),
        (ShaderStage::Pixel, (1, 4))
    );
    assert_eq!(parsed.bytecode(), raw);
}
#[test]
fn rejects_partial_operands_and_unbalanced_flow() {
    let valid = [0xffff0300, 0x0200_0001, 0x800f_0802, 0xa0e4_001c, 0xffff]; // mov oC2,c28
    assert!(ShaderModule::parse(D3d9, &bytes(&valid)).is_ok());
    let mut invalid = valid;
    invalid[1] |= 0x0100_0000;
    assert!(ShaderModule::parse(D3d9, &bytes(&invalid)).is_err());
    assert!(
        ShaderModule::parse(
            D3d9,
            &bytes(&[valid[0], 43, valid[1], valid[2], valid[3], valid[4]])
        )
        .is_err()
    );
    for n in 0..valid.len() * 4 {
        assert!(ShaderModule::parse(D3d9, &bytes(&valid)[..n]).is_err())
    }
}
#[test]
fn coissued_arithmetic_reads_preceding_pair_state() {
    // mov r1.rgb,c0; +mov r0.a,r1.r reads uninitialized r1.r from before the pair
    let mut program = vec![
        0xffff0103, 1, 0x80070001, 0xa0e40000, 0x40000001, 0x80080000, 0x80000001, 0xffff,
    ];
    assert!(ShaderModule::parse(D3d9, &bytes(&program)).is_err());
    program.splice(1..1, [1, 0x800f0001, 0x90e40000]);
    assert!(ShaderModule::parse(D3d9, &bytes(&program)).is_ok());
}

#[test]
fn rejects_malformed_typed_operands_before_linkage() {
    let bad = [
        vec![0xffff0300, 0x02000001, 0x800f0800, 0x90e40007, 0xffff], // undeclared v7
        vec![
            0xfffe0300, 0x0200001f, 0x80000000, 0xe00f0000, 0x02000001, 0xe00f0000, 0xe0e40800,
            0xffff,
        ], // bool as arithmetic source
        vec![
            0xffff0200, 0x02000001, 0x800f0800, 0xa0e40000, 0x05000051, 0xa00f0000, 0, 0, 0, 0,
            0xffff,
        ], // late DEF
    ];
    assert!(
        ShaderModule::parse(
            D3d9,
            &bytes(&[0xffff0200, 0x02000001, 0x800f0802, 0xa0e40000, 0xffff])
        )
        .is_err()
    );
    for tokens in bad {
        assert!(ShaderModule::parse(D3d9, &bytes(&tokens)).is_err())
    }
}

#[test]
fn conditional_shader_depth_is_defined_on_all_paths() {
    let mut shader = vec![
        0xffff0300, 0x01000028, 0xe0e40800, 0x02000001, 0x90010800, 0xa0000000, 43, 0xffff,
    ];
    assert!(ShaderModule::parse(D3d9, &bytes(&shader)).is_err());
    shader.splice(6..6, [42, 0x02000001, 0x90010800, 0xa0000001]);
    assert!(ShaderModule::parse(D3d9, &bytes(&shader)).is_ok());
}
