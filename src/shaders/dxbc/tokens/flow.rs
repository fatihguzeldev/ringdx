use super::{Defined, ShaderError};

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
}

pub(super) struct Flow {
    stack: Vec<Block>,
    pub reachable: bool,
}

impl Default for Flow {
    fn default() -> Self {
        Self {
            stack: Vec::new(),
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
        *defined = exit.ok_or_else(|| ShaderError::unsupported(at, "DXBC loop has no exit"))?;
        self.reachable = true;
        Ok(())
    }

    pub fn jump_loop(
        &mut self,
        defined: &Defined,
        exit_loop: bool,
        conditional: bool,
        at: usize,
    ) -> Result<(), ShaderError> {
        let Some(exit) = self.stack.iter_mut().rev().find_map(|block| match block {
            Block::Loop { exit } => Some(exit),
            _ => None,
        }) else {
            return Err(ShaderError::invalid(at, "DXBC loop jump outside a loop"));
        };
        if exit_loop {
            merge(exit, defined.clone());
        }
        self.reachable = conditional;
        Ok(())
    }
}
