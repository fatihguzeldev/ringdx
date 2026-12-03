const SOFTWARE_INLINE_VERTEX = true;

var<private> inline_vertices: array<array<vec4u, 32>, 3>;
var<private> inline_indexes: vec3u;
var<private> inline_order: vec3u;
var<private> inline_run: u32;
var<private> inline_next_id: u32;
var<private> inline_current_id: u32;
var<private> inline_count_clipping: bool;
var<private> inline_accepted: bool;
var<private> inline_emitted: bool;
var<private> inline_edges: array<SoftwarePrimitive, 3>;

fn inline_decode(words: vec4u, format: u32, components: u32, default_w: u32) -> vec4u {
    if (format & 0x80000000u) != 0u { return dx_ia_convert_packed(words.xy, format); }
    switch format {
        case 1u: { return (vec4u(words.x) >> vec4u(0u, 8u, 16u, 24u)) & vec4u(255u); }
        case 2u: { return bitcast<vec4u>(unpack4x8unorm(words.x)); }
        case 3u: {
            var result = vec4u(0u, 0u, 0u, default_w);
            for (var lane = 0u; lane < components; lane++) {
                let raw = words[lane / 2u] << (16u - (lane & 1u) * 16u);
                result[lane] = bitcast<u32>(bitcast<i32>(raw) >> 16u);
            }
            return result;
        }
        case 4u: {
            let low = bitcast<vec2u>(unpack2x16snorm(words.x));
            let high = bitcast<vec2u>(unpack2x16snorm(words.y));
            if components == 2u { return vec4u(low, 0u, default_w); }
            return vec4u(low, high);
        }
        default: {
            return vec4u(
                words.xy,
                select(0u, words.z, components >= 3u),
                select(default_w, words.w, components == 4u),
            );
        }
    }
}

fn primitive_count() -> u32 {
    let count = captured_arguments[0];
    if SOFTWARE_INLINE_STRIP { return count - min(count, SOFTWARE_CORNERS - 1u); }
    return count / SOFTWARE_CORNERS;
}

fn software_raster_rows() -> u32 {
    if SOFTWARE_INLINE_INDEXED { return captured_arguments[0]; }
    return primitive_count();
}
fn software_instances() -> u32 { return captured_arguments[1]; }
fn software_raster_shape(pixel_live: bool) -> vec2u {
    return select(vec2u(0u), vec2u(software_raster_rows(), software_instances()), pixel_live);
}
fn software_begin_workgroup(lane: u32) {}

fn software_vertex(primitive: u32, corner: u32, slot: u32) -> vec4u {
    return inline_vertices[inline_order[min(corner, SOFTWARE_CORNERS - 1u)]][slot];
}

fn inline_primitive_id(row: u32) -> u32 { return inline_current_id; }
fn software_measure_clipping() -> bool { return inline_count_clipping; }

fn inline_set_order(first: u32) {
    inline_order = (vec3u(first) + vec3u(0u, 1u, 2u)) % vec3u(SOFTWARE_CORNERS);
    if SOFTWARE_CORNERS == 3u && (first & 1u) != 0u {
        inline_order = inline_order.xzy;
    }
}

fn inline_shade(raw: u32, slot: u32, instance: u32) {
    let bias = captured_arguments[select(2u, 3u, SOFTWARE_INLINE_INDEXED)];
    inline_vertices[slot] = dx_software_vertex(software_inline_inputs(vec2u(raw + bias, raw), instance));
}

fn inline_build_primitive(row: u32, instance: u32) -> SoftwarePrimitive {
    inline_emitted = false;
    if SOFTWARE_INLINE_INDEXED {
        if row == 0u {
            inline_run = 0u;
            inline_next_id = 0u;
        }
        let raw = inline_index(row);
        inline_accepted = raw != inline_cut();
        if !inline_accepted {
            inline_run = 0u;
            return SoftwarePrimitive();
        }
        let slot = inline_run % SOFTWARE_CORNERS;
        inline_run++;
        if SOFTWARE_INLINE_STRIP {
            inline_shade(raw, slot, instance);
            if inline_run < SOFTWARE_CORNERS { return SoftwarePrimitive(); }
            inline_set_order(inline_run - SOFTWARE_CORNERS);
        } else {
            inline_indexes[slot] = raw;
            if inline_run != SOFTWARE_CORNERS { return SoftwarePrimitive(); }
            for (var corner = 0u; corner < SOFTWARE_CORNERS; corner++) {
                inline_shade(inline_indexes[corner], corner, instance);
            }
            inline_run = 0u;
            inline_set_order(0u);
        }
        inline_current_id = inline_next_id;
        inline_next_id++;
    } else {
        inline_current_id = row;
        if SOFTWARE_INLINE_STRIP {
            let first = select(SOFTWARE_CORNERS - 1u, 0u, row == 0u);
            for (var corner = first; corner < SOFTWARE_CORNERS; corner++) {
                let raw = row + corner;
                inline_shade(raw, raw % SOFTWARE_CORNERS, instance);
            }
            inline_set_order(row);
        } else {
            inline_set_order(0u);
            for (var corner = 0u; corner < SOFTWARE_CORNERS; corner++) {
                inline_shade(row * SOFTWARE_CORNERS + corner, corner, instance);
            }
        }
    }
    inline_emitted = true;
    return software_build_primitive(row);
}


fn software_raster_begin(row: u32, instance: u32) -> u32 {
    if !software_wireframe() { return 1u; }
    let triangle = inline_build_primitive(row, instance);
    if triangle.lengths.x == 0u { return 0u; }
    inline_edges = wireframe_edges(triangle);
    return 3u;
}

fn software_raster_primitive(item: u32, row: u32, instance: u32, subprimitive: u32) -> SoftwarePrimitive {
    if software_wireframe() { return inline_edges[subprimitive]; }
    return inline_build_primitive(row, instance);
}
