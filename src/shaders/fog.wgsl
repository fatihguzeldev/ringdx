override apply_fog: bool = false;
fn fog_factor(mode: u32, distance: f32) -> f32 {
    let p = draw_parameters.fog_params;
    let density = distance * p.z;
    switch mode {
        case 1u: { return clamp(exp(-density), 0.0, 1.0); }
        case 2u: { return exp(-density * density); }
        case 3u: {
            if (p.y == p.x) { return select(0.0, 1.0, distance <= p.y); }
            return clamp((p.y - distance) / (p.y - p.x), 0.0, 1.0);
        }
        default: { return 1.0; }
    }
}
