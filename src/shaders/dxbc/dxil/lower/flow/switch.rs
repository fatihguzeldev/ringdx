//! Group labels before visiting successors. A shared target must execute
//! once and contribute a single set of outgoing phi values.
use super::{BTreeMap, Body, Graph, Result, Value, Values, invalid};
use std::collections::BTreeSet;

pub(super) struct Switch {
    selector: Value,
    pub default: usize,
    pub targets: BTreeMap<usize, Vec<u32>>,
}

impl Switch {
    pub(super) fn parse(
        selector: Value,
        default: usize,
        cases: &[u64],
        values: &Values,
        target: impl Fn(u64) -> Result<usize>,
        at: usize,
    ) -> Result<Self> {
        if selector.float(at)? || selector.is_boolean() || !cases.len().is_multiple_of(2) {
            return Err(invalid(at));
        }
        let mut targets = BTreeMap::<_, Vec<_>>::new();
        let mut labels = BTreeSet::new();
        targets.entry(default).or_default();
        for pair in cases.chunks_exact(2) {
            // Case constants have absolute IDs. The selector alone is relative.
            let id = usize::try_from(pair[0]).map_err(|_| invalid(at))?;
            let Some(&Value::Constant(label, false)) = values.values.get(id) else {
                return Err(invalid(at));
            };
            if !labels.insert(label) {
                return Err(invalid(at));
            }
            let to = target(pair[1])?;
            targets.entry(to).or_default().push(label);
        }
        Ok(Self {
            selector,
            default,
            targets,
        })
    }

    pub(super) fn emit(
        self,
        body: &mut Body,
        mut visit: impl FnMut(&mut Body, usize) -> Result<()>,
    ) -> Result<()> {
        body.instruction(76, &[], &[self.selector])?;
        for (target, labels) in self.targets {
            if target == self.default {
                body.code.push(0x0100_000a);
            } else {
                for label in labels {
                    body.instruction(6, &[], &[Value::Constant(label, false)])?;
                }
            }
            visit(body, target)?;
            body.code.push(0x0100_0002);
        }
        body.code.push(0x0100_0017);
        Ok(())
    }
}

impl Graph {
    pub(super) fn switch(
        &mut self,
        body: &mut Body,
        values: &Values,
        id: usize,
        switch: Switch,
        arms: &mut Vec<(Value, bool)>,
        depth: usize,
    ) -> Result<()> {
        let join = self.blocks[id].join;
        if self.blocks[id + 1..join]
            .iter()
            .any(|b| !b.waves.is_empty())
        {
            return self.masked_switch(body, values, id, switch, arms, depth);
        }
        switch.emit(body, |body, target| {
            self.edge(body, values, id, target)?;
            self.region(body, values, target, join, arms, depth + 1)
        })
    }

    // A structured switch cannot be temporarily closed around subgroup
    // exchanges. Disjoint predicates let the usual branch lowering move
    // those exchanges while keeping ordinary case effects conditional.
    fn masked_switch(
        &mut self,
        body: &mut Body,
        values: &Values,
        id: usize,
        switch: Switch,
        arms: &mut Vec<(Value, bool)>,
        depth: usize,
    ) -> Result<()> {
        let join = self.blocks[id].join;
        if arms.is_empty() {
            self.initialize_arms(body, id, join)?;
        }
        // A nested exchange can use these predicates outside any surrounding
        // branch. Define them there too, using the already guarded SSA input.
        body.close_arms(arms);
        let mut active = Vec::with_capacity(switch.targets.len());
        let mut matched = None;
        let union = |body: &mut Body, prev, mask| match prev {
            None => Ok(mask),
            Some(value) => body.binary(11, [value, mask]),
        };
        for (target, labels) in switch.targets {
            if target == switch.default {
                continue;
            }
            let mut test = None;
            for label in labels {
                let bit = body.compare(32, [switch.selector, Value::Constant(label, false)])?;
                test = Some(union(body, test, bit)?);
            }
            let test = test.ok_or_else(|| invalid(body.at))?;
            matched = Some(union(body, matched, test)?);
            active.push((target, test, true));
        }
        active.push((
            switch.default,
            matched.unwrap_or(Value::Boolean(false)),
            false,
        ));
        body.open_arms(arms)?;
        for (target, test, yes) in active {
            body.instruction(31 | (u32::from(yes) << 18), &[], &[test])?;
            self.edge(body, values, id, target)?;
            arms.push((test, yes));
            self.region(body, values, target, join, arms, depth + 1)?;
            arms.pop();
            body.code.push(0x0100_0015);
        }
        Ok(())
    }
}
