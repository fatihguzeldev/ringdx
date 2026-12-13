//! Loops with exits before the back edge. A lane's next
//! block identifies both its path through this iteration and its exit edge.
//! All lanes reach the loop vote before any post-loop exchanges execute.
use super::{Body, Exit, Graph, Loop, Result, Value, Values, invalid};
use std::ops::Range;

fn label(id: usize) -> Value {
    Value::Constant(id as u32, false)
}

impl Graph {
    pub(super) fn loop_exits(
        &mut self,
        body: &mut Body,
        values: &Values,
        plan: Loop,
        outer: &mut Vec<(Value, bool)>,
        depth: usize,
    ) -> Result<()> {
        let Loop {
            header,
            latch,
            join,
            ..
        } = plan;
        let exchange = self.blocks[header..=latch]
            .iter()
            .any(|b| !b.waves.is_empty());
        // A guarded block can read any earlier definition on its path.
        // Initialize scratch once outside the loop, retaining header phis.
        let crosses_arms = exchange
            || self.blocks[latch + 1..join]
                .iter()
                .any(|b| !b.waves.is_empty());
        if crosses_arms {
            body.close_arms(outer);
        }
        let next = body.temp()?;
        body.instruction(54, &[0x0010_0012, next], &[label(header)])?;
        if crosses_arms {
            body.open_arms(outer)?;
        }
        // With exchanges the enclosing region already initialized the
        // branch. Never reset a sibling's outgoing phi outside this arm.
        if outer.is_empty() || !crosses_arms {
            for temp in self.blocks[header].phi_end..self.blocks[join].phi_end {
                body.instruction(54, &[0x0010_00f2, temp], &[label(0)])?;
            }
        }
        let mut masked = Vec::new();
        let live = if exchange {
            let live = body.begin_wave_loop(outer)?;
            masked.push((Value::Predicate(live), true));
            Some(live)
        } else {
            body.code.push(0x0100_0030);
            None
        };
        let arms = if exchange { &mut masked } else { &mut *outer };
        self.routed_region(body, values, header..latch + 1, next, arms, depth)?;
        let repeat = body.compare(32, [Body::result(next, false), label(header)])?;
        if let Some(live) = live {
            body.instruction(31 | 1 << 18, &[], &[repeat])?;
            body.end_wave_loop(live, outer)?;
        } else {
            body.instruction(3, &[], &[repeat])?;
            body.code.push(0x0100_0016);
        }
        self.routed_region(body, values, latch + 1..join, next, outer, depth)
    }

    fn routed_region(
        &mut self,
        body: &mut Body,
        values: &Values,
        range: Range<usize>,
        next: u32,
        arms: &mut Vec<(Value, bool)>,
        depth: usize,
    ) -> Result<()> {
        let mut id = range.start;
        while id < range.end {
            let nested = self.take_loop(id, range.end, body.at)?;
            let end = nested.as_ref().map_or(id + 1, |inner| inner.join);
            // Compute the guard outside divergent control so all lanes can
            // evaluate the participation mask when an exchange closes the arms.
            let wave = self.blocks[id..end].iter().any(|b| !b.waves.is_empty());
            if wave {
                body.close_arms(arms);
            }
            let active = body.compare(32, [Body::result(next, false), label(id)])?;
            if wave {
                body.open_arms(arms)?;
            }
            body.instruction(31 | 1 << 18, &[], &[active])?;
            arms.push((active, true));
            if let Some(inner) = nested {
                self.emit_loop(body, values, inner, arms, depth + 1)?;
                body.instruction(54, &[0x0010_0012, next], &[label(end)])?;
            } else {
                let exit = self.emit_block(body, values, id, arms)?;
                self.route(body, values, id, next, exit)?;
            }
            arms.pop();
            body.code.push(0x0100_0015);
            id = end;
        }
        Ok(())
    }

    fn route(
        &mut self,
        body: &mut Body,
        values: &Values,
        id: usize,
        next: u32,
        exit: Exit,
    ) -> Result<()> {
        let mut route = |body: &mut Body, to| {
            self.edge(body, values, id, to)?;
            body.instruction(54, &[0x0010_0012, next], &[label(to)])
        };
        match exit {
            Exit::Jump(to) => route(body, to)?,
            Exit::Branch(test, yes, no) => {
                body.instruction(31 | 1 << 18, &[], &[test])?;
                route(body, yes)?;
                body.code.push(0x0100_0012);
                route(body, no)?;
                body.code.push(0x0100_0015);
            }
            Exit::Switch(s) => s.emit(body, route)?,
            Exit::Return => return Err(invalid(body.at)),
        }
        Ok(())
    }
}
