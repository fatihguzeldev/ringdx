//! Group-wide exchanges require all lanes to reach the same barrier.
//! Partition flattened thread IDs into 32-lane waves. Scratch is reused
//! after all readers finish and is never shared between waves.
use super::{Body, Result, ShaderError, Value, invalid};

const WIDTH: u32 = 32;
fn uint(v: u32) -> Value {
    Value::Constant(v, false)
}

// Only structured control flow needs to delay exchanges until the
// enclosing branch conditions are known. Reserve the SSA destination now.
pub(super) struct Call {
    offset: usize,
    at: usize,
    dst: u32,
    op: u32,
    function: usize,
    args: Box<[Value]>,
}

impl Body {
    pub(super) fn defer_wave(
        &mut self,
        op: u32,
        function: usize,
        float: bool,
        args: &[Value],
    ) -> Result<Value> {
        let dst = self.temp()?;
        self.waves.as_mut().unwrap().push(Call {
            offset: self.code.len(),
            at: self.at,
            dst,
            op,
            function,
            args: args.into(),
        });
        Ok(if op == 116 {
            Value::Vector {
                status: None,
                index: dst,
                lanes: 4,
                float: false,
            }
        } else {
            Self::result(dst, float)
        })
    }

    pub(super) fn emit_waves(
        &mut self,
        code: &[u32],
        values: &super::Values,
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
            for _ in arms {
                self.code.push(0x0100_0015);
            }
            // All call sites in this basic block share the same arms.
            if active.is_none() {
                for &(test, yes) in arms {
                    let parent = active.unwrap_or(uint(u32::MAX));
                    let (a, b) = if yes {
                        (parent, uint(0))
                    } else {
                        (uint(0), parent)
                    };
                    active = Some(self.scalar(55, &[test, a, b], false)?);
                }
            }
            while let Some(c) = calls.next_if(|c| c.offset == pos) {
                self.at = c.at;
                let name = values.intrinsic(c.function, c.at)?;
                let v = self.wave(c.op, name, &c.args, active)?;
                if let Value::Vector { index, .. } = v {
                    self.instruction(54, &[0x0010_00f2, c.dst, 0x0010_0e46, index], &[])?;
                } else {
                    self.instruction(54, &[0x0010_0012, c.dst], &[v])?;
                }
            }
            for &(test, yes) in arms {
                self.instruction(31 | 1 << 18, &[], &[test])?;
                if !yes {
                    self.code.push(0x0100_0012);
                }
            }
        }
        self.code.extend_from_slice(&code[pos..]);
        Ok(())
    }

    fn exchange(&mut self, id: Value, source: Value, value: Value) -> Result<Value> {
        let float = value.float(self.at)?;
        let byte = if let Some(byte) = self.wave_address {
            self.code.push(0x0100_18be);
            byte
        } else {
            let byte = self.scalar(41, &[id, uint(2)], false)?;
            self.wave_address = Some(byte);
            byte
        };
        let other = self.scalar(41, &[source, uint(2)], false)?;
        self.instruction(166, &[0x0011_f012, 0], &[byte, value])?;
        self.code.push(0x0100_18be);
        let dst = self.temp()?;
        let at = self.at;
        self.packet(165, |w| {
            w.extend([0x0010_0012, dst]);
            other.source(w, at)?;
            w.extend([0x0011_f006, 0]);
            Ok(())
        })?;
        self.buffer_masks.resize(dst as usize + 1, 0);
        Ok(Self::result(dst, float))
    }

    fn reduce(
        &mut self,
        id: Value,
        lane: Value,
        mut value: Value,
        op: u32,
        prefix: bool,
        active: Option<Value>,
    ) -> Result<Value> {
        let float = value.float(self.at)?;
        let identity = Value::Constant(
            match (op, float) {
                (35, false) => 1,
                (56, true) => 1f32.to_bits(),
                (1 | 84, false) => u32::MAX,
                (37, false) => i32::MAX as u32,
                (36, false) => i32::MIN as u32,
                (51, true) => f32::INFINITY.to_bits(),
                (52, true) => f32::NEG_INFINITY.to_bits(),
                _ => 0,
            },
            float,
        );
        if let Some(mask) = active {
            value = self.scalar(55, &[mask, value, identity], float)?;
        }
        if prefix {
            // Turn an inclusive scan into an exclusive one. Clamp the
            // predecessor within its wave even when the result is ignored.
            let prev = self.scalar(30, &[id, uint(u32::MAX)], false)?;
            let prev = self.scalar(55, &[lane, prev, id], false)?;
            let before = self.exchange(id, prev, value)?;
            value = self.scalar(55, &[lane, before, identity], float)?;
        }
        for stride in [1, 2, 4, 8, 16] {
            if stride >= self.sig.threads {
                break;
            }
            let (peer, active) = if prefix {
                let ok = self.scalar(80, &[lane, uint(stride)], false)?;
                let prev = self.scalar(30, &[id, uint(stride.wrapping_neg())], false)?;
                (self.scalar(55, &[ok, prev, id], false)?, Some(ok))
            } else if self.sig.threads.is_multiple_of(WIDTH) {
                (self.scalar(87, &[id, uint(stride)], false)?, None)
            } else {
                // In a partial wave the corresponding peer might not exist.
                // Read the first lane of its subtree, or skip an empty subtree.
                let other = self.scalar(87, &[id, uint(stride)], false)?;
                let first = self.scalar(1, &[other, uint(!(stride - 1))], false)?;
                let ok = self.scalar(79, &[first, uint(self.sig.threads)], false)?;
                (self.scalar(55, &[ok, first, id], false)?, Some(ok))
            };
            let rhs = self.exchange(id, peer, value)?;
            let combined = if op == 35 {
                self.scalar(op, &[value, rhs, uint(0)], false)?
            } else {
                self.scalar(op, &[value, rhs], float)?
            };
            value = if let Some(ok) = active {
                self.scalar(55, &[ok, combined, value], float)?
            } else {
                combined
            };
        }
        Ok(value)
    }

    fn first_active(&mut self, id: Value, lane: Value, active: Option<Value>) -> Result<Value> {
        if active.is_some() {
            let first = self.reduce(id, lane, id, 84, false, active)?;
            // A fully masked wave still performs the scratch read.
            let valid = self.scalar(79, &[first, uint(self.sig.threads)], false)?;
            self.scalar(55, &[valid, first, id], false)
        } else {
            self.scalar(1, &[id, uint(!(WIDTH - 1))], false)
        }
    }

    pub(super) fn wave(
        &mut self,
        op: u32,
        name: &str,
        args: &[Value],
        active: Option<Value>,
    ) -> Result<Value> {
        let at = self.at;
        let threads = self.sig.threads;
        if threads == 0 {
            return Err(ShaderError::unsupported(at, "DXIL wave requires compute"));
        }
        if matches!((op, name, args), (112, "waveGetLaneCount", [])) {
            return Ok(uint(WIDTH));
        }
        self.thread_mask[3] = 16;
        let id = Value::Scalar {
            file: 36,
            index: 0,
            lane: 0,
            float: false,
        };
        let lane = self.scalar(1, &[id, uint(WIDTH - 1)], false)?;
        if matches!((op, name, args), (111, "waveGetLaneIndex", [])) {
            return Ok(lane);
        }
        match (op, name, args) {
            (110, "waveIsFirstLane", []) => {
                if active.is_none() {
                    return self.scalar(32, &[lane, uint(0)], false);
                }
                let first = self.first_active(id, lane, active)?;
                self.scalar(32, &[id, first], false)
            }
            (117, "waveReadLaneAt.i32" | "waveReadLaneAt.f32", &[v, _])
            | (118, "waveReadLaneFirst.i32" | "waveReadLaneFirst.f32", &[v]) => {
                if v.float(at)? != name.ends_with("f32") {
                    return Err(invalid(at));
                }
                let address = if let Some(index) = args.get(1) {
                    let base = self.scalar(1, &[id, uint(!(WIDTH - 1))], false)?;
                    if index.float(at)? {
                        return Err(invalid(at));
                    }
                    let idx = self.scalar(1, &[*index, uint(WIDTH - 1)], false)?;
                    let requested = self.scalar(60, &[base, idx], false)?;
                    if threads.is_multiple_of(WIDTH) {
                        requested
                    } else {
                        // An inactive lane has no defined value. Use a valid
                        // lane in this wave, keeping the scratch read in range.
                        let active = self.scalar(79, &[requested, uint(threads)], false)?;
                        self.scalar(55, &[active, requested, base], false)?
                    }
                } else {
                    self.first_active(id, lane, active)?
                };
                self.exchange(id, address, v)
            }
            (115, "waveActiveAllEqual.i32", &[v]) if !v.float(at)? => {
                let base = self.first_active(id, lane, active)?;
                let first = self.exchange(id, base, v)?;
                let eq = self.scalar(32, &[v, first], false)?;
                self.reduce(id, lane, eq, 1, false, active)
            }
            (113, "waveAnyTrue", &[v])
            | (114, "waveAllTrue", &[v])
            | (116, "waveActiveBallot", &[v])
            | (135, "waveAllOp", &[v])
            | (136, "wavePrefixOp", &[v])
                if !v.float(at)? =>
            {
                let bit = self.scalar(1, &[v, uint(1)], false)?;
                if op == 116 {
                    let selected = self.scalar(41, &[bit, lane], false)?;
                    let mask = self.reduce(id, lane, selected, 60, false, active)?;
                    let index = self.vector(&[mask, uint(0), uint(0), uint(0)], false)?;
                    return Ok(Value::Vector {
                        status: None,
                        index,
                        lanes: 4,
                        float: false,
                    });
                }
                let token = match op {
                    113 => 60,
                    114 => 1,
                    _ => 30,
                };
                let value = self.reduce(id, lane, bit, token, op == 136, active)?;
                if op <= 114 {
                    self.scalar(40, &[value], false)
                } else {
                    Ok(value)
                }
            }
            (120, "waveActiveBit.i32", &[v, kind]) if !v.float(at)? => {
                let token = match kind.number(at)? {
                    0 => 1,
                    1 => 60,
                    2 => 87,
                    _ => return Err(invalid(at)),
                };
                self.reduce(id, lane, v, token, false, active)
            }
            (119, "waveActiveOp.i32" | "waveActiveOp.f32", &[v, kind, signed])
            | (121, "wavePrefixOp.i32" | "wavePrefixOp.f32", &[v, kind, signed]) => {
                let float = v.float(at)?;
                let kind = kind.number(at)?;
                let unsigned = signed.number(at)?;
                if name.ends_with("f32") != float || unsigned > 1 || op == 121 && kind > 1 {
                    return Err(invalid(at));
                }
                let token = match (float, kind) {
                    (false, 0) => 30,
                    (false, 1) => 35,
                    (true, 0) => 0,
                    (true, 1) => 56,
                    (true, 2) => 51,
                    (true, 3) => 52,
                    (false, 2) => {
                        if unsigned != 0 {
                            84
                        } else {
                            37
                        }
                    }
                    (false, 3) => {
                        if unsigned != 0 {
                            83
                        } else {
                            36
                        }
                    }
                    _ => return Err(invalid(at)),
                };
                self.reduce(id, lane, v, token, op == 121, active)
            }
            _ => Err(ShaderError::unsupported(at, "DXIL wave operation")),
        }
    }
}
