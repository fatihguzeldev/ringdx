//! A mesh group writes to disjoint vertex and index slices and publishes
//! one indexed indirect record. Retirement follows logical grid order.
use super::super::{Profile, metadata::Metadata, signature::Signature};
use super::{Body, Record, Result, Signatures, Value, Values, function, invalid};
use crate::shaders::dxbc::{
    BindingModel, ComputeShader, Shader, SystemValue,
    container::{Chunk, Parts},
};

mod resources;
pub(crate) use resources::MeshResource;
mod amplification;
pub(crate) use amplification::Amplification;
pub(in crate::shaders::dxbc::dxil) use amplification::{Bound, Fanout};

#[derive(Clone)]
pub(crate) struct MeshShader {
    pub resources: Vec<MeshResource>,
    pub compute: std::rc::Rc<ComputeShader>,
    pub payload_bytes: u32,
    pub vertex: Shader,
    pub layout: Layout,
}

#[derive(Clone, Copy)]
pub(crate) struct Layout {
    pub vertices: u32,
    pub primitives: u32,
    pub corners: u32,
    pub stride: u32,
    pub vertex_stride: u32,
    pub cull: bool,
}

impl Layout {
    pub fn expand(self) -> bool {
        self.stride != self.vertex_stride || self.cull
    }
    pub fn vertex_rows(self) -> u32 {
        self.vertices
            + u32::from(self.stride != self.vertex_stride) * self.primitives * (1 + self.corners)
    }
    pub fn index_words(self) -> u32 {
        self.primitives * (self.corners + u32::from(self.cull))
    }
}

#[derive(Clone, Copy)]
pub(in crate::shaders::dxbc::dxil) struct Outputs {
    layout: Layout,
    counts: Option<[Value; 2]>,
    count_slot: u32,
    broadcast: bool,
    group: Option<Value>,
}

fn uint(n: u32) -> Value {
    Value::Constant(n, false)
}

// The signature budget counts scalar attributes. Captured vertices also
// retain register padding which is private to the renderer.
fn within_limits(output: u64, payload: u64, shared: u64) -> bool {
    output <= 32 * 1024 && output + payload <= 47 * 1024 && shared + payload <= 28 * 1024
}

impl MeshShader {
    pub(crate) fn validate_pixel(bytes: &[u8]) -> Result<()> {
        if !bytes.is_empty() {
            let parts = Parts::parse(bytes)?;
            let Some((program, b"DXIL")) = parts.program else {
                return Err(invalid(0));
            };
            if program.word(0)? >> 16 != 0 {
                return Err(invalid(program.offset));
            }
        }
        Ok(())
    }

    pub(crate) fn parse(bytes: &[u8]) -> Result<Self> {
        let parts = Parts::parse(bytes)?;
        let (chunk, b"DXIL") = parts.program.ok_or_else(|| invalid(0))? else {
            return Err(invalid(0));
        };
        let (
            Profile {
                stage: 13,
                minor: 5,
            },
            records,
        ) = super::super::decode(chunk)?
        else {
            return Err(invalid(chunk.offset));
        };
        Self::lower_entry(&parts, &records, chunk.offset, None)
    }

