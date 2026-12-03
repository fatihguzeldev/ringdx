const dx_capture_has_geometry = false;
const dx_geom_corners = RESIDENT_DOMAIN_CORNERS;
const dx_geom_arity = RESIDENT_DOMAIN_CORNERS;
const dx_geom_instances = 1u;
alias DemandOutputs = array<vec4u, RESIDENT_DOMAIN_REGISTERS>;

var<private> capture_domain_outputs: array<DemandOutputs, RESIDENT_DOMAIN_CORNERS>;

fn geometry_capture_domain(corner: u32) {
    capture_domain_outputs[corner] = domain_output;
}

fn dx_demand_geometry(_primitive: u32, _instance: u32) {
    for (var corner = 0u; corner < RESIDENT_DOMAIN_CORNERS; corner++) {
        var outputs = capture_domain_outputs[corner];
        _ = geom_emit(0u, corner, 0u, corner == 0u, &outputs);
    }
}
