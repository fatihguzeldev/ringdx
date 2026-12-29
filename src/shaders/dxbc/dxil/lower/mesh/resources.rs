//! Internal dispatch records occupy the first registers in the generated CS.
//! Keep guest locations for root-signature matching and relocate only the
//! operands emitted by guest DXIL handles.
use super::super::super::{
    declarations::{structure_stride, uav},
    values::HandleIndex,
};
use super::super::ShaderError;
use super::{Metadata, Result, Signatures, invalid};
use crate::shaders::dxbc::BindingFile as File;

#[derive(Clone)]
pub(crate) struct MeshResource {
    pub file: File,
    pub slot: u32,
    pub register: u32,
    pub space: u32,
    pub size: u32,
    id: u32,
}

impl MeshResource {
    pub(in crate::shaders::dxbc::dxil) fn handle(
        resources: &[Self],
        class: u32,
        id: u32,
        register: u32,
        at: usize,
    ) -> Result<HandleIndex> {
        let file = match class {
            0 => File::Srv,
            1 => File::Uav,
            2 => File::Cbv,
            3 => File::Sampler,
            _ => return Err(invalid(at)),
        };
        let resource = resources
            .iter()
            .find(|r| r.file == file && r.id == id && r.register == register)
            .ok_or_else(|| invalid(at))?;
        Ok(HandleIndex::Linked {
            id,
            slot: resource.slot,
        })
    }
}

pub(super) fn declare(
    md: &Metadata<'_>,
    node: u64,
    used: Option<&std::collections::BTreeSet<usize>>,
    words: &mut Vec<u32>,
    reads: u32,
    writes: u32,
    at: usize,
) -> Result<Signatures> {
    // The generated shader is compute. Pixel-only UAV flags cannot be used.
    let mut result = Signatures {
        stage: 5,
        ..Default::default()
    };
    if node == 0 {
        return Ok(result);
    }
    let [srvs, uavs, cbvs, samplers] = *md.node(node)? else {
        return Err(ShaderError::unsupported(at, "mesh descriptor kind"));
    };
    for (file, list, base) in [
        (File::Srv, srvs, reads),
        (File::Uav, uavs, writes),
        (File::Cbv, cbvs, 1),
        (File::Sampler, samplers, 0),
    ] {
        let ranges = md.node(list)?;
        let mut next = base;
        for &item in ranges {
            let [id, global, _, space, register, count, kind, ref extra @ ..] = *md.node(item)?
            else {
                return Err(invalid(at));
            };
            if let Some(used) = used {
                let super::Value::LibraryGlobal {
                    id: global, count, ..
                } = md.value(global)?
                else {
                    return Err(invalid(at));
                };
                if !used.contains(&global) {
                    continue;
                }
                let class = match file {
                    File::Srv => 0,
                    File::Uav => 1,
                    File::Cbv => 2,
                    File::Sampler => 3,
                };
                if count.is_some()
                    || result
                        .library
                        .insert(global, (class, md.number(id)?, md.number(register)?))
                        .is_some()
                {
                    return Err(invalid(at));
                }
            }
            if next as usize >= file.limit() {
                return Err(ShaderError::unsupported(at, "mesh resource count"));
            }
            let (id, space, register, kind) = (
                md.number(id)?,
                md.number(space)?,
                md.number(register)?,
                md.number(kind)?,
            );
            if md.number(count)? != 1 {
                return Err(ShaderError::unsupported(at, "mesh descriptor range"));
            }
            if result.mesh_resources.iter().any(|r| {
                r.file == file && (r.id == id || (r.register == register && r.space == space))
            }) {
                return Err(invalid(at));
            }
            let slot = next;
            next += 1;
            let size = match (file, kind, extra) {
                (File::Cbv, 1..=65536, _) => {
                    let rows = kind.div_ceil(16);
                    words.extend([0x0400_0859, 0x0020_8e46, slot, rows]);
                    rows * 16
                }
                (File::Sampler, 0 | 1, [0]) => {
                    words.extend([0x0300_005a | kind << 11, 0x0010_6000, slot]);
                    0
                }
                (File::Srv | File::Uav, 1..=10, _) => {
                    let write = file == File::Uav;
                    let (controls, component) =
                        result.declare_view(md, (u32::from(write), id), kind, extra, at)?;
                    let (opcode, operand) = if write {
                        (0x0400_009c, 0x0011_e000)
                    } else {
                        (0x0400_0058, 0x0010_7000)
                    };
                    words.extend([opcode | controls, operand, slot, component]);
                    0
                }
                (File::Srv | File::Uav, 11 | 12, _) => {
                    let (write, layout) = match (file, extra) {
                        (File::Srv, [samples, layout]) if md.number(*samples)? == 0 => {
                            (None, *layout)
                        }
                        (File::Uav, _) => {
                            let (flags, layout) = uav(md, kind, extra, false, at)?;
                            if flags & (1 << 23) != 0 {
                                return Err(ShaderError::unsupported(at, "mesh UAV counter"));
                            }
                            (Some(flags), layout)
                        }
                        _ => return Err(ShaderError::unsupported(at, "mesh view flags")),
                    };
                    buffer(md, words, slot, write, kind, layout, at)?
                }
                _ => return Err(ShaderError::unsupported(at, "mesh resource type")),
            };
            result.mesh_resources.push(MeshResource {
                file,
                slot,
                register,
                space,
                size,
                id,
            });
        }
    }
    if used.is_some_and(|globals| globals.len() != result.library.len()) {
        return Err(invalid(at));
    }
    Ok(result)
}

fn buffer(
    md: &Metadata<'_>,
    words: &mut Vec<u32>,
    slot: u32,
    write: Option<u32>,
    kind: u32,
    layout: u64,
    at: usize,
) -> Result<u32> {
    let (opcode, operand) = match write {
        Some(flags) => (157 | flags, 0x0011_e000),
        None => (161, 0x0010_7000),
    };
    if kind == 11 && layout == 0 {
        words.extend([0x0300_0000 | opcode, operand, slot]);
        Ok(4)
    } else if kind == 12 {
        let stride = structure_stride(md, layout, at)?;
        words.extend([0x0400_0000 | (opcode + 1), operand, slot, stride]);
        Ok(stride)
    } else {
        Err(invalid(at))
    }
}
