//! DXIL math calls use scalar SSA values. Emit ordinary shader tokens so
//! numeric conversions, exceptional values and WGSL generation stay shared.
use super::{Body, Result, ShaderError, Value, invalid};

impl Body {
    pub(super) fn result(index: u32, float: bool) -> Value {
        Value::Scalar {
            file: 0,
            index,
            lane: 0,
            float,
        }
    }

    fn pair(&mut self, token: u32, args: &[Value], second: bool) -> Result<Value> {
        let dst = self.temp()?;
        let outputs = if second {
            [0xd000, 0x0010_0012, dst]
        } else {
            [0x0010_0012, dst, 0xd000]
        };
        self.instruction(token, &outputs, args)?;
        Ok(Self::result(dst, token == 77))
    }

    pub(super) fn math(&mut self, op: u32, name: &str, args: &[Value]) -> Result<Value> {
        if name.ends_with(".i64") {
            return self.math64(op, name, args);
        }
        let float = name.ends_with(".f32");
        for arg in args {
            if arg.float(self.at)? != float {
                return Err(invalid(self.at));
            }
        }
        let token = match (op, name, args.len()) {
            // FAbs clears the sign bit, including on negative zero and NaNs.
            (6, "unary.f32", 1) => {
                return self.scalar(1, &[args[0], Value::Constant(0x7fff_ffff, false)], true);
            }
            (7, "unary.f32", 1) => 54 | 0x2000,
            (8..=11, "isSpecialFloat.f32", 1) => {
                // Compare the unsigned magnitude so no floating operation
                // flushes subnormals or quiets NaNs before classification.
                let bits = |n| Value::Constant(n, false);
                let magnitude = self.scalar(1, &[args[0], bits(0x7fff_ffff)], false)?;
                let infinity = bits(0x7f80_0000);
                return match op {
                    8 => self.compare(34, [magnitude, infinity]),
                    9 => self.compare(32, [magnitude, infinity]),
                    10 => self.compare(36, [magnitude, infinity]),
                    _ => {
                        // Subtract the smallest normal. Smaller values wrap
                        // beyond the upper end of the normal range.
                        let offset = self.scalar(30, &[magnitude, bits(0xff80_0000)], false)?;
                        self.compare(36, [offset, bits(0x7f00_0000)])
                    }
                };
            }
            (12 | 13, "unary.f32", 1) => return self.pair(77, args, op == 12),
            (14..=20, "unary.f32", 1) => 0x708 + (op - 14),
            (21, "unary.f32", 1) => 25,
            (22, "unary.f32", 1) => 26,
            (23, "unary.f32", 1) => 47,
            (24, "unary.f32", 1) => 75,
            (25, "unary.f32", 1) => 68,
            (26..=29, "unary.f32", 1) => 64 + op - 26,
            (30, "unary.i32", 1) => 141,
            (31, "unaryBits.i32", 1) => 134,
            (32, "unaryBits.i32", 1) => 136,
            (33, "unaryBits.i32", 1) => 135,
            (34, "unaryBits.i32", 1) => 137,
            (35, "binary.f32", 2) => 52,
            (36, "binary.f32", 2) => 51,
            (37 | 38, "binary.i32", 2) => op - 1,
            (39 | 40, "binary.i32", 2) => op + 44,
            (41..=43, "binaryWithTwoOuts.i32", 2) | (44 | 45, "binaryWithCarryOrBorrow.i32", 2) => {
                // DXIL preserves the original two DXBC destinations:
                // high/low, quotient/remainder, or result/carry.
                let token = [38, 81, 78, 132, 133][(op - 41) as usize];
                return Ok(Value::IntegerPair {
                    registers: self.pair_registers(token, [args[0], args[1]])?,
                    carry: op >= 44,
                });
            }
            (46, "tertiary.f32", 3) => 50,
            (48 | 49, "tertiary.i32", 3) => 35,
            (50, "tertiary.i32", 3) => 213,
            (51, "tertiary.i32", 3) => 139,
            (52, "tertiary.i32", 3) => 138,
            (53, "quaternary.i32", 4) => 140,
            (54, "dot2.f32", 4) | (55, "dot3.f32", 6) | (56, "dot4.f32", 8) => {
                let (lhs, rhs) = args.split_at(args.len() / 2);
                let a = self.vector(lhs, true)?;
                let b = self.vector(rhs, true)?;
                let dst = self.temp()?;
                self.instruction(
                    op - 39,
                    &[0x0010_0012, dst, 0x0010_0e46, a, 0x0010_0e46, b],
                    &[],
                )?;
                return Ok(Self::result(dst, true));
            }
            _ => {
                return Err(ShaderError::unsupported(
                    self.at,
                    "DXIL math intrinsic or overload",
                ));
            }
        };
        self.scalar(token, args, float)
    }

    pub(super) fn int_division(&mut self, op: u64, operands: [Value; 2]) -> Result<Value> {
        let remainder = op >= 5;
        if op == 3 || op == 5 {
            return self.pair(78, &operands, remainder);
        }
        // sdiv truncates toward zero. srem takes the dividend's sign.
        let sign = |body: &mut Self, x| body.scalar(42, &[x, Value::Constant(31, false)], false);
        let a = sign(self, operands[0])?;
        let b = sign(self, operands[1])?;
        let lhs = self.apply_sign(operands[0], a)?;
        let rhs = self.apply_sign(operands[1], b)?;
        let value = self.pair(78, &[lhs, rhs], remainder)?;
        let mask = if remainder {
            a
        } else {
            self.scalar(87, &[a, b], false)?
        };
        self.apply_sign(value, mask)
    }

    fn apply_sign(&mut self, value: Value, sign: Value) -> Result<Value> {
        let flipped = self.scalar(87, &[value, sign], false)?;
        let carry = self.scalar(40, &[sign], false)?;
        self.scalar(30, &[flipped, carry], false)
    }
}
