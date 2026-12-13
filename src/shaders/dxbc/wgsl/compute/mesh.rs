//! Reuse the mesh compute program in the ordered raster workgroup. Each
//! invocation sees group zero in physical scratch and its original child ID.
use super::{StorageAccess, StorageKind, emit_access, emit_compute_body};
use crate::shaders::dxbc::{ComputeShader, PixelBufferArena, Shader};
use std::{fmt::Write, rc::Rc};

#[derive(Clone, Debug)]
pub(crate) struct ResidentMesh {
    compute: Rc<ComputeShader>,
    words: [u32; 3],
    stride: u32,
}

impl ResidentMesh {
    pub(crate) fn new(
        compute: &Rc<ComputeShader>,
        vertex_bytes: u32,
        stride: u32,
        index_bytes: u32,
    ) -> Option<Self> {
        let program = &compute.variant_program.as_ref()?.program;
        // Three private output buffers and at most two raw inputs (the
        // parent payload and the child ID). Guest descriptors are separate.
        if !program.constants.is_empty()
            || !program.textures.is_empty()
            || !program.storage_textures.is_empty()
            || program.schedule_fences
            || !program.uniform_controls.is_empty()
            || program.storage.iter().any(|s| {
                !matches!(s.kind, StorageKind::Raw)
                    || match s.access {
                        StorageAccess::ReadOnly => s.slot >= 2,
                        StorageAccess::ReadWrite => s.slot >= 3,
                    }
            })
        {
            return None;
        }
        let words = [vertex_bytes / 4, index_bytes / 4, 5];
        if words.contains(&0) || words.into_iter().sum::<u32>() + program.shared_words > 2048 {
            return None;
        }
        Some(Self {
            compute: compute.clone(),
            stride,
            words,
        })
    }

    pub(crate) fn lanes(&self) -> u32 {
        self.compute.workgroup_size().into_iter().product()
    }

    pub(crate) fn fragment(
        &self,
        pixel: &Shader,
        vertex: &Shader,
        buffers: [PixelBufferArena; 2],
        constants: u32,
    ) -> String {
        let shader = self.compute.variant_program.as_ref().unwrap();
        let mut source = super::super::software_fragment::emit_software_fragment_with_stages(
            pixel,
            buffers[1],
            constants,
            Some((vertex, buffers[0])),
            &[pixel, vertex, shader],
        );
        writeln!(source, "const MESH_VERTEX_WORDS = {}u;", self.stride / 4).unwrap();
        self.emit_group(&mut source);
        source
    }

    fn emit_group(&self, source: &mut String) {
        let shader = self.compute.variant_program.as_ref().unwrap();
        let atomics = super::atomic::uses(shader);
        super::emit_shared(source, shader, &atomics, false);
        let names = ["mesh_vertices", "mesh_indices", "mesh_arguments"];
        for (name, words) in names.into_iter().zip(self.words) {
            writeln!(source, "var<workgroup> {name}: array<u32, {words}>;").unwrap();
        }
        source.push_str("var<private> mesh_child: vec4u;\n");
        for storage in &shader.program.storage {
            let binding = storage.binding();
            let slot = storage.slot as usize;
            match storage.access {
                StorageAccess::ReadWrite => emit_access(
                    source,
                    &binding.to_string(),
                    (names[slot], false),
                    &format!("vec2u(0u, {}u)", self.words[slot]),
                    StorageKind::Raw,
                    true,
                    false,
                ),
                StorageAccess::ReadOnly => {
                    // The mesh lowerer reads individual payload and ID words.
                    let word = if slot == 0 {
                        "mesh_parent_word(address >> 2u)"
                    } else {
                        "mesh_child[address >> 2u]"
                    };
                    writeln!(source, "fn cs_load{binding}(address:u32, offset:u32, mask:u32) -> vec4u {{ return vec4u({word}, 0u, 0u, 0u); }}").unwrap();
                }
            }
        }
        let [x, y, _] = self.compute.workgroup_size();
        writeln!(
            source,
            "fn mesh_group(cs_index: u32) {{
            let cs_group = vec3u(0u);
            let cs_local = vec3u(cs_index % {x}u, (cs_index / {x}u) % {y}u, cs_index / {}u);
            let cs_dispatch = cs_local;",
            x * y
        )
        .unwrap();
        // Logical child groups reuse this workgroup. Reset shared storage
        // cooperatively before the barrier that publishes the child arguments.
        let words = shader.program.shared_words;
        if words != 0 {
            let store = if atomics.contains_key(&None) {
                "atomicStore(&cs_shared[i], 0u);"
            } else {
                "cs_shared[i] = 0u;"
            };
            writeln!(
                source,
                "for (var i = cs_index; i < {words}u; i += {}u) {{ {store} }}",
                self.lanes()
            )
            .unwrap();
        }
        source.push_str("workgroupBarrier();\n");
        emit_compute_body(source, shader);
        source.push_str("}\n");
    }
}

#[test]
fn child_invocations_share_one_workgroup_window() {
    use crate::shaders::dxbc::{MeshShader, ResidentMesh};
    let mesh = MeshShader::parse(include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/support/dxil/fanout.ms.dxil"
    )))
    .unwrap();
    let compute = Rc::new(mesh.compute);
    let l = mesh.layout;
    let resident = ResidentMesh::new(
        &compute,
        l.stride * l.vertices,
        l.stride,
        l.index_words() * 4,
    )
    .unwrap();
    assert_eq!(resident.lanes(), 3);
    assert!(ResidentMesh::new(&compute, (2048 - 8) * 4, l.stride, 12).is_none());
    assert!(ResidentMesh::new(&compute, 16384, l.stride, 12).is_none());
    let mut source = resident.fragment(
        &Shader::empty_pixel(),
        &mesh.vertex,
        [PixelBufferArena::Direct; 2],
        0,
    );
    source.push_str(
        "fn mesh_parent_word(offset: u32) -> u32 { return offset; }
        @compute @workgroup_size(3) fn run(@builtin(local_invocation_index) i:u32) {
            mesh_child = vec4u(3u, 0u, 0u, 16u);
            mesh_group(i);
            workgroupBarrier();
            if i == 0u { _ = mesh_vertices[mesh_indices[0]]; }
        }",
    );
    let module = naga::front::wgsl::parse_str(&source)
        .unwrap_or_else(|e| panic!("{}", e.emit_to_string(&source)));
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .unwrap();
}