    pub(in crate::shaders::dxbc::dxil) fn lower_entry(
        parts: &Parts<'_>,
        records: &[Record],
        at: usize,
        library: Option<&super::super::library::Entry>,
    ) -> Result<Self> {
        let bad = || invalid(at);
        let values = entry_values(records, at, library)?;
        let md = Metadata::new(records, &values.values, at)?;
        let [sig, resources, props] = entry(&md, "ms", library, at)?;
        let [dims, vs, ps, shape, payload] = *md.property(props, 9)? else {
            return Err(bad());
        };
        let payload_bytes = md.number(payload)?;
        if payload_bytes > 16384 || !payload_bytes.is_multiple_of(4) {
            return Err(bad());
        }
        let [0, outs, primitive] = *md.node(sig)? else {
            return Err(bad());
        };
        let mut slots = parts.output_signature()?;
        let attributes = parts.mesh_primitives()?;
        if !parts.input_signature()?.is_empty()
            || (primitive == 0) != attributes.is_empty()
            || slots.iter().any(|s| s.location >= 32)
            || !slots
                .iter()
                .any(|s| s.system_value == SystemValue::Position && s.mask == 15)
        {
            return Err(bad());
        }
        let output = Signature::declare(&md, outs, &slots, at, |_, _| Ok(()))?;
        let patch = if attributes.is_empty() {
            Signature::default()
        } else {
            Signature::declare(&md, primitive, &attributes, at, |_, mode| {
                if mode == 1 { Ok(()) } else { Err(bad()) }
            })?
        };
        let vertex_rows = 1 + slots.iter().map(|s| s.location).max().ok_or_else(bad)?;
        let components: u64 = slots.iter().map(|s| u64::from(s.mask.count_ones())).sum();
        let mut prim_components = 0;
        let mut cull = false;
        for mut input in attributes {
            if input.location == u32::MAX {
                if !input.semantic.eq_ignore_ascii_case("SV_CullPrimitive") || cull {
                    return Err(bad());
                }
                cull = true;
                continue;
            }
            prim_components += u64::from(input.mask.count_ones());
            input.location += vertex_rows;
            if input.location >= 32
                || slots.iter().any(|s| {
                    s.semantic_index == input.semantic_index
                        && s.semantic.eq_ignore_ascii_case(&input.semantic)
                })
            {
                return Err(bad());
            }
            slots.push(input);
        }
        let vertex = Shader::from_captured_outputs(&slots)?;
        let layout = Layout {
            cull,
            vertex_stride: vertex_rows * 16,
            vertices: md.number(vs)?,
            primitives: md.number(ps)?,
            corners: match md.number(shape)? {
                1 => 2,
                2 => 3,
                _ => return Err(bad()),
            },
            stride: 16 * (1 + slots.iter().map(|s| s.location).max().ok_or_else(bad)?),
        };
        let shared: u64 = values
            .shared
            .iter()
            .map(|&(_, words)| u64::from(words) * 4)
            .sum();
        if !(1..=256).contains(&layout.vertices)
            || !(1..=256).contains(&layout.primitives)
            || layout.stride > 32 * 16
            || !within_limits(
                components * 4 * u64::from(layout.vertices.next_multiple_of(32))
                    + prim_components * 4 * u64::from(layout.primitives.next_multiple_of(32)),
                u64::from(payload_bytes),
                shared,
            )
        {
            return Err(bad());
        }
        let (workgroup, mut words) = prologue(&md, dims, 1, 3, at)?;
        if payload_bytes != 0 {
            // Parent records at t0, ordered child IDs and offsets at t1.
            for slot in 0..2 {
                words.extend([0x0300_00a1, 0x0010_7000, slot]);
            }
        }
        let sig = Signatures {
            stage: 13,
            patch,
            payload_bytes,
            output,
            workgroup,
            threads: workgroup.into_iter().product(),
            mesh: Some(Outputs {
                layout,
                counts: None,
                count_slot: values.shared.len() as u32 + 1,
                broadcast: false,
                group: None,
            }),
            ..resources::declare(
                &md,
                resources,
                library.map(|_| &values.globals),
                &mut words,
                if payload_bytes == 0 { 0 } else { 2 },
                3,
                at,
            )?
        };
        let declarations = words.len();
        let sig = function(
            &mut words,
            sig,
            values,
            records,
            library.map_or(0, |e| e.body),
            false,
            at,
        )?;
        let outputs = sig.mesh.filter(|m| m.counts.is_some()).ok_or_else(bad)?;
        if outputs.broadcast {
            words.splice(
                declarations..declarations,
                [0x0400_009f, 0x0011_f000, outputs.count_slot, 8],
            );
        }
        let compute = compile(words, at)?;
        Ok(Self {
            compute: std::rc::Rc::new(compute),
            resources: sig.mesh_resources,
            payload_bytes,
            vertex,
            layout,
        })
    }
}

