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
    let surfaces = include_str!("../src/webgpu/tessellation/surfaces.wgsl");
    let unit_triangle = include_str!("../src/graphics/tessellation_unit_triangle.wgsl");
    for entry in ["mesh_isoline", "mesh_triangle", "mesh_quad"] {
        validate(&format!(
            "{mesh}\n{storage}\n{unit_triangle}\n{surfaces}\nfn fixed_domain(mesh: ptr<function, Mesh>, base: u32) {{ {entry}(mesh, base); }}"
        ));
    }
    validate(include_str!("../src/webgpu/tessellation/finish.wgsl"));
}
