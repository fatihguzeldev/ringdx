fn validate(source: &str) {
    let module = naga::front::wgsl::parse_str(source)
        .unwrap_or_else(|error| panic!("{}", error.emit_to_string(source)));
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap_or_else(|error| panic!("{}", error.emit_to_string(source)));
}

#[test]
fn fixed_tessellator_kernels_are_valid_webgpu() {
    let mesh = include_str!("../src/webgpu/tessellation/mesh.wgsl");
    let storage = include_str!("../src/webgpu/tessellation/mesh_storage.wgsl");
    let template = include_str!("../src/webgpu/tessellation/mesh_template.wgsl");
    let surfaces = include_str!("../src/webgpu/tessellation/surfaces.wgsl");
    let unit_triangle = include_str!("../src/graphics/tessellation_unit_triangle.wgsl");
    for (entry, output) in [("mesh_isoline", 1), ("mesh_triangle", 2), ("mesh_quad", 3)] {
        let domain = format!("fn fixed_domain(mesh: ptr<function, Mesh>, base: u32) {{ {entry}(mesh, base); }}");
        validate(&format!(
            "{mesh}\n{storage}\n{unit_triangle}\n{surfaces}\n{domain}"
        ));
        validate(&format!(
            "{mesh}\n{template}\n{unit_triangle}\n{surfaces}\n{domain}\n
const patch_factors = array<u32, 6>(0x40000000u, 0x40400000u, 0x40800000u, 0x40a00000u, 0x40000000u, 0x40400000u);
const params = MeshParams(vec4u(0u), vec4u(0u, 1u, 2u, 3u), vec4u(4u, 5u, 0u, {output}u));"
        ));
    }
    validate(include_str!("../src/webgpu/tessellation/finish.wgsl"));
}
