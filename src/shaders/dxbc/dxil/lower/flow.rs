//! Reconstruct reducible branches and loops, routing exits and extra back edges by lane.
//! SSA phi assignments belong to the incoming edge, before the join.
use super::{Body, Record, Result, ShaderError, Value, Values, invalid};
use std::collections::BTreeMap;

mod exits;
mod switch;
use switch::Switch;

enum Exit {
    Switch(Box<Switch>),
    Return,
    Jump(usize),
    Branch(Value, usize, usize),
}

const MAX_BLOCKS: usize = 1024;
type Dominators = [u64; MAX_BLOCKS / 64];

fn visible(blocks: &[Block], scope: &Dominators, index: usize) -> bool {
    let def = blocks.partition_point(|block| block.value_end <= index);
    scope[def / 64] & (1 << (def % 64)) != 0
}

struct Block {
    value_end: usize,
    phi_end: u32,
    temp_end: u32,
    scope: Dominators,
    code: Vec<u32>,
    exit: Exit,
    join: usize,
    latch: Option<usize>,
    visited: bool,
    waves: Vec<super::wave::Call>,
}

struct Phi {
    dst: Value,
    input: BTreeMap<usize, (usize, usize)>,
}

struct Loop {
    header: usize,
    latch: usize,
    join: usize,
    early: bool,
}

struct Graph {
    blocks: Vec<Block>,
    phis: Vec<Vec<Phi>>,
}

