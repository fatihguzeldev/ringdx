use super::{
    ComputeInput, Op, Program, Register, RegisterIndex, RelativeIndex, RelativeRegister, Source,
    Step,
};
use crate::shaders::ShaderError;

const DIVERGENT: usize = 0;
const ENTRY: usize = 1;
const DEFERRED: usize = 2;
const TEMP_BASE: usize = 3;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Block {
    If,
    Switch,
    Loop,
}

#[derive(Clone, Copy)]
struct Frame {
    kind: Block,
    node: usize,
    instruction: usize,
    alternative: bool,
    parent: Option<usize>,
}

pub(super) fn lower_control(program: &mut Program) -> Result<(), ShaderError> {
    if !program
        .instructions
        .iter()
        .any(|step| matches!(step, Step::Barrier { .. }))
        || !program.instructions.iter().any(|step| {
            matches!(
                step,
                Step::If { .. } | Step::Switch(_) | Step::Loop { .. } | Step::Return(Some(_))
            )
        })
    {
        return Ok(());
    }

    let mut dependence = Dependence(vec![Vec::new(); TEMP_BASE + 4 * program.temporaries]);
    let mut frames: Vec<Frame> = Vec::new();
    let mut blocks: Vec<usize> = Vec::new();
    let mut returned = ENTRY;
    let mut sites = Vec::new();
    let mut candidates = Vec::new();
    for (index, step) in program.instructions.iter().enumerate() {
        let scope = blocks.last().copied();
        let control = scope.map_or(ENTRY, |frame| frames[frame].node);
        match step {
            Step::If { condition, .. } | Step::Switch(condition) => {
                let node = dependence.node();
                dependence.link(control, node);
                dependence.value(condition.register, condition.swizzle[0], node);
                candidates.push((index, node, returned));
                blocks.push(frames.len());
                frames.push(Frame {
                    kind: if matches!(step, Step::Switch(_)) {
                        Block::Switch
                    } else {
                        Block::If
                    },
                    node,
                    instruction: index,
                    alternative: false,
                    parent: scope,
                });
            }
            Step::Loop { .. } => {
                let node = dependence.node();
                dependence.link(control, node);
                blocks.push(frames.len());
                frames.push(Frame {
                    kind: Block::Loop,
                    node,
                    instruction: index,
                    alternative: false,
                    parent: scope,
                });
            }
            Step::Else => {
                let frame = frames[scope.unwrap()];
                *blocks.last_mut().unwrap() = frames.len();
                frames.push(Frame {
                    alternative: true,
                    ..frame
                });
            }
            Step::EndIf | Step::EndSwitch | Step::EndLoop => {
                blocks.pop();
            }
            Step::Jump { exits, condition } => {
                let target = blocks
                    .iter()
                    .rev()
                    .map(|&frame| &frames[frame])
                    .find(|frame| {
                        frame.kind == Block::Loop || *exits && frame.kind == Block::Switch
                    })
                    .expect("bound DXBC jump target")
                    .node;
                dependence.link(control, target);
                if let Some((condition, _)) = condition {
                    let node = dependence.node();
                    dependence.link(control, node);
                    dependence.value(condition.register, condition.swizzle[0], node);
                    dependence.link(node, target);
                    candidates.push((index, node, returned));
                }
            }
            Step::Return(condition) => {
                let node = dependence.node();
                dependence.link(control, node);
                dependence.link(returned, node);
                if let Some((condition, _)) = condition {
                    dependence.value(condition.register, condition.swizzle[0], node);
                    candidates.push((index, node, returned));
                }
                returned = node;
                for frame in blocks
                    .iter()
                    .map(|&index| &frames[index])
                    .filter(|frame| frame.kind == Block::Loop)
                {
                    dependence.link(node, frame.node);
                }
            }
            Step::Write(inst) => {
                if let Some(status) = inst.feedback {
                    let feedback = dependence.node();
                    dependence.link(control, feedback);
                    dependence.link(DEFERRED, feedback);
                    dependence.assign(Some(status), feedback, &[], false);
                }
                let sources = &inst.sources[..inst.source_count];
                let resource = match inst.operation {
                    Op::Load | Op::LoadMs | Op::LoadTyped | Op::LoadTypedBuffer => {
                        Some(sources[1].register)
                    }
                    Op::LoadRaw | Op::LoadStructured => {
                        sources.last().map(|source| source.register)
                    }
                    _ => None,
                };
                // Read-only bindings cannot overlap drawable writes. A fetch can
                // therefore be uniform if every lane uses the same address and inputs.
                // A fixed TGSM address between two converged shared-memory
                // barriers has one value for the whole group. The enclosing
                // control and both rendezvous are still checked below.
                let sync = |step: Option<&Step>| {
                    matches!(
                        step,
                        Some(Step::Barrier {
                            shared: true,
                            rendezvous: true,
                            ..
                        })
                    )
                };
                let broadcast = matches!(inst.operation, Op::LoadRaw)
                    && matches!(resource, Some(Register::GroupShared(_)))
                    && matches!(sources[0].register, Register::Immediate(_))
                    && sync(program.instructions.get(index.wrapping_sub(1)))
                    && sync(program.instructions.get(index + 1));
                let mutable = !broadcast
                    && resource.is_some_and(|register| !matches!(register, Register::Resource(_)));
                // Prior writes remain in this dependency graph. Even equal integer
                // operands can leave stale divergence in the destination lane.
                let same_operands = matches!(inst.operation, Op::Xor | Op::CompareInt(..))
                    && sources[0].register == sources[1].register
                    && sources[0].swizzle == sources[1].swizzle;
                let value = if mutable || same_operands || inst.min_lod.is_some() {
                    let value = dependence.node();
                    dependence.link(control, value);
                    dependence.link(DEFERRED, value);
                    value
                } else {
                    control
                };
                dependence.assign(
                    Some((inst.destination, inst.mask)),
                    value,
                    sources,
                    resource.is_some()
                        || inst.operation.samples()
                        || matches!(inst.operation, Op::Dot(_) | Op::ResourceInfo(_)),
                );
            }
            Step::SinCos {
                sine,
                cosine,
                source,
                ..
            } => {
                for result in [*sine, *cosine] {
                    dependence.assign(result, control, std::slice::from_ref(source), false);
                }
            }
            Step::IntegerPair {
                destinations,
                sources,
                ..
            } => {
                for result in destinations {
                    dependence.assign(*result, control, sources, false);
                }
            }
            Step::Atomic(inst) => dependence.assign(inst.destination, DIVERGENT, &[], false),
            Step::Counter { destination, .. } => {
                dependence.assign(*destination, DIVERGENT, &[], false)
            }
            Step::Barrier {
                rendezvous, offset, ..
            } => {
                sites.push((index, scope, control, returned, *rendezvous, *offset));
            }
            _ => {}
        }
    }

    let divergent = dependence.affected(DIVERGENT);
    let deferred = dependence.affected(DEFERRED);
    let uniform = |node: usize| !divergent[node] && !deferred[node];
    for (index, scope, control, returned, rendezvous, offset) in sites {
        if uniform(control) && uniform(returned) {
            continue;
        }
        if rendezvous && !deferred[control] && !deferred[returned] {
            return Err(ShaderError::unsupported(
                offset,
                "DXBC thread-group barrier requires provably uniform control",
            ));
        }
        // Some selectors cannot be proven uniform from their dependencies.
        // The scheduler verifies that the lanes agree before releasing a rendezvous.
        if rendezvous || !uniform(returned) {
            program.schedule_fences = true;
            continue;
        }
        let mut branches = Vec::new();
        for frame in std::iter::successors(scope, |&frame| frames[frame].parent)
            .map(|frame| frames[frame])
            .take_while(|frame| !uniform(frame.node))
        {
            if frame.kind != Block::If {
                program.schedule_fences = true;
                break;
            }
            branches.push((frame.instruction, frame.alternative));
        }
        program.split_fences.insert(index, branches);
    }
    if program.schedule_fences {
        program.split_fences.clear();
        return Ok(());
    }
    program.uniform_controls = candidates
        .into_iter()
        .filter_map(|(index, condition, returned)| {
            (uniform(condition) && uniform(returned)).then_some(index)
        })
        .collect();
    Ok(())
}

