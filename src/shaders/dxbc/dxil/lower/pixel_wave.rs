use super::{Body, Result, Value, invalid};
use crate::shaders::dxbc::wave::Wave;

impl Body {
    // Branch lowering executes the collective outside its original arm.
    // Keep participation as a final scalar operand on the linked token.
    fn collective(&mut self, wave: Wave, args: &[Value], active: Option<Value>) -> Result<u32> {
        let index = self.temp()?;
        let mask = match wave {
            Wave::Ballot => 15,
            Wave::WideMul | Wave::WidePrefixMul => 3,
            _ => 1,
        };
        let at = self.at;
        self.packet(wave.token(active.is_some()), |code| {
            code.extend([0x0010_0002 | mask << 4, index]);
            for arg in args.iter().copied().chain(active) {
                arg.source(code, at)?;
            }
            Ok(())
        })?;
        Ok(index)
    }

    pub(super) fn pixel_wave(
        &mut self,
        op: u32,
        name: &str,
        args: &[Value],
        active: Option<Value>,
    ) -> Result<Value> {
        use Wave::*;
        let at = self.at;
        if let Some((value, rest)) = args.split_first()
            && value.is_wide()
        {
            return self.pixel_wave64(op, name, value.halves(at)?, rest, active);
        }
        let wave = match (op, name, args) {
            (110, "waveIsFirstLane", []) => Elect,
            (111, "waveGetLaneIndex", []) => Lane,
            (112, "waveGetLaneCount", []) => Size,
            (113, "waveAnyTrue", [v]) if v.is_boolean() => Any,
            (114, "waveAllTrue", [v]) if v.is_boolean() => All,
            (115, "waveActiveAllEqual.i32", [v]) if !v.float(at)? => Equal,
            (115, "waveActiveAllEqual.f32", [v]) if v.float(at)? => EqualFloat,
            (116, "waveActiveBallot", [v]) if v.is_boolean() => Ballot,
            (135, "waveAllOp", [v]) if v.is_boolean() => Count,
            (136, "wavePrefixOp", [v]) if v.is_boolean() => PrefixCount,
            (117, "waveReadLaneAt.i32" | "waveReadLaneAt.f32", [v, lane])
                if !lane.float(at)? && v.float(at)? == name.ends_with("f32") =>
            {
                Read
            }
            (118, "waveReadLaneFirst.i32" | "waveReadLaneFirst.f32", [v])
                if v.float(at)? == name.ends_with("f32") =>
            {
                First
            }
            (120, "waveActiveBit.i32", [v, kind]) if !v.float(at)? => *[And, Or, Xor]
                .get(kind.number(at)? as usize)
                .ok_or_else(|| invalid(at))?,
            (119, "waveActiveOp.i32" | "waveActiveOp.f32", [v, kind, sign])
            | (121, "wavePrefixOp.i32" | "wavePrefixOp.f32", [v, kind, sign]) => {
                let float = v.float(at)?;
                let sign = sign.number(at)?;
                if sign > 1 || float != name.ends_with("f32") {
                    return Err(invalid(at));
                }
                let ops: &[Wave] = match (op, float, sign) {
                    (121, true, _) => &[FloatPrefixAdd, FloatPrefixMul],
                    (121, false, _) => &[PrefixAdd, PrefixMul],
                    (_, true, _) => &[FloatAdd, FloatMul, FloatMin, FloatMax],
                    (_, false, 0) => &[Add, Mul, SignedMin, SignedMax],
                    _ => &[Add, Mul, Min, Max],
                };
                *ops.get(kind.number(at)? as usize)
                    .ok_or_else(|| invalid(at))?
            }
            _ => return Err(invalid(at)),
        };
        let index = self.collective(wave, &args[..wave.arity()], active)?;
        Ok(match wave {
            Ballot => Value::Vector {
                status: None,
                index,
                mask: 15,
                float: false,
            },
            _ => Self::result(index, op != 115 && name.ends_with("f32")),
        })
    }

