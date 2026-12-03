fn geom_finish(_invocation: u32, _count: u32) {}

fn geom_emit(
    _invocation: u32, count: u32, stream: u32, restart: bool,
    values: ptr<function, DemandOutputs>,
) -> u32 {
    return dx_capture_emit(count, stream, restart, values);
}

fn dx_capture_primitive(primitive: u32) {
    for (var invocation = 0u; invocation < dx_geom_instances; invocation++) {
        dx_capture_length = 0u;
        dx_demand_geometry(primitive, invocation);
    }
}
