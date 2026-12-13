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

struct Block {
    code: Vec<u32>,
    exit: Exit,
    join: usize,
    visited: bool,
}

struct Phi {
    dst: u32,
    float: bool,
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
        if !(2..=1024).contains(&count) {
            return Err(ShaderError::unsupported(body.at, "DXIL block count"));
        }
        let mut blocks = Vec::with_capacity(count);
        let mut phis: Vec<Vec<Phi>> = (0..count).map(|_| Vec::new()).collect();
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
            let exit = match (r.code, r.args.as_slice()) {
                (10, []) if id + 1 == count => Exit::Return,
                (11, &[dest]) => Exit::Jump(target(dest)?),
                (11, &[yes, no, c]) if yes != no => {
                    let test = values.relative(c, at)?;
                    if test.float(at)? {
                        return Err(bad());
                    }
                    Exit::Branch(test, target(yes)?, target(no)?)
                }
                (16, [ty, args @ ..])
                    if id != 0 && prefix && !args.is_empty() && args.len().is_multiple_of(2) =>
                {
                    let float = values.scalar_float(*ty, at)?;
                    let dst = body.temp()?;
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
                        if delta == 0
                            || from > id
                            || (index >= base && from != id)
                            || input.insert(from, index).is_some()
                        {
                            return Err(bad());
                        }
                    }
                    phis[id].push(Phi { dst, float, input });
                    values.values.push(Value::Scalar {
                        file: 0,
                        index: dst,
                        lane: 0,
                        float,
                    });
                    continue;
                }
                _ => {
                    prefix = false;
                    if let Some(value) = body.eval(r, values)? {
                        values.values.push(value);
                    }
                    continue;
                }
            };
            blocks.push(Block {
                code: std::mem::take(&mut body.code),
                exit,
                join: count,
                visited: false,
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
                .and_then(|i| values.values.get(i))
                .copied()
                .ok_or_else(|| invalid(body.at))?;
            if src.float(body.at)? != phi.float {
                return Err(invalid(body.at));
            }
            // Snapshot loop-carried inputs before overwriting any phi register.
            let value = if from == to {
                body.scalar(54, &[src], phi.float)?
            } else {
                src
            };
            copies.push((phi.dst, value));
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