fn entry_values(
    records: &[Record],
    at: usize,
    library: Option<&super::super::library::Entry>,
) -> Result<Values> {
    match library {
        Some(entry) => Values::library(records, at, entry.body, entry.count),
        None => Values::parse(records, at, 0, 1),
    }
}
fn entry(
    md: &Metadata<'_>,
    expected: &str,
    library: Option<&super::super::library::Entry>,
    at: usize,
) -> Result<[u64; 3]> {
    let bad = || invalid(at);
    let [kind, major, minor] = *md.named("dx.shaderModel")? else {
        return Err(bad());
    };
    let [v, m] = *md.named("dx.version")? else {
        return Err(bad());
    };
    let [entry, _, sig, resources, props] = match library {
        Some(e) => e.metadata,
        None => md.named("dx.entryPoints")?.try_into().map_err(|_| bad())?,
    };
    if md.text(kind)? != if library.is_some() { "lib" } else { expected }
        || [
            md.number(major)?,
            md.number(minor)?,
            md.number(v)?,
            md.number(m)?,
        ] != [6, 5, 1, 5]
        || !matches!(md.value(entry)?, Value::Function { body: Some(index), .. } if index == library.map_or(0,|e| e.body))
    {
        return Err(bad());
    }
    Ok([sig, resources, props])
}
fn prologue(
    md: &Metadata<'_>,
    dims: u64,
    constants: u32,
    outputs: u32,
    at: usize,
) -> Result<([u32; 3], Vec<u32>)> {
    let bad = || invalid(at);
    let [x, y, z] = *md.node(dims)? else {
        return Err(bad());
    };
    let size = [md.number(x)?, md.number(y)?, md.number(z)?];
    size.into_iter()
        .try_fold(1u32, u32::checked_mul)
        .filter(|n| (1..=128).contains(n))
        .ok_or_else(bad)?;
    let mut words = vec![0x50050, 0, 0x0400_009b];
    words.extend(size);
    words.extend([0x0400_0059, 0x0020_8e46, 0, constants]);
    for slot in 0..outputs {
        words.extend([0x0300_009d, 0x0011_e000, slot]);
    }
    Ok((size, words))
}
fn compile(mut words: Vec<u32>, at: usize) -> Result<ComputeShader> {
    words[1] = words.len() as u32;
    let bytes = words
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect::<Vec<_>>();
    let compute = ComputeShader::from_program(
        Chunk {
            bytes: &bytes,
            offset: at,
        },
        None,
        // Guest handles have already been relocated around private resources.
        BindingModel::Linked,
    )?;
    Ok(compute)
}

fn group(lane: u32) -> Value {
    Value::Scalar {
        file: 33,
        index: 0,
        lane,
        float: false,
    }
}

fn dim(lane: u32) -> Value {
    Value::Vertex {
        file: 8,
        vertex: 0,
        index: 0,
        lane,
        float: false,
    }
}

impl Body {
    fn child_word(&mut self, lane: u32) -> Result<Value> {
        self.thread_mask[1] |= 16;
        let byte = self.scalar(35, &[group(0), uint(16), uint(lane * 4)], false)?;
        self.raw_load(0x0010_7006, 1, byte, false)
    }

    pub(super) fn payload_word(&mut self, field: u32, float: bool) -> Result<Value> {
        let base = self.child_word(3)?;
        let byte = self.binary(0, [base, uint(field * 4)])?;
        self.raw_load(0x0010_7006, 0, byte, float)
    }

