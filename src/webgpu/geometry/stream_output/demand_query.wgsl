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
    switch params.x {
        case 0u: {
            add_count(0u, capture.written);
            add_count(2u, capture.needed);
        }
        case 1u: { totals[0] |= u32(any(capture.written != capture.needed)); }
        default: {
            for (var i = 0u; i < 4u; i++) {
                add_count(i * 2u, capture.statistics[i]);
            }
            add_count(8u, capture.needed);
        }
    }
}
