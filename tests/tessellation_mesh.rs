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
        let domain = format!(
            "fn fixed_domain(mesh: ptr<function, Mesh>, base: u32) {{ {entry}(mesh, base); }}"
        );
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
#[allow(dead_code)]
#[path = "support/dxbc.rs"]
mod shaders;

#[test]
fn varying_tessellation_hull_reads_the_patch_id_and_declares_a_factor_bound() {
    use ringdx::shaders::dxbc::{DomainShader, HullShader};

    let (hull, domain) = shaders::varying_triangle_tessellation_shaders();
    let hull = HullShader::parse(&hull).unwrap();
    let domain = DomainShader::parse(&domain).unwrap();
    hull.link_domain(&domain).unwrap();
    assert_eq!(hull.layout().maximum_tessellation_factor, 2.0);
    assert!(
        hull.source()
            .contains("vec4<u32>(hull_primitive, 0u, 0u, 0u)")
    );
}
