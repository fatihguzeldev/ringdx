//! Freeze root state at recording, and build the physical tables at queue acceptance.
//! Only the GPU reads addresses or constants from a live argument record.
use super::super::{
    IndirectOperation, commands::Command, draw::Binding, state::ResourceState as S,
};
use super::*;
use crate::graphics::{CountedIndirect, modern::BufferMemory};
use crate::shaders::dxbc::dispatch_roots::{Argument, Layout as Stream};

struct Field {
    index: usize,
    offset: u32,
    first: u32,
    kind: Kind,
}
pub(crate) struct Layout {
    signature: Rc<Signature>,
    fields: Vec<Field>,
    pub(crate) ia: Vec<u32>,
    pub(crate) width: u32,
}
impl Layout {
    pub(crate) fn new(signature: Rc<Signature>) -> Self {
        Self {
            signature,
            fields: vec![],
            ia: vec![],
            width: 0,
        }
    }
    pub(crate) fn view(&mut self) {
        self.ia.push(self.width);
        self.width += 16;
    }
    pub(crate) fn push(&mut self, index: u32, kind: Kind, first: u32) -> Result<()> {
        let index = index as usize;
        let expected = self
            .signature
            .parameters
            .get(index)
            .ok_or(Error::INVALID_ARGUMENT)?
            .kind;
        let size = match (kind, expected) {
            (Kind::Constants(n), Kind::Constants(cap))
                if n != 0 && first <= cap && n <= cap - first =>
            {
                n * 4
            }
            (Kind::Cbv | Kind::Srv | Kind::Uav, k) if k == kind && first == 0 => 8,
            _ => return Err(Error::INVALID_ARGUMENT),
        };
        if let Some(old) = self.fields.iter().rev().find(|f| f.index == index) {
            let Kind::Constants(n) = old.kind else {
                return Err(Error::INVALID_ARGUMENT);
            };
            if first < old.first + n {
                return Err(Error::INVALID_ARGUMENT);
            }
        }
        self.fields.push(Field {
            index,
            kind,
            first,
            offset: self.width,
        });
        self.width += size;
        Ok(())
    }
    pub(crate) fn finish(&self) -> Result<()> {
        if self.fields.is_empty() {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(())
    }
}

pub(in crate::direct3d::d3d12) struct Pending {
    pub(in crate::direct3d::d3d12) layout: Rc<Layout>,
    pipeline: Rc<Pipeline>,
    args: Arguments,
    stream: bool,
    pub(in crate::direct3d::d3d12) draw_fields: Option<Vec<[u32; 4]>>,
}

impl State {
    pub(in crate::direct3d::d3d12) fn indirect(
        &mut self,
        layout: &Rc<Layout>,
        op: IndirectOperation,
        max: u32,
        counted: bool,
    ) -> Result<Pending> {
        let graphics = op != IndirectOperation::Dispatch;
        let pipeline = self.pipeline.as_ref().ok_or(Error::INVALID_ARGUMENT)?;
        let args = if graphics {
            &mut self.graphics
        } else {
            &mut self.compute
        };
        if pipeline.graphics_stage() != graphics
            || pipeline.mesh_stage() != (op == IndirectOperation::DispatchMesh)
            || pipeline.root != layout.signature
            || args.root.as_ref() != Some(&layout.signature)
            || matches!(&pipeline.program, Program::Graphics(pso) if !pso.accepts_topology(self.topology))
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let multiple_writes = layout
            .fields
            .iter()
            .filter(|f| f.kind == Kind::Uav)
            .nth(1)
            .is_some();
        let stream = (max > 1 || max == 1 && multiple_writes) && op == IndirectOperation::Dispatch;
        let draw_fields = if matches!(op, IndirectOperation::Draw | IndirectOperation::DrawIndexed)
            && (max > 1 && (counted || !layout.ia.is_empty()) || max > 0 && multiple_writes)
        {
            let mut fields = Vec::new();
            for f in &layout.fields {
                for input in &pipeline.inputs {
                    if pipeline.root.regions[input.region].index != f.index {
                        continue;
                    }
                    let Destination::Shader(stage) = input.stage else {
                        unreachable!()
                    };
                    let (slot, count) = match f.kind {
                        Kind::Srv => (CountedIndirect::srv_root(stage, input.slot), 0),
                        Kind::Uav => (CountedIndirect::uav_root(input.slot), 0),
                        Kind::Cbv | Kind::Constants(_) => {
                            let slot = match stage {
                                Stage::Vertex => input.slot,
                                Stage::Pixel => 14 + input.slot,
                                _ => return Err(Error::UNSUPPORTED),
                            };
                            (
                                slot,
                                if let Kind::Constants(n) = f.kind {
                                    n
                                } else {
                                    0
                                },
                            )
                        }
                        Kind::Table(_) => unreachable!(),
                    };
                    fields.push([slot, f.offset / 4, f.first, count]);
                }
            }
            Some(fields)
        } else {
            None
        };
        let saved = args.clone();
        for f in &layout.fields {
            match f.kind {
                Kind::Constants(n) => {
                    args.constants(f.index as u32, f.first, &vec![0; n as usize * 4])?
                }
                _ => args.values[f.index] = Value::Empty,
            }
        }
        args.bound = false;
        Ok(Pending {
            layout: layout.clone(),
            pipeline: pipeline.clone(),
            args: saved,
            stream,
            draw_fields,
        })
    }
}

pub(in crate::direct3d::d3d12) struct Resolved {
    pub(in crate::direct3d::d3d12) binding: Command,
    pub(in crate::direct3d::d3d12) stream: Option<Stream>,
    pub(in crate::direct3d::d3d12) transfers: Vec<Transfer>,
}
pub(in crate::direct3d::d3d12) struct Transfer {
    pub(in crate::direct3d::d3d12) memory: BufferMemory,
    pub(in crate::direct3d::d3d12) source: u32,
    pub(in crate::direct3d::d3d12) destination: u32,
    pub(in crate::direct3d::d3d12) bytes: u32,
    pub(in crate::direct3d::d3d12) state: S,
}
impl Pending {
    pub(in crate::direct3d::d3d12) fn resolve(&self, live: &[Buffer]) -> Result<Resolved> {
        let mut args = self.args.clone();
        let mut transfers = Vec::new();
        let mut fields = Vec::new();
        let mut shared_writes = None;
        for f in &self.layout.fields {
            let mut required = 0;
            let mut visibility = 0;
            let mut slot = 0;
            for input in &self.pipeline.inputs {
                if self.pipeline.root.regions[input.region].index != f.index {
                    continue;
                }
                required = required.max(input.size);
                slot = input.slot;
                visibility |= if matches!(input.stage, Destination::Shader(Stage::Pixel)) {
                    S::PIXEL_SHADER_RESOURCE.0
                } else {
                    S::NON_PIXEL_SHADER_RESOURCE.0
                };
            }
            if required == 0 {
                continue;
            }
            if self.stream {
                use crate::shaders::dxbc::StorageAccess;
                let arg = match f.kind {
                    Kind::Constants(count) => Argument::Words {
                        slot,
                        first: f.first,
                        count,
                    },
                    Kind::Cbv => Argument::Constant(slot),
                    Kind::Srv => Argument::Storage(slot, StorageAccess::ReadOnly),
                    Kind::Uav => Argument::Storage(slot, StorageAccess::ReadWrite),
                    Kind::Table(_) => unreachable!(),
                };
                fields.push((f.offset, arg));
            }
            let (memory, bytes, state) = match f.kind {
                Kind::Constants(n) => {
                    let memory = match &args.values[f.index] {
                        Value::Constants(initial) => BufferMemory::new(initial.clone().into()),
                        Value::Indirect(memory) => memory.clone(),
                        _ => {
                            let Kind::Constants(count) =
                                self.layout.signature.parameters[f.index].kind
                            else {
                                unreachable!()
                            };
                            BufferMemory::zeroed(count.div_ceil(4) * 16)
                        }
                    };
                    (memory, n * 4, S::COMMON)
                }
                Kind::Cbv => (
                    BufferMemory::zeroed(required),
                    required,
                    S::VERTEX_AND_CONSTANT_BUFFER,
                ),
                Kind::Srv | Kind::Uav => {
                    let writable = f.kind == Kind::Uav;
                    let packed = self.stream || self.draw_fields.is_some();
                    let memory = if packed && writable {
                        if shared_writes.is_none() {
                            let bytes = live
                                .iter()
                                .filter(|b| b.allows_uav())
                                .try_fold(4u32, |n, b| {
                                    n.checked_add(b.size() & !3).ok_or(Error::UNSUPPORTED)
                                })?;
                            shared_writes = Some(BufferMemory::indirect_uavs(bytes));
                        }
                        shared_writes.as_ref().unwrap().clone()
                    } else {
                        let mut size = required;
                        for b in live.iter().filter(|b| !writable || b.allows_uav()) {
                            size = if packed {
                                size.checked_add(b.size() & !3).ok_or(Error::UNSUPPORTED)?
                            } else {
                                size.max(b.size())
                            };
                        }
                        BufferMemory::zeroed(if packed { size } else { size - size % required })
                    };
                    (
                        memory.clone(),
                        memory.size(),
                        if writable {
                            S::UNORDERED_ACCESS
                        } else {
                            S(visibility)
                        },
                    )
                }
                Kind::Table(_) => unreachable!(),
            };
            args.values[f.index] = Value::Indirect(memory.clone());
            transfers.push(Transfer {
                memory,
                source: f.offset,
                destination: f.first * 4,
                bytes,
                state,
            });
        }
        let stream = self.stream.then_some(Stream {
            action: self.layout.width,
            fields,
        });
        let binding = match &self.pipeline.program {
            Program::Compute(_) => Command::Compute(self.pipeline.compute_table(&args)?),
            Program::Graphics(pso) if self.pipeline.inputs.is_empty() => {
                Command::Graphics(Binding::Pipeline(pso.clone()))
            }
            Program::Graphics(_) => {
                Command::Graphics(Binding::Table(self.pipeline.graphics_table(&args)?))
            }
        };
        Ok(Resolved {
            binding,
            transfers,
            stream,
        })
    }
}
