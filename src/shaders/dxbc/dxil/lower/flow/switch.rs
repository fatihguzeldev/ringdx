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
            if to != default {
                targets.entry(to).or_default().push(label);
            }
        }
        Ok(Self {
            selector,
            default,
            targets,
        })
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
            return Err(super::ShaderError::unsupported(
                body.at,
                "DXIL switch with wave instructions",
            ));
        }
        body.instruction(76, &[], &[switch.selector])?;
        for (target, labels) in switch.targets {
            if target == switch.default {
                body.code.push(0x0100_000a);
            } else {
                for label in labels {
                    body.instruction(6, &[], &[Value::Constant(label, false)])?;
                }
            }
            self.edge(body, values, id, target)?;
            self.region(body, values, target, join, arms, depth + 1)?;
            body.code.push(0x0100_0002);
        }
        body.code.push(0x0100_0017);
        Ok(())
    }
}
