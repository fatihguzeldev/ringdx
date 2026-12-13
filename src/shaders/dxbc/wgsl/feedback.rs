use super::{Registers, StorageKind, compute, source_bits};
use crate::shaders::dxbc::{
    SamplerUse, TEXTURE_FEEDBACK_OFFSET, TEXTURE_VIEW_OFFSET, TextureUse,
    tokens::{
        Storage,
        feedback::{FeedbackWrite, Method},
    },
};
use std::fmt::Write;

pub(super) fn emit(result: &mut String, write: &FeedbackWrite, registers: Registers) {
    let StorageKind::Feedback { array, .. } = write.storage.kind else {
        unreachable!()
    };
    let binding = compute::shader_storage_label(registers.stage, Storage::External(write.storage));
    let sampler = SamplerUse::binding_for(registers.stage.resources(), write.sampler);
    let value = |src| format!("bitcast<vec4f>({})", source_bits(src, registers));
    let uv = value(write.uv);
    let coords = if array {
        format!("{uv}.xyz")
    } else {
        format!("vec3f({uv}.xy,0.0)")
    };
    let (dx, dy) = match write.method {
        Method::Level(_) => ("vec2f(0.0)".to_owned(), "vec2f(0.0)".to_owned()),
        Method::Grad(x, y) => (format!("{}.xy", value(x)), format!("{}.xy", value(y))),
        _ if registers.lane.is_some() => (
            "(dx_quad_values[1] - dx_quad_values[0]).xy".to_owned(),
            "(dx_quad_values[2] - dx_quad_values[0]).xy".to_owned(),
        ),
        _ => (format!("dpdx({uv}.xy)"), format!("dpdy({uv}.xy)")),
    };
    let bias = format!("dx_sampler_bias{sampler}");
    let level = match write.method {
        Method::Level(lod) => format!("{}.x", value(lod)),
        Method::Bias(extra) => format!("{bias} + {}.x", value(extra)),
        _ => bias,
    };
    let minimum = write.clamp.map_or_else(
        || "-3.402823e38".to_owned(),
        |src| format!("{}.x", value(src)),
    );
    let slot = registers.stage.resources().sampled_metadata_lane() * TextureUse::SLOTS
        + write.texture as usize;
    let word = |offset: usize| format!("dx_load_alpha[{}][{}]", offset + slot / 4, slot % 4);
    let view = word(TEXTURE_FEEDBACK_OFFSET);
    let resource_min = word(TEXTURE_VIEW_OFFSET);
    let explicit = matches!(write.method, Method::Level(_));
    writeln!(result,"dx_feedback{binding}({coords}, {dx}, {dy}, {level}, {explicit}, {minimum}, dx_sampler_settings{sampler}, {view}, bitcast<f32>({resource_min}));").unwrap();
}
