@group(0) @binding(0) var passing: texture_2d<f32>;
@group(0) @binding(2) var passing_ms: texture_multisampled_2d<f32>;
@group(0) @binding(1) var<storage, read_write> total: atomic<u32>;
var<workgroup> local_counts: array<u32, 64>;

@compute @workgroup_size(8, 8)
fn reduce_samples(@builtin(global_invocation_id) pixel: vec3u,
                  @builtin(local_invocation_index) lane: u32) {
    var count = 0u;
    if all(pixel.xy < textureDimensions(passing)) {
        count = u32(textureLoad(passing, vec2i(pixel.xy), 0).r);
    }
    accumulate(lane, count);
}

@compute @workgroup_size(8, 8)
fn reduce_multisamples(@builtin(global_invocation_id) pixel: vec3u,
                       @builtin(local_invocation_index) lane: u32) {
    var count = 0u;
    if all(pixel.xy < textureDimensions(passing_ms)) {
        for (var s = 0u; s < textureNumSamples(passing_ms); s++) {
            count += u32(textureLoad(passing_ms, vec2i(pixel.xy), s).r);
        }
    }
    accumulate(lane, count);
}

fn accumulate(lane: u32, count: u32) {
    local_counts[lane] = count;
    workgroupBarrier();
    for (var offset = 32u; offset > 0u; offset >>= 1u) {
        if lane < offset {
            local_counts[lane] += local_counts[lane + offset];
        }
        workgroupBarrier();
    }
    if lane == 0u && local_counts[0] != 0u {
        let sum = local_counts[0];
        var previous = atomicLoad(&total);
        loop {
            let next = previous + min(0xffffffffu - previous, sum);
            let result = atomicCompareExchangeWeak(&total, previous, next);
            if result.exchanged { break; }
            previous = result.old_value;
        }
    }
}