    // Flat physical groups keep scratch addresses local. Top-level shaders
    // recover their source grid; amplified groups get IDs from the GPU scan.
    pub(super) fn window_id(&mut self, lane: u32, thread: bool) -> Result<Value> {
        self.thread_mask[1] |= 16;
        let mut id = if self.sig.stage == 13 && self.sig.payload_bytes != 0 {
            self.child_word(lane)?
        } else {
            let mut id = self.binary(0, [group(0), dim(2)])?;
            for axis in 0..lane {
                id = self.binary(3, [id, dim(axis)])?;
            }
            if lane < 2 {
                id = self.binary(5, [id, dim(lane)])?;
            }
            if self.sig.stage == 14 {
                self.track_bound(id, Some(lane as usize), 0);
            }
            id
        };
        if thread {
            let size = self.sig.workgroup[lane as usize];
            self.thread_mask[2] |= 16 << lane;
            let local = Value::Scalar {
                file: 34,
                index: 0,
                lane,
                float: false,
            };
            id = self.scalar(35, &[id, uint(size), local], false)?;
        }
        Ok(id)
    }

    fn group_linear(&mut self) -> Value {
        self.thread_mask[3] |= 16;
        self.thread_mask[1] |= 16;
        group(0)
    }

    fn mesh_store(&mut self, slot: u32, address: Value, v: Value) -> Result<()> {
        self.instruction(166, &[0x0011_e012, slot], &[address, v])
    }

    pub(super) fn mesh_output(&mut self, op: u32, name: &str, args: &[Value]) -> Result<()> {
        let at = self.at;
        let bad = || invalid(at);
        let mesh = self.sig.mesh.ok_or_else(bad)?;
        let l = mesh.layout;
        let stride = l.index_words();
        match (op, name, args) {
            (168, "setMeshOutputCounts", &[vertices, primitives]) if mesh.counts.is_none() => {
                if vertices.float(at)? || primitives.float(at)? {
                    return Err(bad());
                }
                let broadcast = self.sig.threads > 1
                    && !matches!(
                        (vertices, primitives),
                        (Value::Constant(..), Value::Constant(..))
                    );
                let linear = self.group_linear();
                let vertices = self.scalar(84, &[vertices, uint(l.vertices)], false)?;
                let primitives = self.scalar(84, &[primitives, uint(l.primitives)], false)?;
                let lane = Value::Scalar {
                    file: 36,
                    index: 0,
                    lane: 0,
                    float: false,
                };
                self.instruction(31, &[], &[lane])?;
                let n = self.binary(2, [primitives, uint(l.corners)])?;
                let first = self.binary(2, [linear, uint(stride)])?;
                let base = self.binary(2, [linear, uint(l.vertex_rows())])?;
                for (i, v) in [n, uint(1), first, base, uint(0)].into_iter().enumerate() {
                    let address =
                        self.scalar(35, &[linear, uint(20), uint(i as u32 * 4)], false)?;
                    self.mesh_store(2, address, v)?;
                }
                // SetMeshOutputCounts is uniform control flow. The first
                // lane's arguments govern every subsequent vertex/index store.
                let mut counts = [vertices, primitives];
                if broadcast {
                    for (i, &v) in counts.iter().enumerate() {
                        self.instruction(
                            166,
                            &[0x0011_f012, mesh.count_slot],
                            &[uint(i as u32 * 4), v],
                        )?;
                    }
                }
                self.code.push(0x0100_0015);
                if broadcast {
                    self.code.push(0x0100_18be);
                    counts = [
                        self.shared_load(mesh.count_slot, uint(0), false)?,
                        self.shared_load(mesh.count_slot, uint(4), false)?,
                    ];
                }
                self.sig.mesh = Some(Outputs {
                    counts: Some(counts),
                    group: Some(linear),
                    broadcast,
                    ..mesh
                });
                return Ok(());
            }
            (171, "storeVertexOutput.f32" | "storeVertexOutput.i32", &[id, row, col, v, index]) => {
                let (location, lane, float) = self.sig.output.location(id, row, col, at)?;
                if float != v.float(at)? || float != name.ends_with("f32") || index.float(at)? {
                    return Err(bad());
                }
                let [vertices, _] = mesh.counts.ok_or_else(bad)?;
                let active = self.compare(36, [index, vertices])?;
                self.instruction(31 | 1 << 18, &[], &[active])?;
                let vertex = self.scalar(
                    35,
                    &[mesh.group.ok_or_else(bad)?, uint(l.vertex_rows()), index],
                    false,
                )?;
                let dst = self.scalar(
                    35,
                    &[vertex, uint(l.stride), uint(location * 16 + lane * 4)],
                    false,
                )?;
                self.mesh_store(0, dst, v)?;
            }
            (
                172,
                "storePrimitiveOutput.f32" | "storePrimitiveOutput.i32",
                &[id, row, col, v, index],
            ) => {
                let [_, primitives] = mesh.counts.ok_or_else(bad)?;
                let active = self.compare(36, [index, primitives])?;
                self.instruction(31 | 1 << 18, &[], &[active])?;
                let group = mesh.group.ok_or_else(bad)?;
                let float = v.float(at)?;
                if index.float(at)? || float != name.ends_with("f32") {
                    return Err(bad());
                }
                if l.cull && self.sig.patch.mesh_cull(id, row, col, at)? {
                    if float {
                        return Err(bad());
                    }
                    let base = self.scalar(35, &[group, uint(stride), index], false)?;
                    let address = self.scalar(
                        35,
                        &[base, uint(4), uint(4 * l.corners * l.primitives)],
                        false,
                    )?;
                    self.mesh_store(1, address, v)?;
                } else {
                    let (location, lane, ty) = self.sig.patch.location(id, row, col, at)?;
                    if float != ty {
                        return Err(bad());
                    }
                    let row = self.scalar(35, &[group, uint(l.vertex_rows()), index], false)?;
                    let offset = l.vertices * l.stride + l.vertex_stride + location * 16 + lane * 4;
                    let address = self.scalar(35, &[row, uint(l.stride), uint(offset)], false)?;
                    self.mesh_store(0, address, v)?;
                }
            }
            (169, "emitIndices", &[index, x, y, z]) => {
                let [vertices, primitives] = mesh.counts.ok_or_else(bad)?;
                let active = self.compare(36, [index, primitives])?;
                self.instruction(31 | 1 << 18, &[], &[active])?;
                let group_base = self.binary(2, [mesh.group.ok_or_else(bad)?, uint(stride)])?;
                let primitive = self.scalar(35, &[index, uint(l.corners), group_base], false)?;
                for (i, &corner) in [x, y, z][..l.corners as usize].iter().enumerate() {
                    let valid = self.compare(36, [corner, vertices])?;
                    let safe = self.select([valid, corner, uint(0)])?;
                    let dst = self.scalar(35, &[primitive, uint(4), uint(i as u32 * 4)], false)?;
                    self.mesh_store(1, dst, safe)?;
                }
            }
            _ => return Err(bad()),
        }
        self.code.push(0x0100_0015);
        Ok(())
    }
}

