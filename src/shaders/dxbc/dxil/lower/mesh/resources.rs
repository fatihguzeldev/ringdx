//! Internal dispatch records occupy the first registers in the generated CS.
//! Keep guest locations for root-signature matching and relocate only the
//! operands emitted by guest DXIL handles.
use super::super::super::{
    declarations::{structure_stride, texture_component},
    values::HandleIndex,
};
use super::super::ShaderError;
use super::{Metadata, Result, Signatures, invalid};
use crate::shaders::dxbc::BindingFile as File;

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
    words: &mut Vec<u32>,
    reads: u32,
    writes: u32,
    at: usize,
) -> Result<Signatures> {
    let mut result = Signatures::default();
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
        if ranges.len() > file.limit().saturating_sub(base as usize) {
            return Err(ShaderError::unsupported(at, "mesh resource count"));
        }
        for (n, &item) in ranges.iter().enumerate() {
            let [id, _, _, space, register, count, kind, ref extra @ ..] = *md.node(item)? else {
                return Err(invalid(at));
            };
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
            let slot = base + n as u32;
            let size = match (file, kind, extra) {
                (File::Cbv, 1..=65536, _) => {
                    let rows = kind.div_ceil(16);
                    words.extend([0x0400_0059, 0x0020_8e46, slot, rows]);
                    rows * 16
                }
                (File::Sampler, 0, [0]) => {
                    words.extend([0x0300_005a, 0x0010_6000, slot]);
                    0
                }
                (File::Srv | File::Uav, 2 | 10..=12, _) | (File::Srv, 7, _) => {
                    let write = file == File::Uav;
                    let layout = match (file, extra) {
                        (File::Srv, [samples, layout]) if md.number(*samples)? == 0 => *layout,
                        (File::Uav, [coherent, counter, rov, layout])
                            if [
                                md.number(*coherent)?,
                                md.number(*counter)?,
                                md.number(*rov)?,
                            ] == [0; 3] =>
                        {
                            *layout
                        }
                        _ => return Err(ShaderError::unsupported(at, "mesh view flags")),
                    };
                    if matches!(kind, 2 | 7 | 10) {
                        let component = texture_component(md, layout, at)?;
                        let (opcode, operand) = if write {
                            (0x0400_009c, 0x0011_e000)
                        } else {
                            (0x0400_0058, 0x0010_7000)
                        };
                        let dimension = match kind {
                            7 => {
                                result.texture_arrays.insert(id);
                                8
                            }
                            10 => {
                                result
                                    .typed_buffers
                                    .insert((u32::from(write), id), component == 0x5555);
                                1
                            }
                            _ => 3,
                        };
                        words.extend([opcode | dimension << 11, operand, slot, component]);
                        0
                    } else {
                        buffer(md, words, slot, write, kind, layout, at)?
                    }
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
    Ok(result)
}

fn buffer(
    md: &Metadata<'_>,
    words: &mut Vec<u32>,
    slot: u32,
    write: bool,
    kind: u32,
    layout: u64,
    at: usize,
) -> Result<u32> {
    let (opcode, operand) = if write {
        (157, 0x0011_e000)
    } else {
        (161, 0x0010_7000)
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
