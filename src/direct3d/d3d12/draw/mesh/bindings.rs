//! Snapshot guest descriptors once per command. Only the private prefix
//! changes across output windows and indirect records.
use super::*;

#[derive(Default)]
pub(super) struct Slots<'a> {
    storage: Vec<Option<modern::StorageTexture<'a>>>,
    textures: &'a [Option<modern::TextureView>],
    samplers: &'a [Option<modern::SamplerBinding>],
    constants: Vec<Option<BufferMemory>>,
    reads: Vec<Option<modern::StorageView>>,
    writes: Vec<Option<modern::StorageView>>,
}

impl<'a> Slots<'a> {
    pub(super) fn new(views: Option<&'a Bindings>, shader: &dxbc::ComputeShader) -> Result<Self> {
        let Some(views) = views else {
            return Ok(Self::default());
        };
        Ok(Self {
            storage: views.storage_textures(shader.storage_textures())?,
            textures: &views.textures,
            samplers: &views.samplers,
            constants: views.constants.clone(),
            reads: views.reads.clone(),
            writes: views.writes.clone(),
        })
    }
}

fn with_prefix<'a, T>(slots: &'a mut [Option<T>], prefix: &'a mut [Option<T>]) -> &'a [Option<T>] {
    // No guest declaration in this register file. Use the stack directly.
    if slots.is_empty() {
        return prefix;
    }
    slots[..prefix.len()].swap_with_slice(prefix);
    slots
}

pub(super) fn dispatch<const I: usize, const O: usize>(
    renderer: &mut impl Renderer,
    shader: &Rc<dxbc::ComputeShader>,
    constants: &BufferMemory,
    groups: modern::DispatchGroups<'_>,
    (reads, writes): ([&BufferMemory; I], [&BufferMemory; O]),
    queries: &crate::direct3d::d3d12::queries::Active,
    (pipeline_statistics, guest): (&[BufferMemory], &mut Slots<'_>),
) -> Result<()> {
    let view = |buffer: &BufferMemory| {
        Some(modern::StorageView {
            buffer: buffer.clone(),
            size: buffer.size(),
            counter: None,
            typed_format: None,
            components: Default::default(),
            offset: 0,
        })
    };
    renderer.dispatch_modern(&modern::Dispatch {
        shader,
        predicate: queries.predicate.as_ref(),
        groups,
        pipeline_statistics,
        constants: with_prefix(&mut guest.constants, &mut [Some(constants.clone())]),
        shader_resources: with_prefix(&mut guest.reads, &mut reads.map(view)),
        unordered_access: with_prefix(&mut guest.writes, &mut writes.map(view)),
        storage_textures: &guest.storage,
        textures: guest.textures,
        samplers: guest.samplers,
    })?;
    Ok(())
}
