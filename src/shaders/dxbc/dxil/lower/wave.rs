//! Group-wide exchanges require all lanes to reach the same barrier.
//! Partition flattened thread IDs into 32-lane waves. Scratch is reused
//! after all readers finish and is never shared between waves.
use super::{Body, Result, ShaderError, Value, invalid};

const WIDTH: u32 = 32;
fn uint(v: u32) -> Value {
    Value::Constant(v, false)
}

fn integer_operand(value: Value, name: &str, at: usize) -> Result<bool> {
    Ok(if value.is_wide() {
        name.ends_with("i64")
    } else {
        name.ends_with("i32") && !value.float(at)?
    })
}

mod control;
pub(super) use control::Call;

pub(super) const GROUP_INDEX: Value = Value::Scalar {
    file: 36,
    index: 0,
    lane: 0,
    float: false,
};

impl Body {
    // Wave lane indices must agree with quad reads. For 2D groups, pack
    // adjacent 2x2 blocks in Z order without changing SV_GroupIndex.
    pub(super) fn prepare_quad_index(&mut self) -> Result<()> {
        let [width, height, depth] = self.sig.workgroup;
        if height == 1 && depth == 1 && width.is_multiple_of(4) {
            return Ok(());
        }
        if !width.is_multiple_of(2) || !height.is_multiple_of(2) {
            return Err(invalid(self.at));
        }
        if width == 2 {
            return Ok(());
        }
        self.thread_mask[2] |= 0x30;
        self.thread_mask[3] = 16;
        let thread = |lane| Value::Scalar {
            file: 34,
            index: 0,
            lane,
            float: false,
        };
        let pair = self.scalar(1, &[thread(0), uint(!1)], false)?;
        let odd = self.scalar(1, &[thread(1), uint(1)], false)?;
        let row = self.scalar(55, &[odd, uint(2u32.wrapping_sub(width)), uint(0)], false)?;
        let offset = self.scalar(30, &[pair, row], false)?;
        self.wave_index = self.scalar(30, &[GROUP_INDEX, offset], false)?;
        Ok(())
    }

    pub(super) fn quad(&mut self, op: u32, name: &str, args: &[Value]) -> Result<Value> {
        let at = self.at;
        let [value, lane] = args else {
            return Err(invalid(at));
        };
        if value.is_wide() {
            let scalar_name = match name {
                "quadOp.i64" => "quadOp.i32",
                "quadReadLaneAt.i64" => "quadReadLaneAt.i32",
                _ => return Err(invalid(at)),
            };
            let [lo, hi] = value.halves(at)?;
            let low = self.quad(op, scalar_name, &[lo, *lane])?;
            let high = self.quad(op, scalar_name, &[hi, *lane])?;
            return self.wide([low, high]);
        }
        let float = value.float(at)?;
        if float != name.ends_with("f32") || lane.float(at)? {
            return Err(invalid(at));
        }
        let mask = match (op, name) {
            (122, "quadReadLaneAt.i32" | "quadReadLaneAt.f32") => None,
            (123, "quadOp.i32" | "quadOp.f32") => {
                let direction = lane.number(at)?;
                if direction > 2 {
                    return Err(invalid(at));
                }
                Some(1 + direction)
            }
            _ => return Err(invalid(at)),
        };
        if self.sig.stage == 0 {
            let (token, count) = match mask {
                Some(bits) => (0x704 + bits, 1),
                None => (0x704, 2),
            };
            return self.scalar(token, &args[..count], float);
        }
        let id = self.wave_index;
        let peer = match mask {
            Some(bits) => self.scalar(87, &[id, uint(bits)], false)?,
            None => {
                let base = self.scalar(1, &[id, uint(!3)], false)?;
                let offset = self.scalar(1, &[*lane, uint(3)], false)?;
                self.scalar(60, &[base, offset], false)?
            }
        };
        self.exchange(id, peer, *value)
    }

    fn exchange(&mut self, id: Value, source: Value, value: Value) -> Result<Value> {
        if value.is_wide() {
            // Read both words in separate phases to keep scratch at one word per lane.
            let [lo, hi] = value.halves(self.at)?;
            let low = self.exchange(id, source, lo)?;
            let high = self.exchange(id, source, hi)?;
            return self.wide([low, high]);
        }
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
        self.shared_load(0, other, float)
    }

