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
            (12 | 13, "unary.f32", 1) => return self.pair(77, args, op == 12),
            (21, "unary.f32", 1) => 25,
            (22, "unary.f32", 1) => 26,
            (23, "unary.f32", 1) => 47,
            (24, "unary.f32", 1) => 75,
            (25, "unary.f32", 1) => 68,
            (26..=29, "unary.f32", 1) => 64 + op - 26,
            (30, "unary.i32", 1) => 141,
            (31, "unaryBits.i32", 1) => 134,
            (32, "unaryBits.i32", 1) => 136,
            (33 | 34, "unaryBits.i32", 1) => {
                // DXC emits 31 - result for HLSL firstbithigh. Count from
                // the MSB without changing the legacy token path. Zero (or
                // signed -1) must still produce the all-ones sentinel.
                let mut bits = args[0];
                if op == 34 {
                    let sign = self.scalar(42, &[bits, Value::Constant(31, false)], false)?;
                    bits = self.scalar(87, &[bits, sign], false)?;
                }
                let reversed = self.scalar(141, &[bits], false)?;
                return self.scalar(136, &[reversed], false);
            }
            (35, "binary.f32", 2) => 52,
            (36, "binary.f32", 2) => 51,
            (37 | 38, "binary.i32", 2) => op - 1,
            (39 | 40, "binary.i32", 2) => op + 44,
            (46, "tertiary.f32", 3) => 50,
            (48 | 49, "tertiary.i32", 3) => 35,
            (51, "tertiary.i32", 3) => 139,
            (52, "tertiary.i32", 3) => 138,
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
