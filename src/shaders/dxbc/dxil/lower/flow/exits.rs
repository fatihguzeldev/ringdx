//! Loops with a conditional back edge and additional exits. A lane's next
//! block identifies both its path through this iteration and its exit edge.
//! All lanes reach the loop vote before any post-loop exchanges execute.
use super::{Body, Exit, Graph, Result, Value, Values, invalid};
use std::ops::RangeInclusive;

fn label(id: usize) -> Value {
    Value::Constant(id as u32, false)
}

impl Graph {
    pub(super) fn loop_exits(
        &mut self,
        body: &mut Body,
        values: &Values,
        span: RangeInclusive<usize>,
        join: usize,
        outer: &mut Vec<(Value, bool)>,
    ) -> Result<()> {
        let header = *span.start();
        let latch = *span.end();
        let exchange = self.blocks[span.clone()]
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
        for id in span {
            self.routed_block(body, values, id, next, arms)?;
        }
        let repeat = body.compare(32, [Body::result(next, false), label(header)])?;
        if let Some(live) = live {
            body.instruction(31 | 1 << 18, &[], &[repeat])?;
            body.end_wave_loop(live, outer)?;
        } else {
            body.instruction(3, &[], &[repeat])?;
            body.code.push(0x0100_0016);
        }
        for id in latch + 1..join {
            self.routed_block(body, values, id, next, outer)?;
        }
        Ok(())
    }

    fn routed_block(
        &mut self,
        body: &mut Body,
        values: &Values,
        id: usize,
        next: u32,
        arms: &mut Vec<(Value, bool)>,
    ) -> Result<()> {
        // Compute the guard outside divergent control so all lanes can
        // evaluate the participation mask when an exchange closes the arms.
        let wave = !self.blocks[id].waves.is_empty();
        if wave {
            body.close_arms(arms);
        }
        let active = body.compare(32, [Body::result(next, false), label(id)])?;
        if wave {
            body.open_arms(arms)?;
        }
        body.instruction(31 | 1 << 18, &[], &[active])?;
        arms.push((active, true));
        let exit = self.emit_block(body, values, id, arms)?;
        arms.pop();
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
        body.code.push(0x0100_0015);
        Ok(())
    }
}
