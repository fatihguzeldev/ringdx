#[path = "support/dxbc.rs"]
mod fixtures;

use ringdx::shaders::{
    ShaderFault, ShaderStage,
    dxbc::{ComponentType, Pipeline, Shader, SystemValue},
};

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