    fn combine64(&mut self, op: u32, a: Value, b: Value) -> Result<Value> {
        match op {
            1 => self.binary64(10, a, b),
            60 => self.binary64(11, a, b),
            87 => self.binary64(12, a, b),
            30 => self.binary64(0, a, b),
            35 => self.binary64(2, a, b),
            37 | 36 | 84 | 83 => {
                let lt = self.compare64(if matches!(op, 37 | 36) { 40 } else { 36 }, a, b)?;
                if matches!(op, 37 | 84) {
                    self.select64(lt, a, b)
                } else {
                    self.select64(lt, b, a)
                }
            }
            _ => Err(invalid(self.at)),
        }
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
        let wide = value.is_wide();
        let float = !wide && value.float(self.at)?;
        let identity = if wide {
            Value::Int64(match op {
                30 | 60 | 83 | 87 => 0,
                35 => 1,
                37 => i64::MAX as u64,
                36 => i64::MIN as u64,
                1 | 84 => u64::MAX,
                _ => return Err(invalid(self.at)),
            })
        } else {
            Value::Constant(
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
            )
        };
        let choose = |body: &mut Self, condition, yes, no| {
            if wide {
                body.select64(condition, yes, no)
            } else {
                body.scalar(55, &[condition, yes, no], float)
            }
        };
        if let Some(mask) = active {
            value = choose(self, mask, value, identity)?;
        }
        if prefix {
            // Turn an inclusive scan into an exclusive one. Clamp the
            // predecessor within its wave even when the result is ignored.
            let prev = self.scalar(30, &[id, uint(u32::MAX)], false)?;
            let prev = self.scalar(55, &[lane, prev, id], false)?;
            let before = self.exchange(id, prev, value)?;
            value = choose(self, lane, before, identity)?;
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
            let combined = if wide {
                self.combine64(op, value, rhs)?
            } else if op == 35 {
                self.scalar(op, &[value, rhs, uint(0)], false)?
            } else {
                self.scalar(op, &[value, rhs], float)?
            };
            value = if let Some(ok) = active {
                choose(self, ok, combined, value)?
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
        if self.sig.stage == 0 {
            return if matches!(op, 122 | 123) {
                self.quad(op, name, args)
            } else {
                self.pixel_wave(op, name, args, active)
            };
        }
        let threads = self.sig.threads;
        if threads == 0 {
            return Err(ShaderError::unsupported(at, "DXIL wave requires compute"));
        }
        if matches!((op, name, args), (112, "waveGetLaneCount", [])) {
            return Ok(uint(WIDTH));
        }
        self.thread_mask[3] = 16;
        if matches!(op, 122 | 123) {
            return self.quad(op, name, args);
        }
        let id = self.wave_index;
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
            (117, "waveReadLaneAt.i32" | "waveReadLaneAt.f32" | "waveReadLaneAt.i64", &[v, _])
            | (
                118,
                "waveReadLaneFirst.i32" | "waveReadLaneFirst.f32" | "waveReadLaneFirst.i64",
                &[v],
            ) => {
                if v.is_wide() != name.ends_with("i64")
                    || !v.is_wide() && v.float(at)? != name.ends_with("f32")
                {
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
            (
                115,
                "waveActiveAllEqual.i32" | "waveActiveAllEqual.i64" | "waveActiveAllEqual.f32",
                &[v],
            ) => {
                if !(integer_operand(v, name, at)? || name.ends_with("f32") && v.float(at)?)
                    || v.is_boolean()
                {
                    return Err(invalid(at));
                }
                let base = self.first_active(id, lane, active)?;
                let first = self.exchange(id, base, v)?;
                let eq = if v.is_wide() {
                    self.compare64(32, v, first)?
                } else {
                    // Floating equality treats +0 and -0 as equal.
                    self.scalar(if v.float(at)? { 24 } else { 32 }, &[v, first], false)?
                };
                self.reduce(id, lane, eq, 1, false, active)
            }
            (113, "waveAnyTrue", &[v])
            | (114, "waveAllTrue", &[v])
            | (116, "waveActiveBallot", &[v])
            | (135, "waveAllOp", &[v])
            | (136, "wavePrefixOp", &[v])
                if v.is_boolean() =>
            {
                let bit = self.scalar(1, &[v, uint(1)], false)?;
                if op == 116 {
                    let selected = self.scalar(41, &[bit, lane], false)?;
                    let mask = self.reduce(id, lane, selected, 60, false, active)?;
                    let index = self.vector(&[mask, uint(0), uint(0), uint(0)], false)?;
                    return Ok(Value::Vector {
                        status: None,
                        index,
                        mask: 15,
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
            (120, "waveActiveBit.i32" | "waveActiveBit.i64", &[v, kind])
                if integer_operand(v, name, at)? =>
            {
                let token = match kind.number(at)? {
                    0 => 1,
                    1 => 60,
                    2 => 87,
                    _ => return Err(invalid(at)),
                };
                self.reduce(id, lane, v, token, false, active)
            }
            (
                119,
                "waveActiveOp.i32" | "waveActiveOp.f32" | "waveActiveOp.i64",
                &[v, kind, signed],
            )
            | (
                121,
                "wavePrefixOp.i32" | "wavePrefixOp.f32" | "wavePrefixOp.i64",
                &[v, kind, signed],
            ) => {
                if v.is_wide() != name.ends_with("i64") {
                    return Err(invalid(at));
                }
                let float = !v.is_wide() && v.float(at)?;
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

#[cfg(test)]
mod tests {
    use super::super::Signatures;
    use super::*;
    #[test]
    fn all_equal_float_produces_a_predicate_in_each_wave_path() {
        for stage in [0, 5, 13, 14] {
            let sig = Signatures {
                stage,
                threads: if stage == 0 { 0 } else { 40 },
                ..Default::default()
            };
            let mut b = Body::new(sig, false, 0);
            let arg = [Value::Constant((-0f32).to_bits(), true)];
            let result = b.wave(115, "waveActiveAllEqual.f32", &arg, None).unwrap();
            assert!(result.predicate(0).is_ok());
            if stage != 0 {
                let mut words = b.code.as_slice();
                let mut float_eq = 0;
                while !words.is_empty() {
                    float_eq += usize::from(words[0] & 2047 == 24);
                    words = &words[(words[0] >> 24) as usize..];
                }
                assert_eq!(float_eq, 1);
            }
            b.waves = Some(vec![]);
            let deferred = b.defer_wave(115, 0, true, &arg).unwrap();
            assert!(deferred.predicate(0).is_ok());
            assert!(
                b.wave(115, "waveActiveAllEqual.f32", &[uint(5)], None)
                    .is_err()
            );
            assert!(b.wave(113, "waveAnyTrue", &[uint(1)], None).is_err());
        }
    }
}