impl Graph {
    fn parse<'a>(
        body: &mut Body,
        values: &mut Values,
        ops: impl Iterator<Item = &'a Record>,
        count: usize,
    ) -> Result<Self> {
        if !(2..=MAX_BLOCKS).contains(&count) {
            return Err(ShaderError::unsupported(body.at, "DXIL block count"));
        }
        let mut blocks = Vec::with_capacity(count);
        let mut phis: Vec<Vec<Phi>> = (0..count).map(|_| Vec::new()).collect();
        // All non-loop edges go forward. Intersect predecessor scopes once,
        // so a definition in a sibling branch cannot escape without a phi.
        let mut scopes = vec![[u64::MAX; MAX_BLOCKS / 64]; count];
        scopes[0].fill(0);
        let mut entering = true;
        let mut prefix = true;
        let mut phi_end = body.temps;
        body.waves = Some(Vec::new());
        for r in ops {
            let at = r.offset;
            let bad = || invalid(at);
            let id = blocks.len();
            let target = |i: u64| {
                usize::try_from(i)
                    .ok()
                    .filter(|&i| i < count)
                    .ok_or_else(bad)
            };
            if id == count {
                return Err(bad());
            }
            // A routed region emits blocks in forward order. Reject a
            // disconnected block before it can be mistaken for a valid path.
            if entering {
                if scopes[id][id / 64] & (1 << (id % 64)) != 0 {
                    return Err(bad());
                }
                scopes[id][id / 64] |= 1 << (id % 64);
                entering = false;
            }
            let allowed = |index| visible(&blocks, &scopes[id], index);
            let exit = match (r.code, r.args.as_slice()) {
                (19, _) if id != 0 => return Err(bad()),
                (10, []) => Exit::Return,
                (11, &[dest]) => Exit::Jump(target(dest)?),
                (11, &[yes, no, c]) if yes != no => {
                    let test = values.relative(c, at, allowed)?;
                    if !test.is_boolean() {
                        return Err(bad());
                    }
                    Exit::Branch(test, target(yes)?, target(no)?)
                }
                (12, [ty, selector, default, cases @ ..]) if !values.scalar_float(*ty, at)? => {
                    let selector = values.relative(*selector, at, allowed)?;
                    Exit::Switch(Box::new(Switch::parse(
                        selector,
                        target(*default)?,
                        cases,
                        values,
                        target,
                        at,
                    )?))
                }
                (16, [ty, args @ ..])
                    if id != 0 && prefix && !args.is_empty() && args.len().is_multiple_of(2) =>
                {
                    let dst = if values.is_i1(*ty) {
                        Value::Predicate(body.temp()?)
                    } else if values.is_i16(*ty) {
                        Value::ShortReg(body.temp()?)
                    } else if values.is_i64(*ty) {
                        Value::Wide {
                            lo: body.temp()?,
                            hi: body.temp()?,
                        }
                    } else {
                        Body::result(body.temp()?, values.scalar_float(*ty, at)?)
                    };
                    let mut input = BTreeMap::new();
                    for pair in args.chunks_exact(2) {
                        // LLVM phi operands use signed relative value IDs. Loop
                        // back edges can refer to a value defined later.
                        let delta = usize::try_from(pair[0] >> 1).map_err(|_| bad())?;
                        let base = values.values.len();
                        let index = if pair[0] & 1 == 0 {
                            base.checked_sub(delta)
                        } else {
                            base.checked_add(delta)
                        }
                        .ok_or_else(bad)?;
                        let from = target(pair[1])?;
                        if pair[0] == 1 {
                            return Err(bad());
                        }
                        // LLVM records one incoming value per edge, even when
                        // several switch labels go straight to the same join.
                        let (value, edges) = input.entry(from).or_insert((index, 0usize));
                        if *value != index {
                            return Err(bad());
                        }
                        *edges += 1;
                    }
                    if body.sig.stage == 14 {
                        body.track_join(
                            dst,
                            input.values().map(|&(i, _)| values.values.get(i).copied()),
                        );
                    }
                    phi_end = body.temps;
                    phis[id].push(Phi { dst, input });
                    values.values.push(dst);
                    continue;
                }
                _ => {
                    prefix = false;
                    if let Some(value) = body.eval(r, values, allowed)? {
                        values.values.push(value);
                    }
                    continue;
                }
            };
            let scope = scopes[id];
            let mut share = |next: usize| {
                if next > id {
                    for (set, parent) in scopes[next].iter_mut().zip(scope) {
                        *set &= parent;
                    }
                }
            };
            match exit {
                Exit::Return => {}
                Exit::Jump(to) => share(to),
                Exit::Switch(ref switch) => {
                    for &to in switch.targets.keys() {
                        share(to);
                    }
                }
                Exit::Branch(_, yes, no) => {
                    share(yes);
                    share(no);
                }
            }
            blocks.push(Block {
                value_end: values.values.len(),
                phi_end,
                temp_end: body.temps,
                scope,
                code: std::mem::take(&mut body.code),
                exit,
                join: count,
                latch: None,
                visited: false,
                waves: body.waves.replace(Vec::new()).unwrap(),
            });
            entering = true;
            prefix = true;
            phi_end = body.temps;
        }
        body.waves = None;
        if blocks.len() != count || !matches!(blocks.last().unwrap().exit, Exit::Return) {
            return Err(invalid(body.at));
        }
        // Backward switch edges can contribute several identical inputs to a
        // header. Its phi was parsed before the latch targets were known.
        for (id, list) in phis.iter().enumerate() {
            for phi in list {
                for (&from, &(_, edges)) in &phi.input {
                    let expected = match &blocks[from].exit {
                        Exit::Switch(s) => {
                            s.targets.get(&id).map_or(0, Vec::len) + usize::from(s.default == id)
                        }
                        _ => 1,
                    };
                    if edges != expected {
                        return Err(invalid(body.at));
                    }
                }
            }
        }
        // Every forward successor already has a join. Intersect their
        // postdominator chains, ignoring a loop's back edge.
        fn common(blocks: &[Block], mut a: usize, mut b: usize) -> usize {
            while a != b {
                if a < b {
                    a = blocks[a].join;
                } else {
                    b = blocks[b].join;
                }
            }
            a
        }
        for id in (0..count - 1).rev() {
            let back = match blocks[id].exit {
                // For an unconditional latch the next block is only a
                // postdominator candidate. An actual exit must precede it.
                Exit::Jump(to) if to <= id => Some((to, id + 1)),
                Exit::Branch(_, a, b) if a.min(b) <= id => Some((a.min(b), a.max(b))),
                Exit::Switch(ref s)
                    if s.targets
                        .first_key_value()
                        .is_some_and(|(&key, _)| key <= id) =>
                {
                    let mut targets = s.targets.keys().copied();
                    let header = targets.next().unwrap();
                    let mut after = targets.next().ok_or_else(|| invalid(body.at))?;
                    if after <= id {
                        return Err(ShaderError::unsupported(
                            body.at,
                            "DXIL switch with multiple loop headers",
                        ));
                    }
                    for to in targets {
                        after = common(&blocks, after, to)
                    }
                    Some((header, after))
                }
                _ => None,
            };
            let join = if let Some((header, after)) = back {
                if header == 0 || blocks[id].scope[header / 64] & (1 << (header % 64)) == 0 {
                    return Err(invalid(body.at));
                }
                // Reverse scan: the highest latch bounds the whole loop. Earlier
                // latches route to this same header and carry their own phi inputs.
                blocks[header].latch.get_or_insert(id);
                after
            } else {
                match blocks[id].exit {
                    Exit::Jump(to) => to,
                    Exit::Branch(_, a, b) => common(&blocks, a, b),
                    Exit::Switch(ref switch) => switch
                        .targets
                        .keys()
                        .fold(switch.default, |a, &b| common(&blocks, a, b)),
                    Exit::Return => count,
                }
            };
            if join <= id || join > count {
                return Err(ShaderError::unsupported(
                    body.at,
                    "DXIL unstructured branch",
                ));
            }
            blocks[id].join = join;
        }
        Ok(Self { blocks, phis })
    }

    fn edge(&mut self, body: &mut Body, values: &Values, from: usize, to: usize) -> Result<()> {
        let mut copies = Vec::new();
        for phi in &mut self.phis[to] {
            let src = phi
                .input
                .remove(&from)
                .map(|(i, _)| i)
                .filter(|&i| {
                    i < self.blocks[from].value_end
                        && visible(&self.blocks, &self.blocks[from].scope, i)
                })
                .and_then(|i| values.values.get(i))
                .copied()
                .ok_or_else(|| invalid(body.at))?;
            // Snapshot every loop-carried word before overwriting any phi
            // register. A back edge may swap two whole values.
            let values_offset = body.at;
            let mut copy = |dst, value: Value, float| -> Result<()> {
                if value.float(body.at)? != float {
                    return Err(invalid(body.at));
                }
                let value = if from >= to
                    && matches!(
                        value,
                        Value::Scalar { file: 0, .. } | Value::Predicate(_) | Value::ShortReg(_)
                    ) {
                    body.scalar(54, &[value], float)?
                } else {
                    value
                };
                copies.push((dst, value));
                Ok(())
            };
            match phi.dst {
                Value::Wide { lo, hi } => {
                    let [a, b] = src.halves(values_offset)?;
                    copy(lo, a, false)?;
                    copy(hi, b, false)?;
                }
                Value::Predicate(index) => copy(index, src.mask(values_offset)?, false)?,
                Value::ShortReg(index) if src.is_short() => copy(index, src, false)?,
                Value::Scalar { index, float, .. } if !src.is_short() => copy(index, src, float)?,
                _ => return Err(invalid(body.at)),
            }
        }
        for (dst, value) in copies {
            body.instruction(54, &[0x0010_0012, dst], &[value])?;
        }
        Ok(())
    }

    fn initialize_arms(&self, body: &mut Body, id: usize, join: usize) -> Result<()> {
        // Exchanges temporarily close the branch. Define its local registers
        // (including outgoing phi copies) before any arm runs.
        for temp in self.blocks[id].temp_end..self.blocks[join].phi_end {
            body.instruction(54, &[0x0010_00f2, temp], &[Value::Constant(0, false)])?;
        }
        Ok(())
    }

    fn emit_block(
        &mut self,
        body: &mut Body,
        values: &Values,
        id: usize,
        arms: &[(Value, bool)],
    ) -> Result<Exit> {
        let block = &mut self.blocks[id];
        if std::mem::replace(&mut block.visited, true) || block.latch.is_some() {
            return Err(invalid(body.at));
        }
        if block.waves.is_empty() {
            body.code.append(&mut block.code);
        } else {
            body.emit_waves(&block.code, values, &block.waves, arms)?;
        }
        Ok(std::mem::replace(&mut block.exit, Exit::Return))
    }

    fn loop_region(
        &mut self,
        body: &mut Body,
        values: &Values,
        header: usize,
        latch: usize,
        arms: &mut Vec<(Value, bool)>,
        depth: usize,
    ) -> Result<()> {
        let mut masked = Vec::new();
        let live = if self.blocks[header..=latch]
            .iter()
            .any(|b| !b.waves.is_empty())
        {
            if arms.is_empty() {
                for temp in self.blocks[header].phi_end..self.blocks[latch].temp_end {
                    body.instruction(54, &[0x0010_00f2, temp], &[Value::Constant(0, false)])?;
                }
            }
            let live = body.begin_wave_loop(arms)?;
            masked.push((Value::Predicate(live), true));
            Some(live)
        } else {
            body.code.push(0x0100_0030);
            None
        };
        let inner = if live.is_some() {
            &mut masked
        } else {
            &mut *arms
        };
        self.region(body, values, header, latch, inner, depth + 1)?;
        let Exit::Branch(test, yes, no) = self.emit_block(body, values, latch, inner)? else {
            return Err(invalid(body.at));
        };
        if yes.min(no) != header {
            return Err(invalid(body.at));
        }
        if let Some(live) = live {
            body.instruction(31 | (u32::from(yes == header) << 18), &[], &[test])?;
            self.edge(body, values, latch, header)?;
            body.end_wave_loop(live, arms)?;
        } else {
            body.instruction(3 | (u32::from(yes != header) << 18), &[], &[test])?;
            self.edge(body, values, latch, header)?;
            body.code.push(0x0100_0016);
        }
        self.edge(body, values, latch, yes.max(no))
    }

    fn take_latch(&mut self, header: usize, stop: usize, at: usize) -> Result<Option<usize>> {
        let Some(latch) = self.blocks[header].latch.take() else {
            return Ok(None);
        };
        if latch >= stop
            || self.blocks[header..=latch]
                .iter()
                .any(|block| block.scope[header / 64] & (1 << (header % 64)) == 0)
        {
            return Err(invalid(at));
        }
        Ok(Some(latch))
    }

    fn take_loop(&mut self, header: usize, stop: usize, at: usize) -> Result<Option<Loop>> {
        let Some(latch) = self.take_latch(header, stop, at)? else {
            return Ok(None);
        };
        if self.blocks[latch].join > stop {
            return Err(invalid(at));
        }
        let early = self.blocks[header..latch].iter().any(|b| b.join > latch);
        if !early && matches!(self.blocks[latch].exit, Exit::Jump(_)) {
            return Err(invalid(at));
        }
        // An earlier continue must skip the remaining blocks, even when
        // its forward successor and the final latch have the same exit.
        let multiple = self.blocks[header..latch].iter().any(|b| match b.exit {
            Exit::Jump(target) => target == header,
            Exit::Branch(_, yes, no) => yes == header || no == header,
            Exit::Switch(ref s) => s.targets.contains_key(&header),
            _ => false,
        });
        let mut join = header;
        while join <= latch {
            join = self.blocks[join].join;
        }
        if join > stop {
            return Err(invalid(at));
        }
        Ok(Some(Loop {
            header,
            latch,
            join,
            early: early || multiple || matches!(self.blocks[latch].exit, Exit::Switch(_)),
        }))
    }

    fn emit_loop(
        &mut self,
        body: &mut Body,
        values: &Values,
        plan: Loop,
        arms: &mut Vec<(Value, bool)>,
        depth: usize,
    ) -> Result<()> {
        if depth > 64 {
            return Err(ShaderError::unsupported(body.at, "DXIL loop depth"));
        }
        if plan.early {
            self.loop_exits(body, values, plan, arms, depth)
        } else {
            self.loop_region(body, values, plan.header, plan.latch, arms, depth)
        }
    }

    fn region(
        &mut self,
        body: &mut Body,
        values: &Values,
        mut id: usize,
        stop: usize,
        arms: &mut Vec<(Value, bool)>,
        depth: usize,
    ) -> Result<()> {
        if depth > 64 {
            return Err(ShaderError::unsupported(body.at, "DXIL branch depth"));
        }
        while id != stop {
            if id >= stop || self.blocks[id].join > stop {
                return Err(invalid(body.at));
            }
            if let Some(plan) = self.take_loop(id, stop, body.at)? {
                id = plan.join;
                self.emit_loop(body, values, plan, arms, depth)?;
                continue;
            }
            let join = self.blocks[id].join;
            match self.emit_block(body, values, id, arms)? {
                Exit::Switch(switch) => self.switch(body, values, id, *switch, arms, depth)?,
                Exit::Return => {}
                Exit::Jump(to) => self.edge(body, values, id, to)?,
                Exit::Branch(_, yes, no) if yes <= id || no <= id => return Err(invalid(body.at)),
                Exit::Branch(test, yes, no) => {
                    if arms.is_empty()
                        && self.blocks[id + 1..join]
                            .iter()
                            .any(|b| !b.waves.is_empty())
                    {
                        self.initialize_arms(body, id, join)?;
                    }
                    body.instruction(31 | 1 << 18, &[], &[test])?;
                    self.edge(body, values, id, yes)?;
                    arms.push((test, true));
                    self.region(body, values, yes, join, arms, depth + 1)?;
                    arms.pop();
                    body.code.push(0x0100_0012);
                    self.edge(body, values, id, no)?;
                    arms.push((test, false));
                    self.region(body, values, no, join, arms, depth + 1)?;
                    arms.pop();
                    body.code.push(0x0100_0015);
                }
            }
            id = join;
        }
        Ok(())
    }
}