struct Dependence(Vec<Vec<usize>>);

impl Dependence {
    fn node(&mut self) -> usize {
        let node = self.0.len();
        self.0.push(Vec::new());
        node
    }

    fn link(&mut self, from: usize, to: usize) {
        if from != ENTRY && from != to {
            self.0[from].push(to);
        }
    }

    fn index(&mut self, index: RelativeIndex, to: usize) {
        match index.register {
            RelativeRegister::Temp(register) => {
                self.link(TEMP_BASE + 4 * register as usize + index.lane as usize, to);
            }
            RelativeRegister::IndexableTemp { .. } => self.link(DEFERRED, to),
        }
    }

    fn value(&mut self, value: Register, lane: u8, to: usize) {
        match value {
            Register::Temp(register) => {
                self.link(TEMP_BASE + 4 * register as usize + lane as usize, to)
            }
            Register::Immediate(_)
            | Register::ComputeInput(ComputeInput::Group)
            | Register::ConstantBuffer { .. }
            | Register::Resource(_)
            | Register::Sampler(_)
            | Register::Uav(_)
            | Register::GroupShared(_)
            | Register::Rasterizer => {}
            Register::IndexableTemp { .. } => self.link(DEFERRED, to),
            Register::RelativeConstantBuffer { index, .. } => self.index(index, to),
            Register::LiteralBuffer { index, .. } => {
                if let RegisterIndex::Relative(index) = index {
                    self.index(index, to);
                }
            }
            Register::UniformConstantBuffer { slot, index } => {
                self.index(slot, to);
                if let RegisterIndex::Relative(index) = index {
                    self.index(index, to);
                }
            }
            _ => self.link(DIVERGENT, to),
        }
    }

    fn assign(
        &mut self,
        result: Option<(Register, u8)>,
        control: usize,
        sources: &[Source],
        vector: bool,
    ) {
        let Some((Register::Temp(register), mask)) = result else {
            return;
        };
        for lane in 0..4 {
            if mask & (1 << lane) == 0 {
                continue;
            }
            let node = TEMP_BASE + 4 * register as usize + lane;
            self.link(control, node);
            for source in sources {
                if vector {
                    for component in source.swizzle {
                        self.value(source.register, component, node);
                    }
                } else {
                    self.value(source.register, source.swizzle[lane], node);
                }
            }
        }
    }

    fn affected(&self, root: usize) -> Vec<bool> {
        let mut marked = vec![false; self.0.len()];
        marked[root] = true;
        let mut pending = vec![root];
        while let Some(node) = pending.pop() {
            for &target in &self.0[node] {
                if !std::mem::replace(&mut marked[target], true) {
                    pending.push(target);
                }
            }
        }
        marked
    }
}
