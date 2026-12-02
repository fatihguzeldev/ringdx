@group(0) @binding(0) var<storage, read> words: array<u32>;
struct DepthBridgeShape {
    size: vec4<u32>,
    origin: vec4<u32>,
}
@group(0) @binding(1) var<uniform> shape: DepthBridgeShape;
override STENCIL_BIT: u32 = 0u;

@vertex
fn screen(@builtin(vertex_index) vertex: u32) -> @builtin(position) vec4<f32> {
    let corners = array(vec2f(-1., -1.), vec2f(-1., 3.), vec2f(3., -1.));
    return vec4<f32>(corners[vertex], 0.0, 1.0);
}

fn word_index(position: vec4<f32>, sample: u32) -> u32 {
    let pixel = vec2<u32>(position.xy);
    let size = shape.size;
    return ((pixel.x + (pixel.y - shape.origin.x) * size.x) * size.z + sample) * size.w;
}

@fragment
fn write_depth(@builtin(position) position: vec4<f32>SAMPLE_INPUT) -> @builtin(frag_depth) f32 {
    let raw = words[word_index(position, SAMPLE_INDEX)];
    return DECODE_DEPTH;
}

@fragment
fn write_stencil(@builtin(position) position: vec4<f32>SAMPLE_INPUT) {
    let index = word_index(position, SAMPLE_INDEX);
    let stride = shape.size.w;
    let stencil = select(words[index] >> 24u, words[index + stride - 1u], stride == 2u);
    if (stencil & STENCIL_BIT) == 0u { discard; }
}