    fn pixel_wave64(
        &mut self,
        op: u32,
        name: &str,
        [lo, hi]: [Value; 2],
        rest: &[Value],
        active: Option<Value>,
    ) -> Result<Value> {
        use Wave::*;
        let at = self.at;
        let uint = |n| Value::Constant(n, false);
        let reduce = |body: &mut Self, wave, args: &[Value]| {
            body.collective(wave, args, active)
                .map(|i| Self::result(i, false))
        };
        match (op, name, rest) {
            (115, "waveActiveAllEqual.i64", []) => {
                let a = reduce(self, Equal, &[lo])?;
                let b = reduce(self, Equal, &[hi])?;
                self.scalar(1, &[a, b], false)
            }
            (117, "waveReadLaneAt.i64", [index]) if !index.float(at)? => {
                let low = reduce(self, Read, &[lo, *index])?;
                let high = reduce(self, Read, &[hi, *index])?;
                self.wide([low, high])
            }
            (118, "waveReadLaneFirst.i64", []) | (120, "waveActiveBit.i64", [_]) => {
                let wave = if let [kind] = rest {
                    *[And, Or, Xor]
                        .get(kind.number(at)? as usize)
                        .ok_or_else(|| invalid(at))?
                } else {
                    First
                };
                let low = reduce(self, wave, &[lo])?;
                let high = reduce(self, wave, &[hi])?;
                self.wide([low, high])
            }
            (119, "waveActiveOp.i64", [kind, sign]) | (121, "wavePrefixOp.i64", [kind, sign]) => {
                let unsigned = sign.number(at)?;
                let kind = kind.number(at)?;
                if unsigned > 1 || op == 121 && kind > 1 {
                    return Err(invalid(at));
                }
                match kind {
                    0 => {
                        // Each 16-bit limb can be summed across all 128 lanes
                        // before propagating carries into the next limb.
                        let add = if op == 121 { PrefixAdd } else { Add };
                        let a = self.scalar(1, &[lo, uint(65535)], false)?;
                        let b = self.scalar(85, &[lo, uint(16)], false)?;
                        let a = reduce(self, add, &[a])?;
                        let b = reduce(self, add, &[b])?;
                        let high = reduce(self, add, &[hi])?;
                        let carry = self.scalar(85, &[a, uint(16)], false)?;
                        let mid = self.scalar(30, &[b, carry], false)?;
                        let carry = self.scalar(85, &[mid, uint(16)], false)?;
                        let high = self.scalar(30, &[high, carry], false)?;
                        let shifted = self.scalar(41, &[b, uint(16)], false)?;
                        let low = self.scalar(30, &[a, shifted], false)?;
                        self.wide([low, high])
                    }
                    1 => {
                        let product = if op == 121 { WidePrefixMul } else { WideMul };
                        let index = self.collective(product, &[lo, hi], active)?;
                        self.wide([
                            Self::result(index, false),
                            Value::Scalar {
                                file: 0,
                                index,
                                lane: 1,
                                float: false,
                            },
                        ])
                    }
                    2 | 3 => {
                        let min = kind == 2;
                        let upper = match (min, unsigned != 0) {
                            (true, true) => Min,
                            (true, false) => SignedMin,
                            (false, true) => Max,
                            (false, false) => SignedMax,
                        };
                        let high = reduce(self, upper, &[hi])?;
                        let tie = self.scalar(32, &[hi, high], false)?;
                        let (lower, neutral) = if min { (Min, u32::MAX) } else { (Max, 0) };
                        let candidate = self.scalar(55, &[tie, lo, uint(neutral)], false)?;
                        let low = reduce(self, lower, &[candidate])?;
                        self.wide([low, high])
                    }
                    _ => Err(invalid(at)),
                }
            }
            _ => Err(invalid(at)),
        }
    }
}
