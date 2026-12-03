@group(0) @binding(0) var<storage, read> capture: CaptureState;
@group(0) @binding(1) var<storage, read_write> totals: array<u32>;
@group(0) @binding(2) var<uniform> params: vec4u;

fn sum_count(first: vec2u, second: vec2u) -> vec2u {
    let sum = first + second;
    return vec2u(sum.x, sum.y + u32(sum.x < first.x));
}

fn add_count(offset: u32, count: vec2u) {
    let before = totals[offset];
    let sum = before + count.x;
    totals[offset] = sum;
    totals[offset + 1u] += count.y + u32(sum < before);
}

fn stream_selected(stream: u32) -> bool {
    return params.x == 4u || params.x == stream;
}

@compute @workgroup_size(1)
fn accumulate_statistics() {
    var written = vec2u();
    var needed = vec2u();
    for (var stream = 0u; stream < 4u; stream++) {
        if stream_selected(stream) {
            written = sum_count(written, capture.written[stream]);
            needed = sum_count(needed, capture.needed[stream]);
        }
    }
    add_count(0u, written);
    add_count(2u, needed);
}

@compute @workgroup_size(1)
fn accumulate_overflow() {
    for (var stream = 0u; stream < 4u; stream++) {
        if stream_selected(stream) && any(capture.written[stream] != capture.needed[stream]) {
            totals[0] = 1u;
            break;
        }
    }
}

@compute @workgroup_size(1)
fn accumulate_pipeline() {
    for (var i = 0u; i < 10u; i++) {
        add_count(i * 2u, capture.statistics[i]);
    }
}
