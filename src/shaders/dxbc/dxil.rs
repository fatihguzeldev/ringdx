//! DXIL containers carry LLVM bitcode, including their own program header.
use super::{ShaderError, container::Chunk};
mod bitcode;
mod declarations;
mod library;
pub(crate) use library::MeshInputs;
mod lower;
pub(crate) use lower::mesh::{Amplification, MeshResource, MeshShader};
mod metadata;
mod signature;
mod values;
use values::Value;

#[derive(Debug)]
pub(super) struct Program {
    pub words: Vec<u32>,
    pub sample_index: Option<(usize, u32)>,
}

pub(super) fn translate(parts: &super::container::Parts<'_>, chunk: Chunk<'_>) -> Result<Program> {
    let (stage, records) = decode(chunk)?;
    if stage.stage > 5 {
        return Err(ShaderError::unsupported(
            chunk.offset,
            "mesh pipeline required",
        ));
    }
    lower::program(parts, stage, &records, chunk.offset)
}

/// Reflection shared by an unlinked stage and its later generic program.
pub(crate) struct Export {
    pub code: Vec<u8>,
    mesh: Option<library::MeshBody>,
    pub name: String,
    pub stage: u32,
    pub inputs: Vec<super::Input>,
    pub outputs: Vec<super::Input>,
}

impl Export {
    pub(crate) fn parse(
        code: Vec<u8>,
        requested: &std::collections::BTreeSet<&str>,
    ) -> Result<Vec<Self>> {
        let parts = super::container::Parts::parse(&code)?;
        let (chunk, _) = parts
            .program
            .filter(|(_, tag)| *tag == b"DXIL")
            .ok_or_else(|| ShaderError::unsupported(0, "state objects require DXIL"))?;
        let (profile, records) = decode(chunk)?;
        if profile.stage == 6 {
            return library::exports(&records, profile.minor, requested, &code, chunk.offset);
        }
        let values = values::Values::parse(
            &records,
            chunk.offset,
            0,
            if profile.stage == 3 { 2 } else { 1 },
        )?;
        let metadata = metadata::Metadata::new(&records, &values.values, chunk.offset)?;
        let invalid = || ShaderError::invalid(chunk.offset, "invalid shader export");
        let [function, name, _, _, _] = *metadata.named("dx.entryPoints")? else {
            return Err(invalid());
        };
        let name = metadata.text(name)?;
        if name.is_empty()
            || name.contains('\0')
            || !matches!(
                metadata.value(function)?,
                Value::Function { body: Some(_), .. }
            )
        {
            return Err(invalid());
        }
        Ok(vec![Self {
            name,
            stage: profile.stage,
            mesh: None,
            inputs: parts.input_signature()?,
            outputs: parts.output_signature()?,
            code,
        }])
    }
}

type Result<T> = std::result::Result<T, ShaderError>;

#[derive(Clone, Copy)]
struct Profile {
    stage: u32,
    minor: u32,
}

