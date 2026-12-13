// One invocation owns a whole linear word, including any partial last word.
// A D24S8 write masks in one aspect while retaining the other.
struct PlaneCopy {
    extent: vec4u, // pixels, rows, packed-surface row, linear pitch in words
    plane: vec4u,  // aspect word, value mask, shift, words per sample
    config: vec4u, // pixels per linear word, to image, linear start, reserved
}
@group(0) @binding(0) var<storage, read_write> samples: array<u32>;
@group(0) @binding(1) var<storage, read_write> linear: array<u32>;
@group(0) @binding(2) var<uniform> p: PlaneCopy;

@compute @workgroup_size(8, 8)
fn transfer(@builtin(global_invocation_id) id: vec3u) {
    let first = id.x * p.config.x;
    if first >= p.extent.x || id.y >= p.extent.y { return; }
    let cell = p.config.z + id.y * p.extent.w + id.x;
    var word = linear[cell];
    let bits = 32u / p.config.x;
    for (var i = 0u; i < min(p.config.x, p.extent.x - first); i++) {
        let pixel = (p.extent.z + id.y) * p.extent.x + first + i;
        let index = pixel * p.plane.w + p.plane.x;
        let shift = i * bits;
        if p.config.y != 0u {
            let value = (word >> shift) & p.plane.y;
            let retained = samples[index] & ~(p.plane.y << p.plane.z);
            samples[index] = retained | (value << p.plane.z);
        } else {
            let value = (samples[index] >> p.plane.z) & p.plane.y;
            let mask = 0xffffffffu >> (32u - bits);
            word = (word & ~(mask << shift)) | (value << shift);
        }
    }
    if p.config.y == 0u { linear[cell] = word; }
}
