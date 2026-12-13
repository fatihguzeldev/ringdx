//! A direct mesh dispatch writes ordinary indexed indirect records. The
//! guest IA bindings stay untouched across the internal compute and draw.
use super::*;

pub(super) struct Producer {
    pub parent: Option<dxbc::Amplification>,
    pub shader: Rc<dxbc::ComputeShader>,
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

impl Output {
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
        groups: [u32; 3],
        queries: &super::super::queries::Active,
    ) -> Result<()> {
        let pipeline = self.pipeline.ok_or(Error::INVALID_ARGUMENT)?;
        let mesh = pipeline.mesh.as_ref().ok_or(Error::INVALID_ARGUMENT)?;
        let n = groups.into_iter().product::<u32>();
        let limit = pipeline.device.buffer_limit().min(128 << 20);
        let children = if let Some(parent) = &mesh.parent {
            if u64::from(parent.stride) * u64::from(n) > limit {
                return Err(Error::UNSUPPORTED);
            }
            parent.capacity(groups).ok_or(Error::UNSUPPORTED)?
        } else {
            n
        };
        let largest = mesh.vertex_bytes.max(mesh.index_bytes).max(20);
        if u64::from(largest) * u64::from(children) > limit {
            return Err(Error::UNSUPPORTED);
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
        let mesh = self
            .pipeline
            .and_then(|s| s.mesh.as_ref())
            .ok_or(Error::INVALID_ARGUMENT)?;
        let dims = [groups[0], groups[1], groups[2], n];
        let constants = BufferMemory::new(dims.into_iter().flat_map(u32::to_le_bytes).collect());
        let (children, records) = if let Some(parent) = &mesh.parent {
            let payload = BufferMemory::zeroed(parent.stride * n);
            dispatch(
                renderer,
                &parent.compute,
                &constants,
                modern::DispatchGroups::Direct(groups),
                [&payload],
                queries,
            )?;
            (
                parent.capacity(groups).ok_or(Error::UNSUPPORTED)?,
                Some((payload, parent.stride)),
            )
        } else {
            (n, None)
        };
        if children == 0 {
            return Ok(());
        }
        // The scratch is reused only after the preceding parent's indexed
        // draws have consumed it. No amplification group is replayed.
        let output = Output {
            vertices: BufferMemory::zeroed(mesh.vertex_bytes * children),
            indices: BufferMemory::zeroed(mesh.index_bytes * children),
            arguments: BufferMemory::zeroed(20 * children),
            stride: mesh.stride,
        };
        let buffers = [&output.vertices, &output.indices, &output.arguments];
        if let Some((payload, stride)) = records {
            let params = BufferMemory::zeroed(stride);
            for parent in 0..n {
                renderer.copy_modern_buffer(&payload, parent * stride, &params, 0, stride)?;
                dispatch(
                    renderer,
                    &mesh.shader,
                    &params,
                    modern::DispatchGroups::Indirect {
                        buffer: &params,
                        offset: 0,
                    },
                    buffers,
                    queries,
                )?;
                self.retire(renderer, queries, &output, &params, children)?;
            }
            Ok(())
        } else {
            dispatch(
                renderer,
                &mesh.shader,
                &constants,
                modern::DispatchGroups::Direct(groups),
                buffers,
                queries,
            )?;
            self.retire(renderer, queries, &output, &constants, n)
        }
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
    pub(in crate::direct3d::d3d12) fn is_mesh(&self) -> bool {
        self.mesh.is_some()
    }
}

fn dispatch<const N: usize>(
    renderer: &mut impl Renderer,
    shader: &Rc<dxbc::ComputeShader>,
    constants: &BufferMemory,
    groups: modern::DispatchGroups<'_>,
    buffers: [&BufferMemory; N],
    queries: &super::super::queries::Active,
) -> Result<()> {
    let views = buffers.map(|buffer| {
        Some(modern::StorageView {
            buffer: buffer.clone(),
            size: buffer.size(),
            counter: None,
            typed_format: None,
            components: Default::default(),
            offset: 0,
        })
    });
    renderer.dispatch_modern(&modern::Dispatch {
        shader,
        predicate: queries.predicate.as_ref(),
        groups,
        pipeline_statistics: &[],
        constants: &[Some(constants.clone())],
        shader_resources: &[],
        unordered_access: &views,
        storage_textures: &[],
        textures: &[],
        samplers: &[],
    })?;
    Ok(())
}
