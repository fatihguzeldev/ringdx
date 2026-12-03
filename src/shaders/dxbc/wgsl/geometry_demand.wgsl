@group(1) @binding(0) var<uniform> dx_geom_params: vec4u;
var<private> dx_geom_target: u32;
var<private> dx_geom_valid: bool;
var<private> dx_geom_selected: DemandOutputs;
var<private> dx_geom_previous: DemandOutputs;
var<private> dx_geom_earlier: DemandOutputs;
var<private> dx_geom_run: u32;
var<private> dx_geom_primitive: u32;

fn geom_finish(_invocation: u32, _count: u32) {}

fn geom_emit(
    _invocation: u32, count: u32, _stream: u32, restart: bool,
    values: ptr<function, DemandOutputs>,
) -> u32 {
    if restart { dx_geom_run = 0u; }
    dx_geom_run += 1u;
    if dx_geom_run >= dx_geom_arity {
        if dx_geom_primitive == dx_geom_target / dx_geom_arity {
            let corner = dx_geom_target % dx_geom_arity;
            let previous_triangle_corner = select(1u, 2u, (dx_geom_run & 1u) == 0u);
            if dx_geom_arity == 3u && corner == 0u {
                dx_geom_selected = dx_geom_earlier;
            } else if (dx_geom_arity == 3u && corner == previous_triangle_corner)
                || (dx_geom_arity == 2u && corner == 0u) {
                dx_geom_selected = dx_geom_previous;
            } else {
                dx_geom_selected = *values;
            }
            dx_geom_valid = true;
            // Both stages are side-effect free. The normal max-vertex exit can stop here.
            return geom_max_vertices;
        }
        dx_geom_primitive += 1u;
    }
    if dx_geom_arity == 3u { dx_geom_earlier = dx_geom_previous; }
    if dx_geom_arity >= 2u { dx_geom_previous = *values; }
    return count + 1u;
}
