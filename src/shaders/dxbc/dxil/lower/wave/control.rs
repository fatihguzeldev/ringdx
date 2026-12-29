//! Participation masks for wave instructions in structured control flow.
use super::super::Values;
use super::{Body, GROUP_INDEX, Result, Value, uint};

// Only structured control flow needs to delay exchanges until the
// enclosing branch conditions are known. Reserve the SSA destination now.
pub(in super::super) struct Call {
    offset: usize,
    at: usize,
    dst: u32,
    high: Option<u32>,
    op: u32,
    function: usize,
    args: Box<[Value]>,
}

impl Body {
    pub(in super::super) fn defer_wave(
        &mut self,
        op: u32,
        function: usize,
        float: bool,
        args: &[Value],
    ) -> Result<Value> {
        let dst = self.temp()?;
        let high = if matches!(op, 117..=123) && args.first().is_some_and(|v| v.is_wide()) {
            Some(self.temp()?)
        } else {
            None
        };
        self.waves.as_mut().unwrap().push(Call {
            offset: self.code.len(),
            at: self.at,
            dst,
            high,
            op,
            function,
            args: args.into(),
        });
        Ok(if let Some(hi) = high {
            Value::Wide { lo: dst, hi }
        } else if op == 116 {
            Value::Vector {
                status: None,
                index: dst,
                mask: 15,
                float: false,
            }
        } else {
            Self::result(dst, op != 115 && float)
        })
    }

    pub(in super::super) fn emit_waves(
        &mut self,
        code: &[u32],
        values: &Values,
        waves: &[Call],
        arms: &[(Value, bool)],
    ) -> Result<()> {
        let mut pos = 0;
        let mut calls = waves.iter().peekable();
        let mut active = None;
        while let Some(next) = calls.peek() {
            self.code.extend_from_slice(&code[pos..next.offset]);
            pos = next.offset;
            // Only the exchanges may cross a branch boundary. Execute the
            // barriers with every thread and neutralize contributions of
            // inactive lanes. Conditions are immutable SSA values.
            self.close_arms(arms);
            if active.is_none() {
                active = match arms {
                    [(live, true)] if matches!(live, Value::Predicate(_)) => Some(*live),
                    _ => self.active_mask(arms)?,
                };
            }
            while let Some(c) = calls.next_if(|c| c.offset == pos) {
                self.at = c.at;
                let name = values.intrinsic(c.function, c.at)?;
                let v = self.wave(c.op, name, &c.args, active)?;
                // A lane that left a loop keeps the result of its last iteration.
                if let Some(live) = active {
                    self.instruction(31 | 1 << 18, &[], &[live])?;
                }
                if let Some(hi) = c.high {
                    let [low, high] = v.halves(c.at)?;
                    self.instruction(54, &[0x0010_0012, c.dst], &[low])?;
                    self.instruction(54, &[0x0010_0012, hi], &[high])?;
                } else if let Value::Vector { index, .. } = v {
                    self.instruction(54, &[0x0010_00f2, c.dst, 0x0010_0e46, index], &[])?;
                } else {
                    self.instruction(54, &[0x0010_0012, c.dst], &[v])?;
                }
                if active.is_some() {
                    self.code.push(0x0100_0015);
                }
            }
            self.open_arms(arms)?;
        }
        self.code.extend_from_slice(&code[pos..]);
        Ok(())
    }

    pub(in super::super) fn close_arms(&mut self, arms: &[(Value, bool)]) {
        self.code
            .extend(std::iter::repeat_n(0x0100_0015, arms.len()));
    }

    pub(in super::super) fn open_arms(&mut self, arms: &[(Value, bool)]) -> Result<()> {
        for &(test, yes) in arms {
            self.instruction(31 | 1 << 18, &[], &[test])?;
            if !yes {
                self.code.push(0x0100_0012);
            }
        }
        Ok(())
    }

    fn active_mask(&mut self, arms: &[(Value, bool)]) -> Result<Option<Value>> {
        let mut active = None;
        for &(test, yes) in arms {
            let parent = active.unwrap_or(uint(u32::MAX));
            let (a, b) = if yes {
                (parent, uint(0))
            } else {
                (uint(0), parent)
            };
            active = Some(self.scalar(55, &[test, a, b], false)?);
        }
        Ok(active)
    }

    pub(in super::super) fn begin_wave_loop(&mut self, arms: &[(Value, bool)]) -> Result<u32> {
        self.close_arms(arms);
        let initial = self.active_mask(arms)?.unwrap_or(uint(u32::MAX));
        let live = self.temp()?;
        self.instruction(54, &[0x0010_0012, live], &[initial])?;
        if self.sig.threads != 0 {
            self.thread_mask[3] = 16;
            if self.wave_address.is_none() {
                self.wave_address = Some(self.scalar(41, &[self.wave_index, uint(2)], false)?);
            }
        }
        self.code.push(if self.sig.threads == 0 {
            0x0100_070f
        } else {
            0x0100_0030
        });
        self.instruction(31 | 1 << 18, &[], &[Value::Predicate(live)])?;
        Ok(live)
    }

    pub(in super::super) fn end_wave_loop(
        &mut self,
        live: u32,
        arms: &[(Value, bool)],
    ) -> Result<()> {
        // Finish the back edge. A retired lane skips all subsequent side
        // effects but still reaches every barrier until the entire group exits.
        self.code.push(0x0100_0012);
        self.instruction(54, &[0x0010_0012, live], &[uint(0)])?;
        self.code.extend([0x0100_0015, 0x0100_0015]);
        if self.sig.threads == 0 {
            let any = self.pixel_wave(113, "waveAnyTrue", &[Value::Predicate(live)], None)?;
            self.instruction(3, &[], &[any])?;
            self.code.push(0x0100_0016);
            return self.open_arms(arms);
        }
        // Reuse the first scratch word only after the final exchange.
        self.code.push(0x0100_18be);
        self.instruction(31, &[], &[GROUP_INDEX])?;
        self.instruction(166, &[0x0011_f012, 0], &[uint(0), uint(0)])?;
        self.code.extend([0x0100_0015, 0x0100_18be]);
        self.instruction(
            170,
            &[0x0011_f000, 0, 0x4002, 0, 0, 0, 0],
            &[Value::Predicate(live)],
        )?;
        self.code.push(0x0100_18be);
        let any = self.temp()?;
        self.instruction(165, &[0x0010_0012, any, 0x4001, 0, 0x0011_f006, 0], &[])?;
        // All lanes must observe the vote before the next exchange can
        // reuse word zero. This also proves the loop test uniform.
        self.code.push(0x0100_18be);
        self.buffer_masks.resize(any as usize + 1, 1);
        self.instruction(3, &[], &[Value::Predicate(any)])?;
        self.code.push(0x0100_0016);
        self.open_arms(arms)
    }
}
