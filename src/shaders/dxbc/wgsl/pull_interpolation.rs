use super::{Registers, lane, relative_index, source_bits};
use crate::shaders::dxbc::tokens::{Evaluation, Register, Source};

pub(super) fn evaluate(mode: Evaluation, source: &[Source], registers: Registers) -> String {
    if !registers.software_pixel {
        // The renderer selects software rasterization before preparing this pipeline.
        return source_bits(source[0], registers);
    }
    let location = match source[0].register {
        Register::Input(slot) => format!("{slot}u"),
        Register::RelativeInput(index) => relative_index(index, registers),
        _ => unreachable!(),
    };
    let context = registers.local("dx_interpolation");
    let position = match mode {
        Evaluation::Centroid => format!("{context}.centroid"),
        Evaluation::Sample => format!(
            "software_sample_location({context}.pixel / 256, software_coverage_samples(), {}.x)",
            source_bits(source[1], registers),
        ),
        Evaluation::Snapped => {
            let offset = source_bits(source[1], registers);
            format!(
                "{context}.pixel + ((bitcast<vec2i>(({offset}.xy & vec2u(15u)) << vec2u(28u)) >> vec2u(28u)) * 16)"
            )
        }
    };
    let swizzle: String = source[0].swizzle.into_iter().map(lane).collect();
    let values = registers.pixel_inputs();
    format!(
        "software_evaluate_input({context}, {location}, {position}, {values}[{location}]).{swizzle}"
    )
}
