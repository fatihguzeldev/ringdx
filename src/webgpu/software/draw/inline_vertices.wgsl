@group(0) @binding(0) var<storage, read> inline_stream: array<u32>;
@group(0) @binding(5) var<uniform> inline_input: vec4u;
const SOFTWARE_INLINE_VERTEX = true;

var<private> inline_vertices: array<array<vec4u, 32>, 3>;

fn inline_attribute(vertex: u32, field: u32, components: u32, default_w: u32) -> vec4u {
    let size = components * 4u;
    let offset = inline_input.x;
    let stride = inline_input.y;
    let length = inline_input.z;
    let address = offset + vertex * stride + field;
    var result = vec4u(0u, 0u, 0u, default_w);
    if size > length || address < offset || address > length - size {
        if components == 4u { result.w = 0u; }
        return result;
    }
    for (var lane = 0u; lane < components; lane++) {
        result[lane] = inline_stream[address / 4u + lane];
    }
    return result;
}

fn primitive_count() -> u32 { return captured_arguments[0] / 3u; }
fn software_raster_rows() -> u32 { return primitive_count(); }
fn software_instances() -> u32 { return captured_arguments[1]; }

fn software_vertex(primitive: u32, corner: u32, slot: u32) -> vec4u {
    return inline_vertices[min(corner, 2u)][slot];
}

fn software_raster_primitive(item: u32, row: u32, instance: u32) -> SoftwarePrimitive {
    for (var corner = 0u; corner < 3u; corner++) {
        let vertex = row * 3u + corner;
        inline_vertices[corner] = dx_software_vertex(software_inline_inputs(vertex, instance));
    }
    return software_build_primitive(row);
}
