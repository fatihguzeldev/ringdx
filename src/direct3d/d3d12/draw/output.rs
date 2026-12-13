use super::*;
use crate::graphics::{
    BlendFactor,
    modern::{COLOR_TARGET_SLOTS, ColorOutput, LineRasterization},
    programmable::{ConservativeRasterizationMode, FillMode, Raster},
};

pub(crate) struct OutputState {
    pub strip_cut: Option<IndexWidth>,
    pub formats: Vec<PixelFormat>,
    pub depth: Option<PixelFormat>,
    pub sampling: modern::Sampling,
    pub raster: Raster,
    pub outputs: [ColorOutput; COLOR_TARGET_SLOTS],
    pub alpha_to_coverage: bool,
    pub bias_slope: f32,
    pub bias_clamp: f32,
    pub depth_clip: bool,
    pub front_ccw: bool,
    pub lines: LineRasterization,
}

impl OutputState {
    pub(super) fn validate(
        &self,
        device: &Device,
        pipeline: &modern::Pipeline,
        pixel: Option<&dxbc::Shader>,
    ) -> Result<()> {
        if self.formats.len() > COLOR_TARGET_SLOTS
            || self.sampling.count == 0
            || !self.sampling.count.is_power_of_two()
            || !self.bias_clamp.is_finite()
            || !self.bias_slope.is_finite()
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        if self.formats.len() > device.limits().render_targets as usize
            || !matches!(self.sampling.count, 1 | 2 | 4 | 8 | 16)
        {
            return Err(Error::UNSUPPORTED);
        }
        if self.raster.conservative == ConservativeRasterizationMode::On {
            if self.raster.fill != FillMode::Solid
                || !matches!(
                    pipeline.topology(),
                    Assembly::Triangles | Assembly::TriangleStrip
                )
            {
                return Err(Error::INVALID_ARGUMENT);
            }
            if device.raster_capabilities().conservative_rasterization_tier == 0 {
                return Err(Error::UNSUPPORTED);
            }
        } else if pixel.is_some_and(dxbc::Shader::reads_inner_coverage) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let forced = self.raster.forced_sample_count;
        let caps = device.qualification();
        if forced != 0 && !caps.forced_sampling
            || self.raster.logic_op.is_some() && !caps.output_logic
        {
            return Err(Error::UNSUPPORTED);
        }
        if forced != 0
            && (!matches!(forced, 1 | 4 | 8 | 16)
                // A single forced center can broadcast to an MSAA target.
                // SV_Coverage alone does not request sample-frequency shading.
                || forced > 1 && self.sampling.count != 1 && !self.formats.is_empty()
                || self.depth.is_some()
                || pipeline.writes_depth
                || pixel.is_some_and(dxbc::Shader::sample_frequency))
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        if self.outputs[0].uses_second_source() {
            let [first, second, others @ ..] = pipeline.pixel_target_components();
            if first != Some(ComponentType::Float)
                || second != first
                || others.iter().any(Option::is_some)
                || self.formats.len() != 1
            {
                return Err(Error::INVALID_ARGUMENT);
            }
        }
        for (i, &format) in self.formats.iter().enumerate() {
            let output = self.outputs[i];
            if format.is_depth() || output.write_mask > 15 || i != 0 && output.uses_second_source()
            {
                return Err(Error::INVALID_ARGUMENT);
            }
            if let Some([rgb, alpha]) = output.blend {
                use BlendFactor::*;
                if matches!(rgb.destination, SrcAlphaSat)
                    || [alpha.source, alpha.destination].into_iter().any(|v| {
                        matches!(
                            v,
                            SrcAlphaSat
                                | SrcColor
                                | InvSrcColor
                                | DstColor
                                | InvDstColor
                                | Src1Color
                                | InvSrc1Color
                        )
                    })
                {
                    return Err(Error::INVALID_ARGUMENT);
                }
            }
            let support = device.texture_support(format);
            let base = matches!(format, PixelFormat::Abgr8888 | PixelFormat::Argb8888);
            if !base && (!support.render_target || output.blend.is_some() && !support.blendable) {
                return Err(Error::UNSUPPORTED);
            }
            if let Some(component) = pipeline.pixel_target_components[i] {
                let expected = match format {
                    PixelFormat::Typed(f) if f.is_integer() => {
                        f.buffer_view().ok_or(Error::UNSUPPORTED)?.component
                    }
                    _ => ComponentType::Float,
                };
                if expected != component {
                    return Err(Error::INVALID_ARGUMENT);
                }
            }
        }
        if let Some(depth) = self.depth {
            if !depth.attachment_depth() || self.raster.stencil.is_some() && !depth.has_stencil() {
                return Err(Error::INVALID_ARGUMENT);
            }
            if !device.texture_support(depth).depth_stencil {
                return Err(Error::UNSUPPORTED);
            }
        }
        for &format in self.formats.iter().chain(&self.depth) {
            let support = device.texture_support(format);
            if !support.supports_attachment_count(self.sampling.count) {
                return Err(Error::UNSUPPORTED);
            }
        }
        Ok(())
    }

    pub(super) fn matches(
        &self,
        colors: &[Attachment],
        depth: Option<&Attachment>,
        scope: AttachmentScope,
    ) -> bool {
        let matches = |v: &Attachment| {
            v.image().sample_count() == self.sampling.count
                && v.sample_pattern() == self.sampling.pattern
        };
        // A pass packs only raster-bound surfaces into the leading PSO
        // slots. Unused trailing RTV formats have no corresponding image.
        let count = match scope {
            AttachmentScope::Explicit => colors.len() == self.formats.len(),
            AttachmentScope::Pass { .. } => colors.len() <= self.formats.len(),
        };
        count
            && colors.iter().zip(&self.formats).all(|(v, f)| {
                let pixel = v
                    .buffer()
                    .map_or_else(|| v.image().format(), BufferRenderTarget::pixel_format);
                pixel == *f && matches(v)
            })
            && depth.map(|v| v.image().format()) == self.depth
            && depth.is_none_or(matches)
    }
}