#[test]
fn mesh_combined_byte_limits_include_parent_data() {
    const K: u64 = 1024;
    assert!(within_limits(31 * K, 16 * K, 12 * K));
    assert!(within_limits(32 * K, 15 * K, 13 * K));
    assert!(!within_limits(32 * K, 15 * K + 4, 0));
    assert!(!within_limits(32 * K + 4, 0, 0));
    assert!(!within_limits(0, 16 * K, 12 * K + 4));
}

#[test]
fn primitive_values_and_cull_bits_have_disjoint_group_storage() {
    let cull = MeshShader::parse(include_bytes!(
        "../../../../../tests/support/dxil/cull_only.ms.dxil"
    ))
    .unwrap();
    assert_eq!(cull.layout.vertex_rows(), cull.layout.vertices);
    assert_eq!(cull.layout.index_words(), 8);
    let ms = MeshShader::parse(include_bytes!(
        "../../../../../tests/support/dxil/primitive.ms.dxil"
    ))
    .unwrap();
    let layout = ms.layout;
    assert_eq!(layout.vertex_rows(), 3 + 2 + 6);
    assert_eq!(layout.index_words(), 8);
    assert_eq!(layout.vertex_stride, 16);
    assert_eq!(layout.stride, 32);
    assert_eq!(ms.vertex.inputs().len(), 2);
    let module = naga::front::wgsl::parse_str(ms.compute.source()).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .unwrap();
}
