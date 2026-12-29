//! Loops with exits before the back edge. A lane's next
//! block identifies both its path through this iteration and its exit edge.
//! All lanes reach the loop vote before any post-loop exchanges execute.
use super::{Body, Exit, Graph, Loop, Result, ShaderError, Value, Values};
use std::ops::Range;

fn label(id: usize) -> Value {
    Value::Constant(id as u32, false)
}

impl Graph {
    // A lane may retire inside a loop while another takes a shared
    // post-loop tail. Visit that tail once, under its actual participating
    // mask, keeping retired lanes in the workgroup for later barriers.
    pub(super) fn multiple_returns(&mut self, body: &mut Body, values: &Values) -> Result<()> {
        let count = self.blocks.len();
        let next = body.temp()?;
        for temp in self.blocks[0].temp_end..next {
            body.instruction(54, &[0x0010_00f2, temp], &[label(0)])?;
        }
        let exit = self.emit_block(body, values, 0, &[])?;
        self.route(body, values, 0, next, exit)?;
        self.routed_region(body, values, 1..count, next, &mut Vec::new(), 0)
    }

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
        // A guarded block can read any earlier definition on its path.
        // Initialize scratch once outside the loop, retaining header phis.
        let crosses_arms = self.blocks[header..join]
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
        self.routed_loop(body, values, header..latch + 1, next, outer, depth)?;
        self.routed_region(body, values, latch + 1..join, next, outer, depth)
    }

    fn routed_loop(
        &mut self,
        body: &mut Body,
        values: &Values,
        range: Range<usize>,
        next: u32,
        outer: &mut Vec<(Value, bool)>,
        depth: usize,
    ) -> Result<()> {
        if depth > 64 {
            return Err(ShaderError::unsupported(body.at, "DXIL loop depth"));
        }
        let header = range.start;
        let exchange = self.blocks[range.clone()]
            .iter()
            .any(|b| !b.waves.is_empty());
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
        self.routed_region(body, values, range, next, arms, depth)?;
        let repeat = body.compare(32, [Body::result(next, false), label(header)])?;
        if let Some(live) = live {
            body.instruction(31 | 1 << 18, &[], &[repeat])?;
            body.end_wave_loop(live, outer)?;
        } else {
            body.instruction(3, &[], &[repeat])?;
            body.code.push(0x0100_0016);
        }
        Ok(())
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
            // A return may jump past the enclosing loop's end. Only the
            // back edge must be inside it when routing by the next block.
            let nested = self.take_latch(id, range.end, body.at)?;
            // An outside branch may enter a tail between the inner latch
            // and its join. Only the loop itself belongs under this guard.
            let end = nested.map_or(id + 1, |latch| latch + 1);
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
            if nested.is_some() {
                // Reuse the outer cursor. Each lane leaves it pointing at
                // its own exit and later blocks remain reachable by bypasses.
                self.routed_loop(body, values, id..end, next, arms, depth + 1)?;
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
            Exit::Return => {
                body.instruction(54, &[0x0010_0012, next], &[label(self.blocks.len())])?
            }
        }
        Ok(())
    }
}