pub(super) fn lower<'a>(
    body: &mut Body,
    values: &mut Values,
    ops: impl Iterator<Item = &'a Record>,
    count: usize,
) -> Result<()> {
    let mut graph = Graph::parse(body, values, ops, count)?;
    if graph.blocks[..count - 1]
        .iter()
        .any(|b| matches!(b.exit, Exit::Return))
    {
        graph.multiple_returns(body, values)?;
    } else {
        graph.region(body, values, 0, count, &mut Vec::new(), 0)?;
    }
    if graph.blocks.iter().any(|b| !b.visited)
        || graph.phis.iter().flatten().any(|p| !p.input.is_empty())
    {
        return Err(invalid(body.at));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::shaders::dxbc::{ComputeShader, registers};

    fn validate(bytes: &[u8]) {
        let (tokens, _) = registers(bytes).unwrap();
        let shader = ComputeShader::parse(&tokens).unwrap();
        let module = naga::front::wgsl::parse_str(shader.source()).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap();
    }

    #[test]
    fn early_break_before_unconditional_back_edge() {
        validate(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/support/dxil/sentinel.cs.dxil"
        )));
    }

    #[test]
    fn latch_cannot_jump_back_into_the_entry_block() {
        use crate::shaders::dxbc::{
            container::Parts,
            dxil::{decode, lower},
        };
        let parts = Parts::parse(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/support/dxil/sentinel.cs.dxil"
        )))
        .unwrap();
        let chunk = parts.program.unwrap().0;
        let (stage, mut records) = decode(chunk).unwrap();
        let latch = records
            .iter_mut()
            .rev()
            .find(|r| r.block == 12 && r.code == 11 && r.args == [1])
            .unwrap();
        latch.args[0] = 0;
        assert!(lower::program(&parts, stage, &records, chunk.offset).is_err());
    }

    #[test]
    fn early_break_in_nested_loops() {
        validate(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/support/dxil/nested_exit.cs.dxil"
        )));
    }

    #[test]
    fn nested_wave_loops_rejoin_lanes_after_the_inner_break() {
        validate(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/support/dxil/nested_wave.cs.dxil"
        )));
    }

    #[test]
    fn early_break_preserves_each_exit_phi() {
        validate(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/support/dxil/break.cs.dxil"
        )));
    }

    #[test]
    fn early_break_retires_lanes_before_wave_exchange() {
        validate(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/support/dxil/break_wave.cs.dxil"
        )));
    }

    // Unsigned bitcode fixtures derived from wave_branch_loop and wide_loop.
    // Split each original latch into two conditional predecessors and duplicate
    // its incoming phi values. The wave case chooses by the loop parity test.
    const MULTI_WAVE: &[u8] = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/support/dxil/wave_branch_loop_latches.cs.dxil"
    ));
    const MULTI_WIDE: &[u8] = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/support/dxil/wide_loop_latches.cs.dxil"
    ));

    #[test]
    fn multiple_latches_keep_wide_phi_copies_and_wave_masks() {
        for bytes in [MULTI_WIDE, MULTI_WAVE] {
            validate(bytes)
        }
    }

    #[test]
    fn multiple_latches_must_supply_every_header_phi() {
        use crate::shaders::dxbc::{
            container::Parts,
            dxil::{decode, lower},
        };
        let parts = Parts::parse(MULTI_WAVE).unwrap();
        let chunk = parts.program.unwrap().0;
        let (stage, mut records) = decode(chunk).unwrap();
        let phi = records
            .iter_mut()
            .find(|r| r.block == 12 && r.code == 16)
            .unwrap();
        assert_eq!(phi.args.len(), 7);
        phi.args.truncate(5);
        assert!(lower::program(&parts, stage, &records, chunk.offset).is_err());
    }

    #[test]
    fn switch_back_edges_count_each_incoming_label() {
        use crate::shaders::dxbc::{
            container::Parts,
            dxil::{decode, lower},
        };
        let parts = Parts::parse(MULTI_WIDE).unwrap();
        let chunk = parts.program.unwrap().0;
        let (stage, mut records) = decode(chunk).unwrap();
        let values = super::Values::parse(&records, chunk.offset, 0, 1).unwrap();
        let mut constants = values
            .values
            .iter()
            .enumerate()
            .filter_map(|(i, v)| match v {
                super::Value::Constant(n, false) => Some((i as u64, *n)),
                _ => None,
            });
        let (first, n) = constants.next().unwrap();
        let (second, _) = constants.find(|&(_, v)| v != n).unwrap();
        // Replace block 4's conditional branch with a switch. The default
        // and first label both go to header 2, the second reaches exit 5.
        let latch = records
            .iter_mut()
            .rev()
            .find(|r| r.block == 12 && r.code == 11 && r.args == [5, 2, 1])
            .unwrap();
        latch.code = 12;
        latch.args = vec![3, 2, 2, first, 2, second, 5];
        assert!(lower::program(&parts, stage, &records, chunk.offset).is_err());
        for phi in records
            .iter_mut()
            .filter(|r| r.block == 12 && r.code == 16 && r.args.len() == 7)
        {
            phi.args.extend_from_within(5..7)
        }
        let program = lower::program(&parts, stage, &records, chunk.offset).unwrap();
        let bytes = parts
            .with_specialized_program(MULTI_WIDE, &program.words)
            .unwrap();
        validate(&bytes)
    }
}
