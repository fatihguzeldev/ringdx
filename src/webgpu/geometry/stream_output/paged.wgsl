struct Params {
    window: vec4u,
    fields: vec4u,
}

@group(0) @binding(0) var<storage, read> capture: CaptureState;
@group(0) @binding(1) var<storage, read> beginning: vec2u;
@group(0) @binding(2) var<uniform> params: Params;
@group(0) @binding(3) var source: texture_2d_array<u32>;
@group(0) @binding(4) var<storage, read_write> destination: array<u32>;
@group(0) @binding(5) var<storage, read_write> commands: array<vec4u>;

fn written_range(start: u32, size: u32) -> vec2u {
    let first = max(start, beginning.x / 4u);
    let last = min(start + size, capture.cursors[params.window.z].x / 4u);
    return vec2u(first, max(first, last));
}

@compute @workgroup_size(SO_COPY_THREADS)
fn plan_writeback(@builtin(global_invocation_id) lane: vec3u) {
    if lane.x >= params.window.y { return; }
    let size = params.window.x;
    let range = written_range(lane.x * size, size);
    commands[lane.x] = vec4u((range.y - range.x + SO_COPY_THREADS - 1u) / SO_COPY_THREADS, 1u, 1u, 0u);
}

@compute @workgroup_size(SO_COPY_THREADS)
fn writeback(@builtin(global_invocation_id) lane: vec3u) {
    let range = written_range(params.window.x, params.window.y);
    let word = range.x + lane.x;
    if word >= range.y { return; }
    let vertex_field = (word - beginning.x / 4u) % params.window.w;
    if vertex_field >= 128u || (params.fields[vertex_field / 32u] & (1u << (vertex_field % 32u))) == 0u {
        return;
    }
    destination[word - params.window.x] = textureLoad(source, so_page_xy(word), so_page_layer(word), 0).x;
}
