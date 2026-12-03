struct CaptureState {
    cursors: vec4u,
    written: array<vec2u, 4>,
    needed: array<vec2u, 4>,
    arguments: array<u32, 5>,
    statistics: array<vec2u, 10>,
}
