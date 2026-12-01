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
    let ir = naga::front::wgsl::parse_str(shader.source())
        .unwrap_or_else(|e| panic!("{}", e.emit_to_string(shader.source())));
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&ir)
    .unwrap_or_else(|e| panic!("{}", e.emit_to_string(shader.source())));
}
#[test]
fn links_sampled_pixel_input_and_sparse_output_against_positiont() {
    let layout = VertexLayout::from_fvf(D3d9, 0x0104).unwrap();
    // ps_2_0: dcl t0; dcl_2d s4; texld r3,t0,s4; mov oC2,r3
    let ps = module(&[
        0xffff0200, 0x0200001f, 0x80000000, 0xb00f0000, 0x0200001f, 0x90000000, 0xa00f0804,
        0x03000042, 0x800f0003, 0xb0e40000, 0xa0e40804, 0x02000001, 0x800f0802, 0x80e40003, 0xffff,
    ]);
    let shader = PipelineShader::assemble(None, Some(&ps), &layout).unwrap();
    validate(&shader);
    assert_eq!(shader.color_output_mask(), 4);
    assert_eq!(shader.textures()[0].register, 4);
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
