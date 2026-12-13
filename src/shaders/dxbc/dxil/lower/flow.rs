//! Reconstruct structured branches and single-block loops without a dispatch
//! loop. SSA phi assignments belong to the incoming edge, before the join.
use super::{Body, Record, Result, ShaderError, Value, Values, invalid};
use std::collections::BTreeMap;

#[derive(Clone, Copy)]
enum Exit {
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
    scope: Dominators,
    code: Vec<u32>,
    exit: Exit,
    join: usize,
    visited: bool,
    collective: bool,
}

struct Phi {
    dst: Value,
    input: BTreeMap<usize, usize>,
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
        let mut prefix = true;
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
            scopes[id][id / 64] |= 1 << (id % 64);
            let allowed = |index| visible(&blocks, &scopes[id], index);
            let exit = match (r.code, r.args.as_slice()) {
                (10, []) if id + 1 == count => Exit::Return,
                (11, &[dest]) => Exit::Jump(target(dest)?),
                (11, &[yes, no, c]) if yes != no => {
                    let test = values.relative(c, at, allowed)?;
                    if !test.is_boolean() {
                        return Err(bad());
                    }
                    Exit::Branch(test, target(yes)?, target(no)?)
                }
                (16, [ty, args @ ..])
                    if id != 0 && prefix && !args.is_empty() && args.len().is_multiple_of(2) =>
                {
                    let dst = if values.is_i1(*ty) {
                        Value::Predicate(body.temp()?)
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
                        if pair[0] == 1 || from > id || input.insert(from, index).is_some() {
                            return Err(bad());
                        }
                    }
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
                Exit::Branch(_, yes, no) => {
                    share(yes);
                    share(no);
                }
            }
            blocks.push(Block {
                value_end: values.values.len(),
                scope,
                code: std::mem::take(&mut body.code),
                exit,
                join: count,
                visited: false,
                collective: std::mem::take(&mut body.collective),
            });
            prefix = true;
        }
        if blocks.len() != count || !matches!(blocks.last().unwrap().exit, Exit::Return) {
            return Err(invalid(body.at));
        }
        // Each forward successor already has its join. Walk both chains to
        // their nearest common postdominator, ignoring a loop's self edge.
        for id in (0..count - 1).rev() {
            let join = match blocks[id].exit {
                Exit::Jump(to) => to,
                Exit::Branch(_, a, b) if a == id || b == id => {
                    if a == id {
                        b
                    } else {
                        a
                    }
                }
                Exit::Branch(_, mut a, mut b) if a > id && b > id => {
                    while a != b {
                        if a < b {
                            a = blocks[a].join;
                        } else {
                            b = blocks[b].join;
                        }
                    }
                    a
                }
                _ => 0,
            };
            if join <= id || join >= count {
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
                let value = if from == to
                    && matches!(value, Value::Scalar { file: 0, .. } | Value::Predicate(_))
                {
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
                Value::Scalar { index, float, .. } => copy(index, src, float)?,
                _ => return Err(invalid(body.at)),
            }
        }
        for (dst, value) in copies {
            body.instruction(54, &[0x0010_0012, dst], &[value])?;
        }
        Ok(())
    }

    fn region(
        &mut self,
        body: &mut Body,
        values: &Values,
        mut id: usize,
        stop: usize,
        depth: usize,
    ) -> Result<()> {
        if depth > 64 {
            return Err(ShaderError::unsupported(body.at, "DXIL branch depth"));
        }
        while id != stop {
            if id >= stop || std::mem::replace(&mut self.blocks[id].visited, true) {
                return Err(invalid(body.at));
            }
            let block = &mut self.blocks[id];
            let join = block.join;
            let looping = matches!(block.exit,Exit::Branch(_,a,b) if a==id || b==id);
            // A top-level join runs after both arms and their phi copies.
            // No lane may skip an exchange or leave its loop independently.
            if block.collective && (depth != 0 || looping) {
                return Err(ShaderError::unsupported(
                    body.at,
                    "DXIL wave participation after control flow",
                ));
            }
            if looping {
                body.code.push(0x0100_0030);
            }
            body.code.append(&mut block.code);
            match block.exit {
                Exit::Return => {}
                Exit::Jump(to) => self.edge(body, values, id, to)?,
                Exit::Branch(test, yes, _) if looping => {
                    // Break when the successor leaves the loop.
                    body.instruction(3 | (u32::from(yes != id) << 18), &[], &[test])?;
                    self.edge(body, values, id, id)?;
                    body.code.push(0x0100_0016);
                    self.edge(body, values, id, join)?;
                }
                Exit::Branch(test, yes, no) => {
                    body.instruction(31 | 1 << 18, &[], &[test])?;
                    self.edge(body, values, id, yes)?;
                    self.region(body, values, yes, join, depth + 1)?;
                    body.code.push(0x0100_0012);
                    self.edge(body, values, id, no)?;
                    self.region(body, values, no, join, depth + 1)?;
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
    graph.region(body, values, 0, count, 0)?;
    if graph.blocks.iter().any(|b| !b.visited)
        || graph.phis.iter().flatten().any(|p| !p.input.is_empty())
    {
        return Err(invalid(body.at));
    }
    Ok(())
}
