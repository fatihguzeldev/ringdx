struct Params {
    segments: vec4<u32>,
    raster: vec4<u32>,
    layer: vec4<u32>,
}

@group(0) @binding(0) var<storage, read> source: array<vec4<u32>>;
@group(0) @binding(1) var<storage, read> counts: array<u32>;
@group(0) @binding(2) var<storage, read_write> vertices: array<vec4<u32>>;
@group(0) @binding(3) var<uniform> params: Params;
@group(0) @binding(4) var<storage, read_write> local_prefix: array<u32>;
@group(0) @binding(5) var<storage, read_write> group_prefix: array<u32>;
@group(0) @binding(6) var<storage, read_write> draw_arguments: array<u32>;

var<workgroup> scan: array<u32, 64>;

fn raster_layer_matches(leading: u32) -> bool {
    if params.layer.x == 0u { return true; }
    let word = leading * (params.segments.z + 1u) + 1u + params.layer.z;
    let raw = source[word][params.layer.w];
    return select(raw, 0u, raw >= params.layer.x) == params.layer.y;
}

fn count_vertices(invocation: u32) -> u32 {
    let first = invocation * params.segments.y;
    let factor = params.segments.w;
    var strip = 0u;
    var count = 0u;
    let emitted = counts[invocation] & 0x7fffffffu;
    for (var vertex = 0u; vertex < emitted; vertex += 1u) {
        let record = source[(first + vertex) * (params.segments.z + 1u)];
        if record.y != params.raster.z {
            continue;
        }
        if record.x != 0u {
            strip = 0u;
        }
        strip += 1u;
        if strip >= factor && raster_layer_matches(first + vertex + 1u - factor) {
            count += factor;
        }
    }
    return count;
}

@compute @workgroup_size(64)
fn scan_group(
    @builtin(global_invocation_id) id: vec3<u32>,
    @builtin(local_invocation_index) lane: u32,
) {
    let invocation = id.x + id.y * params.raster.x;
    var count = 0u;
    if invocation < params.segments.x {
        count = count_vertices(invocation);
    }
    scan[lane] = count;
    workgroupBarrier();
    for (var step = 1u; step < 64u; step *= 2u) {
        var add = 0u;
        if lane >= step {
            add = scan[lane - step];
        }
        workgroupBarrier();
        scan[lane] += add;
        workgroupBarrier();
    }
    if invocation < params.segments.x {
        local_prefix[invocation] = scan[lane] - count;
    }
    if lane == 63u && invocation / 64u < params.raster.y {
        group_prefix[invocation / 64u] = scan[lane];
    }
}

@compute @workgroup_size(1)
fn scan_draw() {
    var total = 0u;
    for (var group = 0u; group < params.raster.y; group += 1u) {
        let end = total + group_prefix[group];
        group_prefix[group] = total;
        total = end;
    }
    draw_arguments[0] = total;
    draw_arguments[1] = 1u;
    draw_arguments[2] = 0u;
    draw_arguments[3] = 0u;
}

fn write_vertex(dst: u32, src: u32) {
    let stride = params.segments.z;
    let base = dst * stride;
    let source_base = src * (stride + 1u) + 1u;
    for (var reg = 0u; reg < stride; reg += 1u) {
        vertices[base + reg] = source[source_base + reg];
    }
}

@compute @workgroup_size(64)
fn expand(@builtin(global_invocation_id) id: vec3<u32>) {
    let invocation = id.x + id.y * params.raster.x;
    if invocation >= params.segments.x {
        return;
    }
    let first = invocation * params.segments.y;
    let factor = params.segments.w;
    var dst = local_prefix[invocation] + group_prefix[invocation / 64u];
    var strip = 0u;
    let emitted = counts[invocation] & 0x7fffffffu;
    for (var local = 0u; local < emitted; local += 1u) {
        let slot = first + local;
        let record = source[slot * (params.segments.z + 1u)];
        if record.y != params.raster.z {
            continue;
        }
        if record.x != 0u {
            strip = 0u;
        }
        strip += 1u;
        if strip < factor || !raster_layer_matches(slot + 1u - factor) {
            continue;
        }
        if factor == 3u {
            let odd = (strip & 1u) == 0u;
            write_vertex(dst, slot - 2u);
            write_vertex(dst + 1u, select(slot - 1u, slot, odd));
            write_vertex(dst + 2u, select(slot, slot - 1u, odd));
        } else {
            if factor == 2u {
                write_vertex(dst, slot - 1u);
            }
            write_vertex(dst + factor - 1u, slot);
        }
        dst += factor;
    }
}
