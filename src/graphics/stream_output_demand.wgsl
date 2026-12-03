struct CaptureState {
    cursors: vec4u,
    written: vec2u,
    needed: vec2u,
    arguments: array<u32, 5>,
    statistics: array<vec2u, 4>,
}
