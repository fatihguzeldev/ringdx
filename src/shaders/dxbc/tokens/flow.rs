use super::{Defined, ShaderError};
use std::collections::HashSet;

const MAX_FLOW_DEPTH: usize = 64;

enum Block {
    If {
        incoming: Defined,
        then_exit: Option<Defined>,
        has_else: bool,
    },
    Loop {
        exit: Option<Defined>,
    },
    Switch {
        incoming: Defined,
        exit: Option<Defined>,
        labels: HashSet<Option<u32>>,
    },
}

pub(super) struct Flow {
    stack: Vec<Block>,
    returns: Option<Defined>,
    pub reachable: bool,
}

impl Default for Flow {
    fn default() -> Self {
        Self {
            stack: Vec::new(),
            returns: None,
            reachable: true,
        }
    }
}

fn merge(target: &mut Option<Defined>, state: Defined) {
    if let Some(previous) = target {
        previous.intersect(state);
    } else {
        *target = Some(state);
    }
}

impl Flow {
    pub fn active(&self) -> bool {
        !self.stack.is_empty()
    }

    pub fn record_return(&mut self, defined: &Defined, conditional: bool) {
        if self.reachable {
            merge(&mut self.returns, defined.clone());
            self.reachable = conditional;
        }
    }

    pub fn returned(self) -> Defined {
        self.returns.unwrap_or_default()
    }

    fn push(&mut self, block: Block, at: usize) -> Result<(), ShaderError> {
        if self.stack.len() == MAX_FLOW_DEPTH {
            return Err(ShaderError::unsupported(at, "DXBC flow nesting limit"));
        }
        self.stack.push(block);
        Ok(())
    }

    pub fn begin_if(&mut self, defined: &Defined, at: usize) -> Result<(), ShaderError> {
        self.push(
            Block::If {
                incoming: defined.clone(),
                then_exit: None,
                has_else: false,
            },
            at,
        )
    }

    pub fn begin_else(&mut self, defined: &mut Defined, at: usize) -> Result<(), ShaderError> {
        let Some(Block::If {
            incoming,
            then_exit,
            has_else,
        }) = self.stack.last_mut()
        else {
            return Err(ShaderError::invalid(at, "unexpected DXBC else"));
        };
        if *has_else {
            return Err(ShaderError::invalid(at, "duplicate DXBC else"));
        }
        let previous = std::mem::replace(defined, std::mem::take(incoming));
        *then_exit = self.reachable.then_some(previous);
        *has_else = true;
        self.reachable = true;
        Ok(())
    }

    pub fn end_if(&mut self, defined: &mut Defined, at: usize) -> Result<(), ShaderError> {
        let Some(Block::If {
            incoming,
            mut then_exit,
            has_else,
        }) = self.stack.pop()
        else {
            return Err(ShaderError::invalid(at, "unexpected DXBC endif"));
        };
        if !has_else {
            then_exit = Some(incoming);
        }
        if self.reachable {
            merge(&mut then_exit, std::mem::take(defined));
        }
        self.reachable = then_exit.is_some();
        if let Some(state) = then_exit {
            *defined = state;
        }
        Ok(())
    }

    pub fn begin_loop(&mut self, at: usize) -> Result<(), ShaderError> {
        self.push(Block::Loop { exit: None }, at)
    }

    pub fn end_loop(&mut self, defined: &mut Defined, at: usize) -> Result<(), ShaderError> {
        let Some(Block::Loop { exit }) = self.stack.pop() else {
            return Err(ShaderError::invalid(at, "unexpected DXBC endloop"));
        };
        self.reachable = exit.is_some();
        if let Some(state) = exit {
            *defined = state;
        }
        Ok(())
    }

    pub fn begin_switch(&mut self, defined: &Defined, at: usize) -> Result<(), ShaderError> {
        self.push(
            Block::Switch {
                incoming: defined.clone(),
                exit: None,
                labels: HashSet::new(),
            },
            at,
        )?;
        self.reachable = false;
        Ok(())
    }

    pub fn switch_label(
        &mut self,
        defined: &mut Defined,
        value: Option<u32>,
        shared: bool,
        at: usize,
    ) -> Result<(), ShaderError> {
        let Some(Block::Switch {
            incoming, labels, ..
        }) = self.stack.last_mut()
        else {
            return Err(ShaderError::invalid(at, "DXBC case outside a switch"));
        };
        if self.reachable && !shared {
            return Err(ShaderError::invalid(
                at,
                "DXBC switch fallthrough from a nonempty case",
            ));
        }
        if !labels.insert(value) {
            return Err(ShaderError::invalid(at, "duplicate DXBC switch case"));
        }
        *defined = incoming.clone();
        self.reachable = true;
        Ok(())
    }

    pub fn end_switch(&mut self, defined: &mut Defined, at: usize) -> Result<(), ShaderError> {
        let Some(Block::Switch {
            incoming,
            mut exit,
            labels,
        }) = self.stack.pop()
        else {
            return Err(ShaderError::invalid(at, "unexpected DXBC endswitch"));
        };
        if !labels.contains(&None) {
            merge(&mut exit, incoming);
        }
        if self.reachable {
            merge(&mut exit, std::mem::take(defined));
        }
        self.reachable = exit.is_some();
        if let Some(state) = exit {
            *defined = state;
        }
        Ok(())
    }

    pub fn jump(
        &mut self,
        defined: &Defined,
        exits: bool,
        conditional: bool,
        at: usize,
    ) -> Result<(), ShaderError> {
        let Some(exit) = self.stack.iter_mut().rev().find_map(|block| match block {
            Block::Loop { exit } => Some(exit),
            Block::Switch { exit, .. } if exits => Some(exit),
            _ => None,
        }) else {
            return Err(ShaderError::invalid(
                at,
                "DXBC jump outside a loop or switch",
            ));
        };
        if exits {
            merge(exit, defined.clone());
        }
        self.reachable = conditional;
        Ok(())
    }
}
