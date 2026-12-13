//! A mesh dispatch writes ordinary indexed indirect records. The
//! guest IA bindings stay untouched across the internal compute and draw.
use super::*;

mod indirect;
mod window;
use window::Window;

pub(super) struct Producer {
    pub parent: Option<dxbc::Amplification>,
    pub resources: Vec<dxbc::MeshResource>,
    pub shader: Rc<dxbc::ComputeShader>,
    pub expansion: Option<modern::MeshPrimitiveLayout>,
    pub vertex_bytes: u32,
    pub index_bytes: u32,
    pub stride: u32,
}

pub(super) struct Output {
    vertices: BufferMemory,
    indices: BufferMemory,
    arguments: BufferMemory,
    stride: u32,
}

impl Producer {
    fn capacity(&self, limit: u64) -> Result<u32> {
        let largest = self.vertex_bytes.max(self.index_bytes).max(20);
        let n = (limit / u64::from(largest)).min(65535) as u32;
        (n != 0).then_some(n).ok_or(Error::UNSUPPORTED)
    }
}

impl Output {
    fn new(mesh: &Producer, groups: u32) -> Self {
        Self {
            vertices: BufferMemory::zeroed(mesh.vertex_bytes * groups),
            indices: BufferMemory::zeroed(mesh.index_bytes * groups),
            arguments: BufferMemory::zeroed(20 * groups),
            stride: mesh.stride,
        }
    }

    fn buffers(&self) -> [&BufferMemory; 3] {
        [&self.vertices, &self.indices, &self.arguments]
    }

    fn reset(&self, renderer: &mut impl Renderer) -> Result<()> {
        // A group which skips SetMeshOutputCounts must retire no draw.
        renderer.clear_modern_buffer(&self.arguments, 0..self.arguments.size(), 0, None)?;
        Ok(())
    }

    pub(super) fn streams(&self) -> ([Option<VertexStream>; 32], Option<IndexBuffer>) {
        let mut streams = [const { None }; 32];
        streams[0] = Some(VertexStream {
            slot: 0,
            data: BufferData::Device(self.vertices.clone()),
            byte_offset: 0,
            stride: self.stride,
            per_instance: false,
        });
        let index = IndexBuffer {
            data: BufferData::Device(self.indices.clone()),
            byte_offset: 0,
            format: IndexWidth::U32,
        };
        (streams, Some(index))
    }
}

impl CommandList {
    pub fn dispatch_mesh(&mut self, groups: [u32; 3]) {
        self.record(
            if self.graphics()
                && groups.iter().all(|&v| v <= 65535)
                && groups.into_iter().map(u64::from).product::<u64>() <= 1 << 22
            {
                Ok(Command::DispatchMesh(groups))
            } else {
                Err(Error::INVALID_ARGUMENT)
            },
        );
    }
}

impl<'a> Graphics<'a> {
    pub(in crate::direct3d::d3d12) fn validate_mesh(
        &self,
        states: &mut GroupStates<'a>,
        renderer: &impl Renderer,
        groups: [u32; 3],
        queries: &super::super::queries::Active,
    ) -> Result<()> {
        let pipeline = self.pipeline.ok_or(Error::INVALID_ARGUMENT)?;
        let n = groups.into_iter().product::<u32>();
        if n != 0 {
            pipeline.shape(renderer, Some(groups))?;
        } else if pipeline.mesh.is_none() {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.validate_outputs(pipeline, states, n == 0, queries)
    }

    pub(in crate::direct3d::d3d12) fn mesh(
        &self,
        renderer: &mut impl Renderer,
        groups: [u32; 3],
        queries: &super::super::queries::Active,
    ) -> Result<()> {
        let n = groups.into_iter().product::<u32>();
        if n == 0 {
            return Ok(());
        }
        let pipeline = self.pipeline.ok_or(Error::INVALID_ARGUMENT)?;
        let mesh = pipeline.mesh.as_ref().ok_or(Error::INVALID_ARGUMENT)?;
        let shape = pipeline.shape(renderer, Some(groups))?;
        let capacity = shape.groups;
        let mut window = Window::new(mesh, shape);
        for first in (0..n).step_by(capacity as usize) {
            let live = capacity.min(n - first);
            let params = BufferMemory::new(
                [groups[0], groups[1], first, live]
                    .into_iter()
                    .flat_map(u32::to_le_bytes)
                    .collect(),
            );
            window.encode(
                renderer,
                self,
                &params,
                modern::DispatchGroups::Direct([live, 1, 1]),
                queries,
            )?;
        }
        Ok(())
    }

    fn retire(
        &self,
        renderer: &mut impl Renderer,
        queries: &super::super::queries::Active,
        output: &Output,
        constants: &BufferMemory,
        n: u32,
    ) -> Result<()> {
        let stream = CountedIndirect {
            source: &output.arguments,
            offset: 0,
            stride: 20,
            count: constants,
            count_offset: 12,
            first: 0,
            records: n,
            width: 20,
        };
        let draw = Draw {
            indexed: true,
            range: 0..0,
            instances: 0..0,
            base_vertex: 0,
        };
        self.encode_draw(
            renderer,
            &draw,
            Some(IndirectDraw::Stream(stream)),
            queries,
            Some(output),
        )
    }
}

impl GraphicsPipeline {
    pub(in crate::direct3d::d3d12) fn mesh_resources(
        &self,
    ) -> (&[dxbc::MeshResource], &[dxbc::MeshResource]) {
        let Some(mesh) = &self.mesh else {
            return (&[], &[]);
        };
        (
            mesh.parent
                .as_ref()
                .map_or(&[][..], |p| p.resources.as_slice()),
            &mesh.resources,
        )
    }

    pub(in crate::direct3d::d3d12) fn is_mesh(&self) -> bool {
        self.mesh.is_some()
    }
}

fn dispatch<const I: usize, const O: usize>(
    renderer: &mut impl Renderer,
    shader: &Rc<dxbc::ComputeShader>,
    constants: &BufferMemory,
    groups: modern::DispatchGroups<'_>,
    (reads, writes): ([&BufferMemory; I], [&BufferMemory; O]),
    queries: &super::super::queries::Active,
    (pipeline_statistics, guest): (&[BufferMemory], Option<&Bindings>),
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
    // Guest bindings start after the compiler's private prefix. Keep the
    // common prefix-only case on the stack, including replayed windows.
    fn combine<'a, T: Clone>(
        prefix: &'a [Option<T>],
        slots: Option<&[Option<T>]>,
    ) -> std::borrow::Cow<'a, [Option<T>]> {
        let Some(tail) = slots
            .and_then(|s| s.get(prefix.len()..))
            .filter(|s| !s.is_empty())
        else {
            return prefix.into();
        };
        std::borrow::Cow::Owned([prefix, tail].concat())
    }
    renderer.dispatch_modern(&modern::Dispatch {
        shader,
        predicate: queries.predicate.as_ref(),
        groups,
        pipeline_statistics,
        constants: &combine(
            &[Some(constants.clone())],
            guest.map(|g| g.constants.as_slice()),
        ),
        shader_resources: &combine(&reads.map(view), guest.map(|g| g.reads.as_slice())),
        unordered_access: &combine(&writes.map(view), guest.map(|g| g.writes.as_slice())),
        storage_textures: &[],
        textures: &[],
        samplers: &[],
    })?;
    Ok(())
}
