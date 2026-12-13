use super::super::{Renderer, Result, compute::stage_buffers};
use crate::{
    graphics::{
        RenderError, TypedFormat,
        modern::{Draw, StorageView, WeakBufferMemory},
    },
    shaders::dxbc::{BUFFER_SRV_SLOTS, StorageUse, raster_srv_binding},
};

pub(super) fn bindings(stage: usize) -> [u32; 2] {
    [
        raster_srv_binding(stage, 0),
        raster_srv_binding(stage, BUFFER_SRV_SLOTS as u32),
    ]
}

pub(super) fn layout(
    entries: &mut Vec<wgpu::BindGroupLayoutEntry>,
    declarations: [&[StorageUse]; 2],
) {
    for (stage, (declarations, visibility)) in declarations
        .into_iter()
        .zip([wgpu::ShaderStages::VERTEX, wgpu::ShaderStages::FRAGMENT])
        .enumerate()
    {
        stage_buffers::extend_layout(entries, declarations, bindings(stage), visibility);
    }
}

pub(super) struct View {
    owner: WeakBufferMemory,
    range: [u32; 2],
    id: u64,
    format: Option<TypedFormat>,
    components: crate::graphics::modern::ComponentMapping,
}

pub(super) fn snapshot(
    declarations: &[StorageUse],
    views: &[Option<StorageView>],
) -> Vec<Option<View>> {
    declarations
        .iter()
        .map(|declaration| {
            let view = views.get(declaration.slot as usize)?.as_ref()?;
            Some(View {
                owner: view.buffer.downgrade(),
                range: [view.offset, view.size],
                id: view.buffer.id(),
                format: view.typed_format,
                components: view.components,
            })
        })
        .collect()
}

pub(super) fn matches(
    cached: &[Option<View>],
    declarations: &[StorageUse],
    views: &[Option<StorageView>],
) -> bool {
    cached.len() == declarations.len()
        && cached
            .iter()
            .zip(declarations)
            .all(|(cached, declaration)| {
                match (
                    cached,
                    views
                        .get(declaration.slot as usize)
                        .and_then(Option::as_ref),
                ) {
                    (Some(previous), Some(view)) => {
                        previous.id == view.buffer.id()
                            && previous.range == [view.offset, view.size]
                            && previous.format == view.typed_format
                            && previous.components == view.components
                            && previous.owner.is_live()
                    }
                    (None, None) => true,
                    _ => false,
                }
            })
}

impl Renderer {
    pub(in crate::webgpu) fn prepare_raster_buffer_srvs(
        &mut self,
        draw: &Draw<'_>,
        stages: std::ops::Range<usize>,
    ) -> Result<()> {
        for stage in stages {
            let declarations = &draw.pipeline.buffer_srvs[stage];
            if declarations.is_empty() {
                continue;
            }
            if bindings(stage)[1] >= self.limits.max_bindings_per_bind_group
                || (BUFFER_SRV_SLOTS * 16) as u64 > self.limits.max_uniform_buffer_binding_size
            {
                return Err(RenderError::Unsupported);
            }
            for declaration in declarations {
                if let Some(view) = draw.buffer_srvs[stage]
                    .get(declaration.slot as usize)
                    .and_then(Option::as_ref)
                {
                    self.realize_buffer_memory(&view.buffer)?;
                }
            }
        }
        Ok(())
    }
}
