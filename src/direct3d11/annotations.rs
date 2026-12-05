use super::{ImmediateContext, Result};
use crate::graphics::{CommandAnnotation, Renderer};

pub(super) fn annotation_depth(depth: usize, annotation: &CommandAnnotation) -> Option<usize> {
    match annotation {
        CommandAnnotation::Begin { .. } => depth.checked_add(1),
        CommandAnnotation::End => depth.checked_sub(1),
        CommandAnnotation::Marker { .. } => Some(depth),
    }
}

impl ImmediateContext {
    pub(super) fn annotate(
        &self,
        renderer: &mut impl Renderer,
        annotation: &CommandAnnotation,
    ) -> Result<()> {
        let depth = &self.context_state().annotation_depth;
        if let Some(next) = annotation_depth(depth.get(), annotation) {
            self.0.dxgi_device().check_renderer(renderer)?;
            renderer
                .annotate_commands(annotation)
                .map_err(|error| self.0.render_error(error))?;
            depth.set(next);
        }
        Ok(())
    }
}
