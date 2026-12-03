struct CaptureState {
    cursors: vec4u,
    written: vec2u,
    needed: vec2u,
}

@group(0) @binding(0) var<storage, read> capture: CaptureState;
@group(0) @binding(1) var<storage, read_write> totals: array<u32>;
@group(0) @binding(2) var<uniform> params: vec4u;

fn add_count(offset: u32, count: vec2u) {
    let before = totals[offset];
    let sum = before + count.x;
    totals[offset] = sum;
    totals[offset + 1u] += count.y + u32(sum < before);
}

@compute @workgroup_size(1)
fn accumulate_capture() {
    if params.x != 0u {
        totals[0] |= u32(any(capture.written != capture.needed));
    } else {
        add_count(0u, capture.written);
        add_count(2u, capture.needed);
    }
}