fn decode(chunk: Chunk<'_>) -> Result<(Profile, Vec<bitcode::Record>)> {
    let invalid = || ShaderError::invalid(chunk.offset, "invalid DXIL program header");
    let model = chunk.word(0)?;
    if chunk.bytes.get(8..12) != Some(b"DXIL")
        || !chunk.bytes.len().is_multiple_of(4)
        || chunk.word(4)? as usize != chunk.bytes.len() / 4
    {
        return Err(invalid());
    }
    let minor = model & 15;
    if !(model >> 16 <= 5
        || model >> 16 == 6 && minor >= 1
        || matches!(model >> 16, 13 | 14) && minor == 5)
        || model & 0xfff0 != 0x60
        || minor > 5
        || chunk.word(12)? != 0x100 + minor
    {
        return Err(ShaderError::unsupported(
            chunk.offset,
            "DXIL stage or version",
        ));
    }
    let start = (chunk.word(16)? as usize)
        .checked_add(8)
        .ok_or_else(invalid)?;
    if start < 24
        || !start.is_multiple_of(4)
        || start.checked_add(chunk.word(20)? as usize) != Some(chunk.bytes.len())
    {
        return Err(invalid());
    }
    Ok((
        Profile {
            stage: model >> 16,
            minor,
        },
        bitcode::parse(&chunk.bytes[start..], chunk.offset + start)?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Microsoft DXC 1.10 b6a4228f9. Each adjacent .hlsl was compiled with
    // -E main -T <stage>_6_0 -Qstrip_debug -Qstrip_reflect -Fo <name>.dxil.
    macro_rules! fixture {
        ($name:literal) => {
            include_bytes!(concat!("../../../tests/support/dxil/", $name, ".dxil")).as_slice()
        };
    }

    // dxc -T lib_6_5 -Qstrip_debug -Qstrip_reflect -Fo material.lib.dxil material.lib.hlsl.
    #[test]
    fn multi_entry_library_lowers_only_requested_bodies_with_distinct_signatures() {
        use crate::shaders::{ShaderStage, dxbc};
        let exports =
            dxbc::Export::parse(fixture!("material.lib").to_vec(), &Default::default()).unwrap();
        assert_eq!(exports.len(), 6);
        let get = |name: &str| exports.iter().find(|s| s.name == name).unwrap();
        let vertex = get("position");
        assert_eq!(vertex.stage, 1);
        assert_eq!(vertex.inputs.len(), 1);
        assert_eq!(vertex.inputs[0].semantic, "POSITION");
        assert_eq!(vertex.outputs[0].system_value, dxbc::SystemValue::Position);
        let (tokens, _) = dxbc::registers(&vertex.code).unwrap();
        let vs = dxbc::Shader::parse(&tokens, ShaderStage::Vertex).unwrap();
        for name in ["green", "red", "tinted"] {
            let pixel = get(name);
            assert!(pixel.inputs.is_empty());
            assert_eq!(pixel.stage, 0);
            assert_eq!(pixel.outputs[0].system_value, dxbc::SystemValue::Target);
            let (tokens, _) = dxbc::registers(&pixel.code).unwrap();
            let ps = dxbc::Shader::parse(&tokens, ShaderStage::Pixel).unwrap();
            let pipeline = dxbc::Pipeline::link(&vs, &ps).unwrap();
            validate(pipeline.source());
            let filtered = dxbc::Export::parse(
                fixture!("material.lib").to_vec(),
                &[name].into_iter().collect(),
            )
            .unwrap();
            assert_eq!(filtered.len(), 1);
            assert_eq!(filtered[0].code, pixel.code);
        }
        let geometry = get("relay");
        assert_eq!(geometry.stage, 2);
        let (tokens, _) = dxbc::registers(&geometry.code).unwrap();
        let gs = dxbc::GeometryShader::parse(&tokens).unwrap();
        assert_eq!(gs.max_vertices(), 3);
        validate(gs.source());
        let compute = get("write");
        assert_eq!(compute.stage, 5);
        let (tokens, _) = dxbc::registers(&compute.code).unwrap();
        validate(dxbc::ComputeShader::parse(&tokens).unwrap().source());
        assert_ne!(get("green").code, get("red").code);
        assert!(dxbc::registers(fixture!("material.lib")).is_err());
    }

    #[test]
    fn library_resolves_hull_patch_function_and_domain_signature_by_entry() {
        use crate::shaders::dxbc::{DomainShader, Export, HullShader, registers};
        let exports = Export::parse(
            fixture!("tessellation.lib").to_vec(),
            &["controls", "evaluate"].into_iter().collect(),
        )
        .unwrap();
        assert_eq!(exports.len(), 2);
        let get = |name| {
            registers(&exports.iter().find(|s| s.name == name).unwrap().code)
                .unwrap()
                .0
        };
        let hull = HullShader::parse(&get("controls")).unwrap();
        let domain = DomainShader::parse(&get("evaluate")).unwrap();
        assert_eq!(hull.phases().len(), 2);
        assert_eq!(domain.patch_read_masks(), &[0, 0, 0, 1]);
        hull.link_domain(&domain).unwrap();
        validate(hull.source());
        validate(domain.source());
    }

    #[test]
    fn library_array_geps_keep_declared_spaces_and_base_registers() {
        use crate::shaders::dxbc::{BindingFile, ComputeShader, Export, registers};
        let exports = Export::parse(fixture!("arrays.lib").to_vec(), &Default::default()).unwrap();
        assert_eq!(exports.len(), 2);
        for e in exports {
            let (tokens, regs) = registers(&e.code).unwrap();
            let shader = ComputeShader::parse(&tokens).unwrap();
            validate(shader.source());
            let dynamic = e.name == "copy";
            assert_eq!(
                regs.location(BindingFile::Srv, 0),
                (if dynamic { 3 } else { 5 }, 2)
            );
            assert_eq!(regs.location(BindingFile::Uav, 0), (2, 1));
        }
    }

    #[test]
    fn library_mesh_payload_and_primitive_streams_keep_distinct_export_keys() {
        use crate::shaders::dxbc::{Export, MeshInputs};
        let exports = Export::parse(fixture!("mesh.lib").to_vec(), &Default::default()).unwrap();
        assert_eq!(exports.len(), 5);
        let get = |name| exports.iter().find(|s| s.name == name).unwrap();
        let program = |mesh, amplification| MeshInputs::Program {
            mesh: get(mesh),
            amplification,
            pixel: Some(get("color")),
        };
        let with_payload = program("build", Some(get("launch")));
        let simple = program("simple", None);
        assert_eq!(with_payload.bytecodes()[1], simple.bytecodes()[1]);
        assert_eq!(with_payload.library_names(), Some(["launch", "build"]));
        assert_eq!(simple.library_names(), Some(["", "simple"]));
        let (mesh, parent) = with_payload.resolve().unwrap();
        assert_eq!(mesh.payload_bytes, 8);
        assert_eq!(mesh.resources.len(), 1);
        assert_eq!(
            (mesh.resources[0].register, mesh.resources[0].space),
            (5, 2)
        );
        validate(mesh.compute.source());
        validate(parent.unwrap().compute.source());
        let (mesh, parent) = simple.resolve().unwrap();
        assert!(parent.is_none());
        assert!(mesh.resources.is_empty());
        assert!(mesh.layout.cull);
        validate(mesh.compute.source());
        assert!(program("simple", Some(get("launch"))).resolve().is_err());
        assert!(program("build", None).resolve().is_err());
    }

    #[test]
    fn library_rejects_bad_names_and_metadata_references() {
        let parts =
            crate::shaders::dxbc::container::Parts::parse(fixture!("material.lib")).unwrap();
        let chunk = parts.program.unwrap().0;
        let (profile, mut records) = decode(chunk).unwrap();
        let read = |records: &[_]| {
            library::exports(
                records,
                profile.minor,
                &Default::default(),
                fixture!("material.lib"),
                chunk.offset,
            )
        };
        let id = records
            .iter()
            .position(|r| r.block == 14 && r.code == 1 && r.args.get(1..) == Some(&[114, 101, 100]))
            .unwrap();
        records[id].args[1] += 1;
        assert!(read(&records).is_err());
        records[id].args[1] -= 1;
        let entries = records
            .iter()
            .position(|r| r.block == 15 && r.code == 10 && r.args.len() == 7)
            .unwrap();
        records[entries].args[1] = records[entries].args[2];
        assert!(read(&records).is_err());
        records[entries].args[1] = u64::MAX;
        assert!(read(&records).is_err());
    }

    #[test]
    fn decode_dxc_modules_and_reject_damaged_block_lengths() {
        for (stage, bytes) in [
            (0, fixture!("constant.ps")),
            (1, fixture!("passthrough.vs")),
            (0, fixture!("tint.ps")),
            (0, fixture!("inputs.ps")),
            (5, fixture!("upload.cs")),
        ] {
            let offset = bytes.windows(4).position(|tag| tag == b"DXIL").unwrap() + 8;
            let mut data = bytes[offset..].to_vec();
            let (kind, records) = decode(Chunk {
                bytes: &data,
                offset,
            })
            .unwrap();
            assert_eq!(kind.stage, stage);
            assert!(records.iter().any(|r| r.block == 12
                && r.code == 34
                && !r.args.is_empty()
                && r.offset >= offset));
            data[32..36].fill(255);
            assert!(
                decode(Chunk {
                    bytes: &data,
                    offset
                })
                .is_err()
            );
            data[16..20].fill(255);
            assert!(
                decode(Chunk {
                    bytes: &data,
                    offset
                })
                .is_err()
            );
        }
    }

    #[test]
    fn hull_functions_keep_independent_constants_and_link_to_domain() {
        use crate::shaders::dxbc::{DomainShader, HullShader, registers};
        let (tokens, _) = registers(fixture!("triangle.hs")).unwrap();
        let hull = HullShader::parse(&tokens).unwrap();
        assert_eq!(hull.phases().len(), 2);
        let (tokens, _) = registers(fixture!("triangle.ds")).unwrap();
        let domain = DomainShader::parse(&tokens).unwrap();
        hull.link_domain(&domain).unwrap();
        validate(hull.source());
    }

    #[test]
    fn domain_loads_packed_patch_constants_and_vertex_coordinates() {
        use crate::shaders::dxbc::{DomainShader, TessellationDomain, registers};
        let (tokens, _) = registers(fixture!("triangle.ds")).unwrap();
        let domain = DomainShader::parse(&tokens).unwrap();
        assert_eq!(domain.domain(), TessellationDomain::Triangle);
        assert_eq!(domain.control_point_count(), 3);
        assert_eq!(domain.patch_read_masks(), &[0, 0, 0, 1]);
        validate(domain.source());
    }

    #[test]
    fn pixel_quad_reads_use_the_software_quad_without_native_waves() {
        use crate::shaders::{
            ShaderStage,
            dxbc::{BindingModel, Pipeline, Shader, registers},
        };
        let (tokens, _) = registers(fixture!("quad.ps")).unwrap();
        assert!(Shader::parse(&tokens, ShaderStage::Pixel).is_err());
        let pixel =
            Shader::parse_with_bindings(&tokens, ShaderStage::Pixel, BindingModel::Linked).unwrap();
        assert!(pixel.software_fragment_needs_quad());
        assert!(!pixel.uses_pixel_waves());
        assert!(pixel.requires_software_quad(false));
        assert!(!pixel.requires_software_quad(true));
        validate(&pixel.software_fragment_source().unwrap());
        let (tokens, _) = registers(fixture!("passthrough.vs")).unwrap();
        let vertex = Shader::parse(&tokens, ShaderStage::Vertex).unwrap();
        let pipeline = Pipeline::link(&vertex, &pixel).unwrap();
        assert_eq!(pipeline.source().matches("quadBroadcast(").count(), 1);
    }

    #[test]
    fn vertex_wave_capture_keeps_atomic_uav_separate_from_capture_output() {
        use crate::shaders::{
            ShaderStage,
            dxbc::{BindingModel::Linked, Shader, registers},
        };
        let (vs, _) = registers(fixture!("wave_vertex_atomic.vs")).unwrap();
        let vertex = Shader::parse_with_bindings(&vs, ShaderStage::Vertex, Linked).unwrap();
        let capture = vertex.vertex_capture().unwrap();
        let storage = &capture.program.storage;
        assert_eq!(storage.len(), 3);
        assert_ne!(storage[1].binding(), storage[2].binding());
        assert_eq!(storage[2].slot, 0);
        let source = capture.program.source();
        assert!(source.contains("atomicAdd("));
        assert!(source.contains("subgroupAdd("));
    }

    #[test]
    fn expanded_wave_stages_use_atomic_storage_for_writable_buffers() {
        use crate::shaders::dxbc::{
            BindingModel::Linked, DomainShader, GeometryShader, HullShader, PackedUavs, UAV_SLOTS,
            emit_expanded_uavs, registers,
        };
        let (gs, _) = registers(fixture!("wave_atomic.gs")).unwrap();
        let (hs, _) = registers(fixture!("wave_atomic.hs")).unwrap();
        let (ds, _) = registers(fixture!("wave_atomic.ds")).unwrap();
        let geometry = GeometryShader::parse_with_bindings(&gs, Linked).unwrap();
        let hull = HullShader::parse_with_bindings(&hs, Linked).unwrap();
        let domain = DomainShader::parse_with_bindings(&ds, Linked).unwrap();
        assert!(hull.uses_waves() && hull.has_unordered_access());
        for (body, shader) in [
            (geometry.source(), geometry.uav_shader().unwrap()),
            (domain.source(), domain.uav_shader().unwrap()),
        ] {
            assert!(shader.uses_waves());
            let mut source = body.to_owned();
            emit_expanded_uavs(
                &mut source,
                &[shader],
                &PackedUavs {
                    banks: [0; UAV_SLOTS],
                    count: 1,
                    tiled: 0,
                    tiled_banks: 0,
                },
            );
            assert!(source.contains("atomicAdd("));
            assert!(source.contains("dx_stage_bounds[128]"));
            assert!(!source.contains("cs_bounds[0]"));
        }
    }

    #[test]
    fn expanded_wave_keeps_typed_texture_and_counter_slots_distinct() {
        use crate::shaders::dxbc::{
            BindingModel::Linked, GeometryShader, PackedUavs, UAV_SLOTS, emit_expanded_uavs,
            registers,
        };
        let (gs, registers) = registers(fixture!("wave_counter.gs")).unwrap();
        let geometry = GeometryShader::parse_with_bindings(&gs, Linked).unwrap();
        let shader = geometry.uav_shader().unwrap();
        assert_eq!(shader.texture_uavs().len(), 1);
        use crate::shaders::dxbc::BindingFile::Uav;
        let texture = shader.texture_uavs()[0].slot;
        assert_eq!(registers.location(Uav, texture), (0, 0));
        assert!(shader.texture_uavs()[0].atomic());
        assert_eq!(shader.unordered_access_counters().len(), 1);
        let counter = shader.unordered_access_counters()[0].slot;
        assert_eq!(registers.location(Uav, counter), (1, 0));
        assert_eq!((counter, texture), (0, 1));
        assert_eq!(shader.uav_write_mask(), (1 << counter) | (1 << texture));
        let mut source = geometry.source().to_owned();
        emit_expanded_uavs(
            &mut source,
            &[shader],
            &PackedUavs {
                banks: [0; UAV_SLOTS],
                count: 1,
                tiled: 0,
                tiled_banks: 0,
            },
        );
        assert!(source.contains("fn cs_increment("));
        assert!(source.contains("dx_stage_bounds[128u + slot]"));
        assert!(source.contains("subgroupAdd("));
    }

    #[test]
    fn pre_raster_waves_use_capture_and_stage_subgroups() {
        use crate::shaders::{
            ShaderStage,
            dxbc::{
                BindingModel::Linked, DomainShader, GeometryShader, HullShader, Pipeline, Shader,
                registers,
            },
        };
        let (vs, _) = registers(fixture!("wave.vs")).unwrap();
        assert!(Shader::parse(&vs, ShaderStage::Vertex).is_err());
        let vertex = Shader::parse_with_bindings(&vs, ShaderStage::Vertex, Linked).unwrap();
        assert!(vertex.uses_waves());
        let capture = vertex.vertex_capture().unwrap();
        assert!(Pipeline::link_without_pixel(&vertex).is_err());
        let raster = Pipeline::link_captured_outputs(vertex.outputs(), None).unwrap();
        assert!(!raster.source().contains("subgroup"));
        validate(raster.source());
        let (gs, _) = registers(fixture!("wave.gs")).unwrap();
        let geometry = GeometryShader::parse_with_bindings(&gs, Linked).unwrap();
        let (hs, _) = registers(fixture!("wave.hs")).unwrap();
        let hull = HullShader::parse_with_bindings(&hs, Linked).unwrap();
        let (ds, _) = registers(fixture!("wave.ds")).unwrap();
        let domain = DomainShader::parse_with_bindings(&ds, Linked).unwrap();
        for source in [
            capture.program.source(),
            geometry.source(),
            hull.source(),
            domain.source(),
        ] {
            assert!(source.contains("@builtin(subgroup_size)"));
            assert!(source.contains("@builtin(subgroup_invocation_id)"));
            assert!(source.contains("subgroupAdd(") || source.contains("subgroupMax("));
        }
    }

    #[test]
    fn pixel_waves_lower_to_native_subgroups_and_software_quads() {
        use crate::shaders::{
            ShaderStage,
            dxbc::{BindingModel, Pipeline, Shader, registers},
        };
        let (tokens, _) = registers(fixture!("wave.ps")).unwrap();
        assert!(Shader::parse(&tokens, ShaderStage::Pixel).is_err());
        let pixel =
            Shader::parse_with_bindings(&tokens, ShaderStage::Pixel, BindingModel::Linked).unwrap();
        assert!(pixel.uses_pixel_waves());
        assert!(pixel.requires_software_quad(false));
        assert!(!pixel.requires_software_quad(true));
        validate(&pixel.software_fragment_source().unwrap());
        let (tokens, _) = registers(fixture!("passthrough.vs")).unwrap();
        let vertex = Shader::parse(&tokens, ShaderStage::Vertex).unwrap();
        let pipeline = Pipeline::link(&vertex, &pixel).unwrap();
        assert!(pipeline.source().contains("enable subgroups;"));
        assert!(pipeline.source().contains("subgroupBallot("));
        let (tokens, _) = registers(fixture!("quad_wave.ps")).unwrap();
        let mixed =
            Shader::parse_with_bindings(&tokens, ShaderStage::Pixel, BindingModel::Linked).unwrap();
        assert!(mixed.uses_pixel_waves());
        assert!(!mixed.requires_software_quad(true));
        let pipeline = Pipeline::link(&vertex, &mixed).unwrap();
        assert_eq!(pipeline.source().matches("quadBroadcast(").count(), 4);
        assert!(pipeline.source().contains("subgroupMax("));
        let (tokens, _) = registers(fixture!("wave_branch.ps")).unwrap();
        let branch =
            Shader::parse_with_bindings(&tokens, ShaderStage::Pixel, BindingModel::Linked).unwrap();
        let pipeline = Pipeline::link(&vertex, &branch).unwrap();
        assert!(pipeline.source().contains("(input_coverage & ("));
        assert!(!pipeline.source().contains("subgroup_uniformity"));
        let (tokens, _) = registers(fixture!("wave_loop.ps")).unwrap();
        let looping =
            Shader::parse_with_bindings(&tokens, ShaderStage::Pixel, BindingModel::Linked).unwrap();
        let pipeline = Pipeline::link(&vertex, &looping).unwrap();
        assert!(pipeline.source().contains("subgroupAny("));
        assert!(
            pipeline
                .source()
                .contains("@diagnostic(off, subgroup_uniformity) loop {")
        );
        let (tokens, _) = registers(fixture!("wave64.ps")).unwrap();
        let wide =
            Shader::parse_with_bindings(&tokens, ShaderStage::Pixel, BindingModel::Linked).unwrap();
        let pipeline = Pipeline::link(&vertex, &wide).unwrap();
        assert!(pipeline.source().contains("fn dx_wave_product("));
        let (tokens, _) = registers(fixture!("wave_coverage.ps")).unwrap();
        let coverage =
            Shader::parse_with_bindings(&tokens, ShaderStage::Pixel, BindingModel::Linked).unwrap();
        assert!(coverage.writes_stencil_ref());
        for shader in [mixed, branch, looping, wide, coverage] {
            let source = shader.software_fragment_source().unwrap();
            assert!(!source.contains("subgroup"));
            assert!(
                source.matches("var r").count() < 64,
                "too many quad registers"
            );
            validate(&source);
        }
    }

    #[test]
    fn geometry_system_ids_and_patch_inputs_use_separate_register_files() {
        use crate::shaders::dxbc::{GeometryShader, HullShader, registers};
        let (tokens, _) = registers(fixture!("gsids.gs")).unwrap();
        let geometry = GeometryShader::parse(&tokens).unwrap();
        assert_eq!(geometry.instances(), 2);
        assert!(geometry.uses_primitive_id() && geometry.uses_instance_id());
        validate(geometry.source());
        let (tokens, _) = registers(fixture!("patch_read.hs")).unwrap();
        let hull = HullShader::parse(&tokens).unwrap();
        validate(hull.source());
    }

    #[test]
    fn geometry_uses_all_three_input_corners_and_emits_a_strip() {
        use crate::shaders::dxbc::{GeometryInput, GeometryOutput, GeometryShader, registers};
        let (tokens, _) = registers(fixture!("triangle.gs")).unwrap();
        let shader = GeometryShader::parse(&tokens).unwrap();
        assert_eq!(shader.input_primitive(), GeometryInput::Triangle);
        assert_eq!(shader.output_topology(), GeometryOutput::TriangleStrip);
        assert_eq!(shader.max_vertices(), 3);
        assert_eq!(shader.input_read_masks(), &[15, 15]);
        validate(shader.source());
    }

    #[test]
    fn feedback_variants_preserve_mip_mode_and_operation() {
        use crate::shaders::dxbc::{container::Parts, registers};
        // Feedback shaders use -T <stage>_6_5.
        for (bytes, expected) in [
            (fixture!("write_feedback.ps"), 0x700),
            (fixture!("write_feedback_bias.ps"), 0xf01),
            (fixture!("write_feedback_level.cs"), 0x702),
            (fixture!("write_feedback_grad.cs"), 0xf03),
            (fixture!("write_feedback_array.cs"), 0x702),
        ] {
            let (container, _) = registers(bytes).unwrap();
            let program = Parts::parse(&container).unwrap().program.unwrap().0;
            let mut offset = 8;
            let mut found = vec![];
            while offset < program.bytes.len() {
                let token = program.word(offset).unwrap();
                if (0x700..=0x703).contains(&(token & 0x7ff)) {
                    found.push(token & 0x00ff_ffff);
                }
                assert_ne!(token >> 24, 0);
                offset += ((token >> 24) & 0x7f) as usize * 4;
            }
            assert_eq!(found, [expected]);
        }
    }

    #[test]
    fn pixel_depth_mask_and_stencil_are_distinct_scalar_outputs() {
        use crate::shaders::{
            ShaderStage,
            dxbc::{Shader, registers},
        };
        let (tokens, _) = registers(fixture!("exports.ps")).unwrap();
        let pixel = Shader::parse(&tokens, ShaderStage::Pixel).unwrap();
        let source = pixel.software_fragment_source().unwrap();
        naga::front::wgsl::parse_str(&source).unwrap();
        assert!(source.contains("out.stencil_ref = o_stencil_ref"));
        assert!(source.contains("out.depth = bitcast<f32>(o_depth"));
        assert!(source.contains("out.coverage = o_coverage"));

        // Depth and conservative depth share a register. Replacing the
        // stencil row with a second depth output must still be rejected.
        let mut duplicate = tokens.into_owned();
        let table = duplicate.windows(4).position(|s| s == b"OSG1").unwrap() + 8;
        let fourth_system = table + 8 + 3 * 32 + 12;
        duplicate[fourth_system..fourth_system + 4].copy_from_slice(&65u32.to_le_bytes());
        let parts = crate::shaders::dxbc::container::Parts::parse(&duplicate).unwrap();
        assert!(parts.output_signature().is_err());
    }

    #[test]
    fn storage_flags_follow_raw_structured_and_typed_uavs() {
        use crate::shaders::{
            ShaderStage,
            dxbc::{ComputeShader, Shader, registers},
        };
        let (tokens, bindings) = registers(fixture!("ordered.ps")).unwrap();
        let pixel = Shader::parse(&tokens, ShaderStage::Pixel).unwrap();
        // The linker compacts guest u1..u3 into the first three backend slots.
        assert_eq!(pixel.rasterizer_ordered_uavs(), 0b111);
        let locations =
            [0, 1, 2].map(|slot| bindings.location(crate::shaders::dxbc::BindingFile::Uav, slot));
        assert_eq!(locations, [(1, 0), (2, 0), (3, 0)]);
        let (tokens, _) = registers(fixture!("coherent.cs")).unwrap();
        let compute = ComputeShader::parse(&tokens).unwrap();
        assert!(compute.source().contains("cs_guest_group("));
        validate(compute.source());
    }

    #[test]
    fn inner_coverage_is_independent_of_early_depth_stencil() {
        use crate::shaders::{
            ShaderStage,
            dxbc::{Pipeline, Shader, registers},
        };
        let (tokens, _) = registers(fixture!("passthrough.vs")).unwrap();
        let vertex = Shader::parse(&tokens, ShaderStage::Vertex).unwrap();
        for (bytes, early) in [
            (fixture!("inner.ps"), true),
            (fixture!("noearly.ps"), false),
        ] {
            let (tokens, _) = registers(bytes).unwrap();
            let pixel = Shader::parse(&tokens, ShaderStage::Pixel).unwrap();
            assert!(pixel.reads_inner_coverage());
            let pipeline = Pipeline::link(&vertex, &pixel).unwrap();
            assert!(!pipeline.reads_coverage());
            assert_eq!(pipeline.forces_early_depth_stencil(), early);
        }
    }

    #[test]
    fn raster_queries_preserve_sample_frequency_and_coverage() {
        use crate::shaders::{
            ShaderStage,
            dxbc::{Pipeline, Shader, registers},
        };
        let (tokens, _) = registers(fixture!("raster.ps")).unwrap();
        let pixel = Shader::parse(&tokens, ShaderStage::Pixel).unwrap();
        assert!(pixel.sample_frequency());
        let (tokens, _) = registers(fixture!("passthrough.vs")).unwrap();
        let vertex = Shader::parse(&tokens, ShaderStage::Vertex).unwrap();
        let pipeline = Pipeline::link(&vertex, &pixel).unwrap();
        assert!(pipeline.reads_coverage());
        assert!(pipeline.source().contains("@builtin(sample_index)"));
        assert!(
            pipeline
                .source()
                .contains("dx_sample_position(dx_load_alpha[")
        );
        validate(pipeline.source());
    }

    #[test]
    fn pixel_derivatives_and_interpolation_share_the_quad_path() {
        use crate::shaders::{
            ShaderStage,
            dxbc::{Pipeline, Shader, registers},
        };
        let (tokens, _) = registers(fixture!("interpolate.ps")).unwrap();
        let pixel = Shader::parse(&tokens, ShaderStage::Pixel).unwrap();
        assert!(pixel.pulls_interpolation());
        let source = pixel.software_fragment_source().unwrap();
        for op in [
            "software_evaluate_input(",
            ".centroid",
            "software_sample_location(",
            "vec2u(28u)",
        ] {
            assert!(source.contains(op), "{op}");
        }
        let (tokens, _) = registers(fixture!("uv.vs")).unwrap();
        let vertex = Shader::parse(&tokens, ShaderStage::Vertex).unwrap();
        let pipeline = Pipeline::link(&vertex, &pixel).unwrap();
        for op in ["dpdxCoarse(", "dpdxFine(", "dpdyCoarse(", "dpdyFine("] {
            assert!(pipeline.source().contains(op), "{op}");
        }
        validate(pipeline.source());
    }

    #[test]
    fn transcendental_ops_require_linked_dxil() {
        use crate::shaders::dxbc::{BindingModel, ComputeShader, registers};
        let (tokens, _) = registers(fixture!("transcendentals.cs")).unwrap();
        assert!(ComputeShader::parse(&tokens).is_err());
        let shader = ComputeShader::parse_with_bindings(&tokens, BindingModel::Linked).unwrap();
        validate(shader.source());
    }

    #[test]
    fn masked_byte_differences_keep_all_four_windows_on_the_linked_path() {
        use crate::shaders::dxbc::{BindingModel, ComputeShader, registers};
        let (tokens, _) = registers(fixture!("msad.cs")).unwrap();
        let shader = ComputeShader::parse_with_bindings(&tokens, BindingModel::Linked).unwrap();
        validate(shader.source());
    }

    #[test]
    fn integer_pair_extracts_reject_a_third_field() {
        use crate::shaders::dxbc::container::Parts;
        let parts = Parts::parse(fixture!("paired_ops.cs")).unwrap();
        let chunk = parts.program.unwrap().0;
        let (profile, mut records) = decode(chunk).unwrap();
        let field = records
            .iter_mut()
            .find(|r| r.block == 12 && r.code == 26 && r.args[1] == 1)
            .unwrap();
        field.args[1] = 2;
        let offset = field.offset;
        let error = lower::program(&parts, profile, &records, chunk.offset)
            .err()
            .unwrap();
        assert_eq!(error.byte_offset, offset);
    }

    #[test]
    fn minimum_integer_io_requires_matching_component_and_precision() {
        use crate::shaders::{
            ShaderStage,
            dxbc::{Shader, registers},
        };
        let bytes = fixture!("minio.ps");
        let (tokens, _) = registers(bytes).unwrap();
        Shader::parse(&tokens, ShaderStage::Pixel).unwrap();
        let mut broken = bytes.to_vec();
        let input = bytes.windows(4).position(|v| v == b"ISG1").unwrap();
        broken[input + 16 + 28] = 4; // Signed precision on an unsigned slot.
        assert!(registers(&broken).is_err());
    }

    #[test]
    fn real_shader_programs_reach_the_wgsl_backend() {
        use crate::shaders::dxbc::Pipeline;
        use crate::shaders::{
            ShaderStage,
            dxbc::{ComputeShader, Shader, registers},
        };
        let parse = |bytes: &[u8], stage| {
            assert!(Shader::parse(bytes, stage).is_err());
            let (tokens, _) = registers(bytes).unwrap();
            Shader::parse(&tokens, stage).unwrap()
        };
        let vertex = parse(fixture!("passthrough.vs"), ShaderStage::Vertex);
        for bytes in [
            fixture!("constant.ps"),
            fixture!("tint.ps"),
            fixture!("sparse.ps"),
            fixture!("filtered.ps"),
            fixture!("mininput.ps"),
        ] {
            let pixel = parse(bytes, ShaderStage::Pixel);
            validate(Pipeline::link(&vertex, &pixel).unwrap().source());
        }
        let uv = parse(fixture!("uv.vs"), ShaderStage::Vertex);
        for bytes in [fixture!("inputs.ps"), fixture!("linear.ps")] {
            let texture = parse(bytes, ShaderStage::Pixel);
            validate(Pipeline::link(&uv, &texture).unwrap().source());
        }
        let (_, locations) = registers(fixture!("space.cs")).unwrap();
        assert_eq!(
            locations.location(crate::shaders::dxbc::BindingFile::Uav, 0),
            (7, 3)
        );
        for bytes in [
            fixture!("append.cs"),
            fixture!("classify.cs"),
            fixture!("wide_convert.cs"),
            fixture!("transform.cs"),
            fixture!("choose.cs"),
            fixture!("branch.cs"),
            fixture!("switch.cs"),
            fixture!("switch_wave.cs"),
            fixture!("loop.cs"),
            fixture!("branch_loop.cs"),
            fixture!("math.cs"),
            fixture!("minimum.cs"),
            fixture!("short.cs"),
            fixture!("minwave.cs"),
            fixture!("minshared.cs"),
            fixture!("minarrays.cs"),
            fixture!("local.cs"),
            fixture!("lookup.cs"),
            fixture!("local64.cs"),
            fixture!("bits.cs"),
            fixture!("division.cs"),
            fixture!("paired_ops.cs"),
            fixture!("return_wave.cs"),
            fixture!("early_ret.cs"),
            fixture!("linear_cb.cs"),
            fixture!("wide_buffer.cs"),
            fixture!("wide_bits.cs"),
            fixture!("wide.cs"),
            fixture!("wide_div.cs"),
            fixture!("wide_loop.cs"),
            fixture!("wave.cs"),
            fixture!("wave64.cs"),
            fixture!("wave64_masked.cs"),
            fixture!("wave64_equal.cs"),
            fixture!("wave64_bits.cs"),
            fixture!("quad.cs"),
            fixture!("quad_grid.cs"),
            fixture!("predicate.cs"),
            fixture!("partial.cs"),
            fixture!("rejoin.cs"),
            fixture!("divergent.cs"),
            fixture!("masked.cs"),
            fixture!("nested.cs"),
            fixture!("atomic.cs"),
            fixture!("vector.cs"),
            fixture!("pairs.cs"),
            fixture!("swizzle.cs"),
            fixture!("typed.cs"),
            fixture!("typed_dims.cs"),
            fixture!("shapes.cs"),
            fixture!("gradient.cs"),
            fixture!("gather.cs"),
            fixture!("typed_buffer.cs"),
            fixture!("dimensions.cs"),
        ] {
            let (tokens, _) = registers(bytes).unwrap();
            let shader = ComputeShader::parse(&tokens).unwrap();
            validate(shader.source());
        }
        let (tokens, _) = registers(fixture!("upload.cs")).unwrap();
        let shader = ComputeShader::parse(&tokens).unwrap();
        assert_eq!(shader.workgroup_size(), [4, 1, 1]);
        validate(shader.source());
    }

    #[test]
    fn multisampled_loads_keep_array_coordinates_and_sample_counts() {
        use crate::shaders::dxbc::{BindingFile, ComputeShader, TextureDimension, registers};
        let (tokens, slots) = registers(fixture!("multisampled.cs")).unwrap();
        let shader = ComputeShader::parse(&tokens).unwrap();
        let mut shapes = [None; 2];
        for t in shader.textures() {
            let (register, space) = slots.location(BindingFile::Srv, t.slot);
            assert_eq!(space, 0);
            shapes[register as usize] = Some((t.dimension, t.samples));
        }
        assert_eq!(
            shapes,
            [
                Some((TextureDimension::D2Ms, 0)),
                Some((TextureDimension::D2MsArray, 4))
            ]
        );
        validate(shader.source());
    }

    #[test]
    fn dynamic_handles_keep_absolute_registers_and_independent_selectors() {
        use crate::shaders::dxbc::{BindingFile, ComputeShader, registers};
        use BindingFile::{Cbv, Sampler, Srv, Uav};
        let (tokens, slots) = registers(fixture!("indexed_buffers.cs")).unwrap();
        for (file, first, space) in [(Cbv, 21, 8), (Srv, 17, 7), (Uav, 13, 9)] {
            assert_eq!(slots.location(file, 0), (first, space));
            assert_eq!(slots.location(file, 1), (first + 1, space));
        }
        let shader = ComputeShader::parse(&tokens).unwrap();
        assert_eq!(shader.constant_buffers().len(), 2);
        assert_eq!(shader.storage_buffers().len(), 4);
        validate(shader.source());

        let (tokens, slots) = registers(fixture!("indexed_textures.cs")).unwrap();
        assert_eq!(slots.location(Cbv, 0), (3, 0));
        assert_eq!(slots.location(Sampler, 1), (1, 13));
        let shader = ComputeShader::parse(&tokens).unwrap();
        assert_eq!(shader.sample_pairs().len(), 4);
        validate(shader.source());
    }

    #[test]
    fn sparse_texture_status_does_not_expand_an_unrelated_buffer_table() {
        use crate::shaders::dxbc::{BindingRange, ComputeShader, RegisterLink};
        let (tokens, slots) = RegisterLink::default()
            .shader(fixture!("mixed_feedback.cs"), &|_, _, _| {
                BindingRange::Root {
                    visibility: 0,
                    table_end: Some(u32::MAX),
                }
            })
            .unwrap();
        assert!((0..3).any(|slot| {
            slots
                .buffer_array(slot)
                .is_some_and(|array| array.count == 1_000_000)
        }));
        let shader = ComputeShader::parse_linked(&tokens).unwrap();
        assert!(shader.uses_tiled_feedback());
        validate(shader.source());
    }

    #[test]
    fn indexed_tiled_feedback_preserves_both_destinations() {
        use crate::shaders::dxbc::{ComputeShader, registers};
        let (tokens, _) = registers(fixture!("indexed_feedback.cs")).unwrap();
        let shader = ComputeShader::parse(&tokens).unwrap();
        assert_eq!(shader.textures().len(), 2);
        assert!(shader.uses_tiled_feedback());
        validate(shader.source());
    }

    #[test]
    fn local_arrays_reject_unknown_sizes_and_mismatched_element_types() {
        use crate::shaders::dxbc::container::Parts;
        let parts = Parts::parse(fixture!("local.cs")).unwrap();
        let chunk = parts.program.unwrap().0;
        for (code, index, value) in [
            (19, 2, u64::MAX), // invalid absolute count ID
            (19, 3, 3),        // missing explicit type flag
            (43, 1, u64::MAX), // unrelated aggregate
            (44, 3, 1),        // volatile store
        ] {
            let (stage, mut records) = decode(chunk).unwrap();
            let op = records
                .iter_mut()
                .find(|r| r.block == 12 && r.code == code)
                .unwrap();
            op.args[index] = value;
            assert!(lower::program(&parts, stage, &records, chunk.offset).is_err());
        }
        let (stage, mut records) = decode(chunk).unwrap();
        let mut loads = records.iter_mut().filter(|r| r.block == 12 && r.code == 20);
        let integer = loads.next().unwrap();
        let float = loads.next().unwrap();
        assert_ne!(integer.args[1], float.args[1]);
        integer.args[1] = float.args[1];
        assert!(lower::program(&parts, stage, &records, chunk.offset).is_err());
    }

    #[test]
    fn indexed_cbv_and_row_keep_separate_selectors_and_declared_extents() {
        use crate::shaders::dxbc::{BindingFile, ComputeShader, registers};
        let (tokens, slots) = registers(fixture!("indexed_cb.cs")).unwrap();
        let shader = ComputeShader::parse(&tokens).unwrap();
        assert_eq!(shader.constant_buffers().len(), 2);
        for cb in shader.constant_buffers() {
            assert_eq!(slots.location(BindingFile::Cbv, cb.slot), (3 + cb.slot, 0));
            assert_eq!(cb.registers, 4);
        }
        validate(shader.source());
    }

    #[test]
    fn wide_constant_rows_hold_exactly_two_values() {
        use crate::shaders::dxbc::container::Parts;
        let parts = Parts::parse(fixture!("wide_buffer.cs")).unwrap();
        let chunk = parts.program.unwrap().0;
        let (stage, mut records) = decode(chunk).unwrap();
        lower::program(&parts, stage, &records, chunk.offset).unwrap();
        // The final extract reads the upper 64 bits of a 16-byte row.
        let extract = records
            .iter_mut()
            .rev()
            .find(|r| r.block == 12 && r.code == 26)
            .unwrap();
        assert_eq!(extract.args[1], 1);
        extract.args[1] = 2;
        assert!(lower::program(&parts, stage, &records, chunk.offset).is_err());
    }

    #[test]
    fn switch_edges_to_the_join_require_one_identical_phi_input_per_label() {
        use crate::shaders::dxbc::{ComputeShader, container::Parts, registers};
        let bytes = fixture!("switch_phi.cs");
        let (tokens, _) = registers(bytes).unwrap();
        validate(ComputeShader::parse(&tokens).unwrap().source());
        let parts = Parts::parse(bytes).unwrap();
        let chunk = parts.program.unwrap().0;
        for change in 0..3 {
            let (stage, mut records) = decode(chunk).unwrap();
            let phi = &mut records
                .iter_mut()
                .find(|r| r.block == 12 && r.code == 16)
                .unwrap()
                .args;
            let last = phi.len() - 2;
            assert_eq!(phi[last..], phi[last - 2..last]);
            match change {
                0 => phi[last] = phi[1],
                1 => phi.truncate(last),
                _ => phi.extend_from_within(last..),
            }
            assert!(lower::program(&parts, stage, &records, chunk.offset).is_err());
        }
    }

    #[test]
    fn switches_reject_duplicate_cases_and_invalid_edges() {
        use crate::shaders::dxbc::container::Parts;
        let parts = Parts::parse(fixture!("switch.cs")).unwrap();
        let chunk = parts.program.unwrap().0;
        for arg in [2, 3, 4, 5] {
            let (stage, mut records) = decode(chunk).unwrap();
            let switch = records
                .iter_mut()
                .find(|r| r.block == 12 && r.code == 12)
                .unwrap();
            switch.args[arg] = match arg {
                2 => 0,              // self-edge through default
                5 => switch.args[3], // repeated case value
                _ => u64::MAX,
            };
            assert!(lower::program(&parts, stage, &records, chunk.offset).is_err());
        }
    }

    #[test]
    fn malformed_branch_targets_and_phi_inputs_do_not_reach_the_linker() {
        use crate::shaders::dxbc::container::Parts;
        let parts = Parts::parse(fixture!("branch.cs")).unwrap();
        let chunk = parts.program.unwrap().0;
        for (code, index, value) in [
            (1, 0, u64::MAX),
            (11, 1, 99),
            (11, 1, 1),
            (16, 2, 0),
            (16, 1, 2), // take the other arm's result as the first edge input
            (16, 1, u64::MAX),
            (16, 4, 1),
        ] {
            let (stage, mut records) = decode(chunk).unwrap();
            let op = records
                .iter_mut()
                .find(|r| r.block == 12 && r.code == code)
                .unwrap();
            op.args[index] = value;
            assert!(lower::program(&parts, stage, &records, chunk.offset).is_err());
        }
    }

    #[test]
    fn large_texture_loads_use_one_layered_view_and_one_index_buffer() {
        use crate::shaders::dxbc::{BindingRange, ComputeShader, RegisterLink, TextureDimension};
        for end in [145, 1_000_016, u32::MAX] {
            let mut linker = RegisterLink::default();
            let (tokens, slots) = linker
                .shader(fixture!("large_textures.cs"), &|_, _, _| {
                    BindingRange::Root {
                        visibility: 0,
                        table_end: Some(end),
                    }
                })
                .unwrap();
            let shader = ComputeShader::parse(&tokens).unwrap();
            if end == u32::MAX {
                // Two open-ended declarations must still admit heterogeneous
                // views up to the ordinary register limit.
                assert_eq!(shader.textures().len(), 128);
                assert_eq!(slots.texture_array(0), None);
                continue;
            }
            assert_eq!(shader.textures().len(), 1);
            assert_eq!(shader.textures()[0].dimension, TextureDimension::D2Array);
            let count = end - 17 + 1;
            assert_eq!(
                slots.texture_array(0),
                Some((0, count, TextureDimension::D2))
            );
            assert_eq!(
                slots.texture_array(1),
                Some((0, count, TextureDimension::D2))
            );
            assert_eq!(shader.storage_buffers().len(), 2);
            validate(shader.source());
        }
    }

    #[test]
    fn mesh_payload_crosses_a_single_parent_group_barrier() {
        let ms = MeshShader::parse(fixture!("payload.ms")).unwrap();
        let parent = Amplification::parse(fixture!("payload.as"), ms.payload_bytes).unwrap();
        assert!(!ms.compute.writes_mesh_uavs(&ms.resources));
        assert!(!parent.compute.writes_mesh_uavs(&parent.resources));
        assert_eq!(ms.payload_bytes, 8);
        assert_eq!(parent.stride, 32);
        assert_eq!(parent.capacity([2, 1, 1]), 2);
        assert_eq!(parent.indirect_capacity(), None);
        let bounded =
            Amplification::parse(fixture!("payload_bounded.as"), ms.payload_bytes).unwrap();
        assert_eq!(bounded.indirect_capacity(), Some(2));
        assert_eq!(bounded.capacity([65, 1, 1]), 2);
        validate(bounded.compute.source());
        assert!(Amplification::parse(fixture!("payload.as"), 4).is_err());
        validate(parent.compute.source());
        validate(ms.compute.source());
    }

    #[test]
    fn conditional_mesh_fanout_bounds_both_sides_of_a_branch() {
        let parent = Amplification::parse(fixture!("payload_select.as"), 8).unwrap();
        assert_eq!(parent.indirect_capacity(), Some(4));
        assert_eq!(parent.capacity([65, 1, 1]), 4);
        validate(parent.compute.source());

        // The Y selection is capped by five. One X alternative comes from
        // GPU storage, so a fixed indirect bound would drop live children.
        let mixed = Amplification::parse(fixture!("payload_mixed.as"), 8).unwrap();
        assert_eq!(mixed.indirect_capacity(), None);
        assert_eq!(mixed.capacity([2, 2, 1]), 65535 * 5);
        validate(mixed.compute.source());
    }

    #[test]
    fn scaled_mesh_fanout_bounds_all_three_grid_dimensions() {
        let parent = Amplification::parse(fixture!("payload_scaled.as"), 8).unwrap();
        // The extrema are attained simultaneously at n = u32::MAX, group Y = 65534.
        assert_eq!(parent.indirect_capacity(), Some(10 * 4 * 6));
        assert_eq!(parent.capacity([1, 65535, 1]), 10 * 4 * 6);
        validate(parent.compute.source());
    }

    #[test]
    fn mesh_fanout_from_a_gpu_buffer_keeps_parent_writes() {
        let parent = Amplification::parse(fixture!("fanout.as"), 8).unwrap();
        assert!(parent.compute.writes_mesh_uavs(&parent.resources));
        assert_eq!(parent.indirect_capacity(), None);
        assert_eq!(parent.capacity([2, 1, 1]), 65535);
        assert_eq!(parent.resources.len(), 2);
        validate(parent.compute.source());
    }

    #[test]
    fn mesh_resource_locations_survive_internal_register_allocation() {
        use crate::shaders::dxbc::BindingFile::*;
        let mesh = MeshShader::parse(fixture!("buffers.ms")).unwrap();
        assert!(mesh.compute.writes_mesh_uavs(&mesh.resources));
        let locations = mesh
            .resources
            .iter()
            .map(|r| (r.file, r.register, r.space, r.slot, r.size))
            .collect::<Vec<_>>();
        assert_eq!(
            locations,
            [(Srv, 0, 3, 0, 4), (Uav, 0, 0, 3, 4), (Cbv, 5, 2, 1, 16)]
        );
        assert_eq!(mesh.compute.storage_buffers().len(), 5);
        let parent = Amplification::parse(fixture!("buffers.as"), 8).unwrap();
        assert!(!parent.compute.writes_mesh_uavs(&parent.resources));
        assert_eq!(parent.indirect_capacity(), Some(2));
        assert_eq!(parent.resources.len(), 2);
        assert_eq!(parent.resources[0].size, 4);
        assert_eq!(parent.resources[1].slot, 1);
        validate(parent.compute.source());
        validate(mesh.compute.source());
    }

    #[test]
    fn mesh_typed_buffers_require_views_and_keep_separate_component_types() {
        use crate::shaders::dxbc::BindingFile::*;
        let mesh = MeshShader::parse(fixture!("typed.ms")).unwrap();
        assert!(mesh.compute.writes_mesh_uavs(&mesh.resources));
        let bindings = mesh
            .resources
            .iter()
            .map(|r| (r.file, r.register, r.space, r.slot, r.size))
            .collect::<Vec<_>>();
        assert_eq!(bindings, [(Srv, 3, 2, 0, 0), (Uav, 5, 2, 3, 0)]);
        assert_eq!(mesh.compute.storage_buffers().len(), 5);
        assert!(mesh.compute.textures().is_empty());
        assert!(mesh.compute.storage_textures().is_empty());
        validate(mesh.compute.source());
    }

    #[test]
    fn mesh_sample_level_keeps_its_texture_space_and_sampler() {
        use crate::shaders::dxbc::BindingFile::*;
        let mesh = MeshShader::parse(fixture!("sampled.ms")).unwrap();
        assert_eq!(mesh.compute.textures().len(), 1);
        assert_eq!(mesh.compute.samplers().len(), 1);
        let locations = mesh
            .resources
            .iter()
            .map(|r| (r.file, r.register, r.space))
            .collect::<Vec<_>>();
        assert_eq!(locations, [(Srv, 3, 2), (Uav, 5, 2), (Sampler, 0, 0)]);
        assert_eq!(mesh.compute.storage_textures().len(), 1);
        assert_eq!(mesh.compute.storage_textures()[0].slot, 3);
        validate(mesh.compute.source());
    }

    #[test]
    fn mesh_array_load_and_sample_keep_the_selected_layer() {
        use crate::shaders::dxbc::TextureDimension;
        let mesh = MeshShader::parse(fixture!("array.ms")).unwrap();
        assert_eq!(
            mesh.compute.textures()[0].dimension,
            TextureDimension::D2Array
        );
        validate(mesh.compute.source());
    }

    #[test]
    fn mesh_samplers_in_disjoint_spaces_cross_the_first_register_bank() {
        let mesh = MeshShader::parse(fixture!("many_samplers.ms")).unwrap();
        assert_eq!(mesh.compute.samplers().len(), 17);
        for (space, resource) in mesh
            .resources
            .iter()
            .filter(|r| r.file == crate::shaders::dxbc::BindingFile::Sampler)
            .enumerate()
        {
            assert_eq!(
                (resource.register, resource.space, resource.slot),
                (0, space as u32, space as u32)
            );
        }
        validate(mesh.compute.source());
    }

    #[test]
    fn mesh_shader_uses_disjoint_group_output_ranges() {
        use crate::shaders::dxbc::registers;
        let bytes = fixture!("triangle.ms");
        assert!(registers(bytes).is_err());
        let mesh = MeshShader::parse(bytes).unwrap();
        assert_eq!(mesh.layout.stride, 32);
        assert_eq!(mesh.vertex.inputs().len(), 2);
        let cs = mesh.compute;
        assert_eq!(cs.workgroup_size(), [3, 1, 1]);
        assert_eq!(cs.storage_buffers().len(), 3);
        validate(cs.source());
    }

    #[test]
    fn group_shared_memory_links_atomic_and_indexed_access() {
        use crate::shaders::dxbc::{ComputeShader, registers};
        let (tokens, _) = registers(fixture!("shared.cs")).unwrap();
        let shader = ComputeShader::parse(&tokens).unwrap();
        assert_eq!(shader.workgroup_storage_bytes(), 65 * 4);
        assert!(shader.source().contains("atomicAdd"));
        validate(shader.source());
    }

    #[test]
    fn group_shared_compare_exchange_does_not_alias_wave_scratch() {
        use crate::shaders::dxbc::{ComputeShader, registers};
        let (tokens, _) = registers(fixture!("shared_wave.cs")).unwrap();
        let shader = ComputeShader::parse(&tokens).unwrap();
        assert_eq!(shader.workgroup_storage_bytes(), 16 * 4);
        assert!(shader.source().contains("atomicCompareExchangeWeak"));
        validate(shader.source());
    }

    #[test]
    fn group_shared_float_array_uses_the_full_storage_budget() {
        use crate::shaders::dxbc::{ComputeShader, registers};
        let (tokens, _) = registers(fixture!("shared_float.cs")).unwrap();
        let shader = ComputeShader::parse(&tokens).unwrap();
        assert_eq!(shader.workgroup_storage_bytes(), 32768);
        validate(shader.source());
    }

    #[test]
    fn group_shared_rejects_incompatible_pointer_and_memory_records() {
        use crate::shaders::dxbc::container::Parts;
        let parts = Parts::parse(fixture!("shared.cs")).unwrap();
        let chunk = parts.program.unwrap().0;
        for (block, code, field, value) in [
            (8, 7, 1, 10), // another address space
            (8, 7, 2, 1),  // initializer
            (17, 8, 1, 0), // non-shared base pointer
            (17, 11, 0, u64::MAX),
            (11, 20, 6, u64::MAX), // constant GEP index
            (12, 43, 1, u64::MAX), // wrong array type
            (12, 20, 1, u64::MAX), // wrong load type
            (12, 38, 2, 11),       // unknown atomic operation
            (12, 44, 3, 1),        // volatile
        ] {
            let (stage, mut records) = decode(chunk).unwrap();
            let op = records
                .iter_mut()
                .find(|r| r.block == block && r.code == code)
                .unwrap();
            op.args[field] = value;
            assert!(
                lower::program(&parts, stage, &records, chunk.offset).is_err(),
                "{block}/{code}/{field}"
            );
        }
    }

    #[test]
    fn constant_group_address_requires_shared_result_pointer_even_for_type_zero() {
        use crate::shaders::dxbc::container::Parts;
        let parts = Parts::parse(fixture!("shared.cs")).unwrap();
        let chunk = parts.program.unwrap().0;
        let (stage, mut records) = decode(chunk).unwrap();
        let pointer = records
            .iter_mut()
            .find(|r| r.block == 17 && r.code == 8 && r.args == [0, 3])
            .unwrap();
        pointer.args[1] = 0;
        assert!(lower::program(&parts, stage, &records, chunk.offset).is_err());
    }

    #[test]
    fn lane_dependent_wave_loop_validates_with_group_wide_exit() {
        use crate::shaders::dxbc::{ComputeShader, registers};
        for (bytes, lanes) in [
            (fixture!("wave_loop.cs"), 8),
            (fixture!("wave_branch_loop.cs"), 8),
            (fixture!("wave_exit.cs"), 40),
        ] {
            let (tokens, _) = registers(bytes).unwrap();
            let shader = ComputeShader::parse(&tokens).unwrap();
            assert_eq!(shader.workgroup_storage_bytes(), (lanes + 1) * 4);
            assert!(!shader.source().contains("workgroupUniformLoad(&cs_shared["));
            validate(shader.source());
        }
    }

    #[test]
    fn texture_load_and_store_reject_typed_buffer_handles() {
        use crate::shaders::{ShaderFault, dxbc::container::Parts};
        let parts = Parts::parse(fixture!("typed.cs")).unwrap();
        let chunk = parts.program.unwrap().0;
        // Change just the kind field of t0 or u0 in a real Texture2D
        // program. Both handles use range ID 0, in different classes.
        for (fields, call_args) in [(9, 13), (11, 14)] {
            let (stage, mut records) = decode(chunk).unwrap();
            let values = values::Values::parse(&records, chunk.offset, 0, 1).unwrap();
            let md = metadata::Metadata::new(&records, &values.values, chunk.offset).unwrap();
            // The validator version already supplies an i32 10 metadata node.
            let typed_buffer = (1..=records.len() as u64)
                .find(|&id| md.number(id).ok() == Some(10))
                .unwrap();
            let declaration = records
                .iter_mut()
                .find(|r| r.block == 15 && r.code == 3 && r.args.len() == fields)
                .unwrap();
            declaration.args[6] = typed_buffer;
            let call = records
                .iter()
                .find(|r| r.block == 12 && r.code == 34 && r.args.len() == call_args)
                .unwrap();
            let error = lower::program(&parts, stage, &records, chunk.offset).unwrap_err();
            assert_eq!(
                (error.fault, error.byte_offset),
                (ShaderFault::Invalid, call.offset)
            );
        }
    }

    #[test]
    fn dimension_queries_reject_undefined_components() {
        use crate::shaders::dxbc::container::Parts;
        for (bytes, lane) in [
            (fixture!("dimensions.cs"), 1),
            (fixture!("typed_dims.cs"), 2),
        ] {
            let parts = Parts::parse(bytes).unwrap();
            let chunk = parts.program.unwrap().0;
            let (stage, mut records) = decode(chunk).unwrap();
            let extract = records
                .iter_mut()
                .find(|r| r.block == 12 && r.code == 26)
                .unwrap();
            extract.args[1] = lane;
            assert!(lower::program(&parts, stage, &records, chunk.offset).is_err());
        }
    }

    #[test]
    fn loop_latch_requires_a_dominating_header_and_visible_inputs() {
        use crate::shaders::dxbc::container::Parts;
        let parts = Parts::parse(fixture!("branch_loop.cs")).unwrap();
        let chunk = parts.program.unwrap().0;
        for (code, original, field, replacement) in [
            // Block 3 belongs to only one branch of the loop.
            (11, &[6, 2, 1][..], 1, 3),
            // The eleventh later value is defined only in that branch.
            (16, &[3, 27, 5, 26, 1][..], 1, 23),
            // The exit cannot provide an incoming value to the header.
            (16, &[3, 27, 5, 26, 1][..], 2, 6),
        ] {
            let (stage, mut records) = decode(chunk).unwrap();
            let op = records
                .iter_mut()
                .find(|r| r.block == 12 && r.code == code && r.args == original)
                .unwrap();
            op.args[field] = replacement;
            assert!(lower::program(&parts, stage, &records, chunk.offset).is_err());
        }
    }

    #[test]
    fn loop_phi_cannot_use_a_result_from_the_exit_block() {
        use crate::shaders::dxbc::container::Parts;
        let parts = Parts::parse(fixture!("loop.cs")).unwrap();
        let chunk = parts.program.unwrap().0;
        let (stage, mut records) = decode(chunk).unwrap();
        let op = records
            .iter_mut()
            .find(|r| r.block == 12 && r.code == 16)
            .unwrap();
        // Seven value IDs after the first loop phi is the exit phi.
        op.args[1] = 15;
        assert!(lower::program(&parts, stage, &records, chunk.offset).is_err());
    }

    fn validate(source: &str) {
        let module = naga::front::wgsl::parse_str(source)
            .unwrap_or_else(|e| panic!("{}", e.emit_to_string(source)));
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap();
    }
}
