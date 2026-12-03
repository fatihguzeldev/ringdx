fn resident_capture_domain(count: u32) {
    for (var point = 0u; point < count; point++) {
        dx_demand_domain(bitcast<vec3f>(point_coords(resident_load_point(point))), resident_patch_id);
        let base = resident_domain_base() + point * RESIDENT_DOMAIN_REGISTERS * 4u;
        for (var slot = 0u; slot < RESIDENT_DOMAIN_REGISTERS; slot++) {
            let value = domain_output[slot];
            let offset = base + slot * 4u;
            for (var lane = 0u; lane < 4u; lane++) {
                primitive_page.workspace[offset + lane] = value[lane];
            }
        }
    }
}

fn resident_eval_domain(point: u32) {
    let base = resident_domain_base() + point * RESIDENT_DOMAIN_REGISTERS * 4u;
    for (var slot = 0u; slot < RESIDENT_DOMAIN_REGISTERS; slot++) {
        let offset = base + slot * 4u;
        domain_output[slot] = vec4u(
            primitive_page.workspace[offset],
            primitive_page.workspace[offset + 1u],
            primitive_page.workspace[offset + 2u],
            primitive_page.workspace[offset + 3u],
        );
    }
}
