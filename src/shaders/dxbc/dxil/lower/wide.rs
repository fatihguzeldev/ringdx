//! LLVM i64 values stay as a low and high DWORD. Reuse the existing two-output
//! integer instructions for carry, borrow and the high half of a product.
use super::{Body, Result, ShaderError, Value, invalid};

type Pair = [Value; 2];
fn bits(n: u32) -> Value {
    Value::Constant(n, false)
}

impl Value {
    pub(super) fn is_wide(self) -> bool {
        matches!(self, Self::Int64(_) | Self::Wide { .. })
    }

    pub(super) fn halves(self, at: usize) -> Result<Pair> {
        match self {
            Self::Int64(n) => Ok([bits(n as u32), bits((n >> 32) as u32)]),
            Self::Wide { lo, hi } => Ok([Body::result(lo, false), Body::result(hi, false)]),
            _ => Err(invalid(at)),
        }
    }
}

impl Body {
    fn word(&mut self, op: u32, args: &[Value]) -> Result<Value> {
        self.scalar(op, args, false)
    }

    pub(super) fn wide(&mut self, [low, high]: Pair) -> Result<Value> {
        Ok(Value::Wide {
            lo: self.register(low)?,
            hi: self.register(high)?,
        })
    }

    pub(super) fn extend(&mut self, src: Value, signed: bool) -> Result<Value> {
        if src.float(self.at)? {
            return Err(invalid(self.at));
        }
        let hi = if signed {
            self.word(42, &[src, bits(31)])?
        } else {
            bits(0)
        };
        self.wide([src, hi])
    }

    pub(super) fn wide_to_float(&mut self, src: Value, signed: bool) -> Result<Value> {
        if let Value::Int64(value) = src {
            let f = if signed {
                (value as i64) as f32
            } else {
                value as f32
            };
            return Ok(Value::Constant(f.to_bits(), true));
        }
        let mut pair = src.halves(self.at)?;
        let sign = if signed {
            let sign = self.word(1, &[pair[1], bits(0x8000_0000)])?;
            pair = self.conditional_negate(pair, sign)?;
            Some(sign)
        } else {
            None
        };
        // Round only once. Keep the top 32 significant bits and fold every
        // discarded one into the low bit, distinguishing ties from round-up.
        let [lo, hi] = pair;
        let leading = self.word(135, &[hi])?;
        let shift = self.word(40, &[leading])?;
        let top = self.word(41, &[hi, leading])?;
        let bottom = self.word(85, &[lo, shift])?;
        // Shader shifts wrap at 32, so an already full high word takes no bits.
        let bottom = self.word(55, &[leading, bottom, bits(0)])?;
        let discarded = self.word(41, &[lo, leading])?;
        let sticky = self.word(55, &[discarded, bits(1), bits(0)])?;
        let top = self.word(60, &[top, bottom])?;
        let top = self.word(60, &[top, sticky])?;
        let word = self.word(55, &[hi, top, lo])?;
        let rounded = self.word(86, &[word])?;
        // A nonzero high word scales the rounded result by 2^(32 - leading).
        let power = self.word(30, &[shift, bits(32)])?;
        let power = self.word(55, &[hi, power, bits(0)])?;
        let exponent = self.word(41, &[power, bits(23)])?;
        let magnitude = self.scalar(30, &[rounded, exponent], true)?;
        match sign {
            Some(sign) => self.scalar(60, &[magnitude, sign], true),
            None => Ok(magnitude),
        }
    }

    pub(super) fn float_to_wide(&mut self, value: Value, signed: bool) -> Result<Value> {
        let magnitude = if signed {
            self.scalar(1, &[value, bits(0x7fff_ffff)], true)?
        } else {
            value
        };
        // Division by a power of two and the high word's conversion back to
        // float are exact for every representable in-range integral input.
        let scale = 4294967296.0f32;
        let factor = |x: f32| Value::Constant(x.to_bits(), true);
        let scaled = self.scalar(56, &[magnitude, factor(1. / scale)], true)?;
        let high = self.word(28, &[scaled])?;
        let upper = self.scalar(86, &[high], true)?;
        let remainder = self.scalar(50, &[upper, factor(-scale), magnitude], true)?;
        let low = self.word(28, &[remainder])?;
        if !signed {
            // The largest in-range float has a high word below UINT_MAX.
            let saturated = self.word(32, &[high, bits(u32::MAX)])?;
            let low = self.word(60, &[low, saturated])?;
            return self.wide([low, high]);
        }
        let sign = self.word(42, &[value, bits(31)])?;
        let [lo, hi] = self.conditional_negate([low, high], sign)?;
        let overflow = self.word(80, &[high, bits(0x8000_0000)])?;
        let limit = self.word(87, &[sign, bits(0x7fff_ffff)])?;
        let low_limit = self.word(87, &[sign, bits(u32::MAX)])?;
        let lo = self.word(55, &[overflow, low_limit, lo])?;
        let hi = self.word(55, &[overflow, limit, hi])?;
        self.wide([lo, hi])
    }

    pub(super) fn pair_registers(&mut self, op: u32, args: Pair) -> Result<[u32; 2]> {
        let a = self.temp()?;
        let b = self.temp()?;
        self.instruction(op, &[0x0010_0012, a, 0x0010_0012, b], &args)?;
        Ok([a, b])
    }

    fn two_outputs(&mut self, op: u32, args: Pair) -> Result<Pair> {
        Ok(self
            .pair_registers(op, args)?
            .map(|index| Self::result(index, false)))
    }

    fn subtract(&mut self, [a, b]: Pair, [c, d]: Pair) -> Result<Pair> {
        let [lo, borrow] = self.two_outputs(133, [a, c])?;
        let sub = self.word(30, &[d, borrow])?;
        let neg = self.word(40, &[sub])?;
        Ok([lo, self.word(30, &[b, neg])?])
    }

    // DXBC masks every shift count to five bits. Distinguish a shift by
    // zero (no transfer between words) from a shift by an entire word.
    fn shift(&mut self, op: u64, [lo, hi]: Pair, count: Value) -> Result<Pair> {
        let left = op == 7;
        let signed = op == 9;
        let shift = if left {
            41
        } else if signed {
            42
        } else {
            85
        };
        let [a, b] = if left { [lo, hi] } else { [hi, lo] };
        let result = |a, b| if left { [a, b] } else { [b, a] };
        if let Value::Constant(n, false) = count {
            if n >= 64 {
                return Err(invalid(self.at));
            }
            if n == 0 {
                return Ok([lo, hi]);
            }
            if n >= 32 {
                let fill = if signed {
                    self.word(42, &[a, bits(31)])?
                } else {
                    bits(0)
                };
                return Ok(result(
                    fill,
                    if n == 32 {
                        a
                    } else {
                        self.word(shift, &[a, bits(n - 32)])?
                    },
                ));
            }
        }
        let shifted = self.word(shift, &[a, count])?;
        let other = self.word(if left { 41 } else { 85 }, &[b, count])?;
        let neg = self.word(40, &[count])?;
        let carry = self.word(if left { 85 } else { 41 }, &[a, neg])?;
        let mixed = self.word(60, &[other, carry])?;
        if matches!(count, Value::Constant(..)) {
            return Ok(result(shifted, mixed));
        }
        let above = self.word(1, &[count, bits(32)])?;
        let fill = if signed {
            self.word(42, &[a, bits(31)])?
        } else {
            bits(0)
        };
        let first = self.word(55, &[above, fill, shifted])?;
        let below = self.word(55, &[count, mixed, b])?;
        let second = self.word(55, &[above, shifted, below])?;
        Ok(result(first, second))
    }

    fn conditional_negate(&mut self, src: Pair, sign: Value) -> Result<Pair> {
        let neg = self.subtract([bits(0); 2], src)?;
        Ok([
            self.word(55, &[sign, neg[0], src[0]])?,
            self.word(55, &[sign, neg[1], src[1]])?,
        ])
    }

    fn divide(&mut self, op: u64, mut dividend: Pair, mut divisor: Pair) -> Result<Pair> {
        let remainder = op >= 5;
        let sign = if op == 4 || op == 6 {
            let a = self.word(85, &[dividend[1], bits(31)])?;
            let b = self.word(85, &[divisor[1], bits(31)])?;
            dividend = self.conditional_negate(dividend, a)?;
            divisor = self.conditional_negate(divisor, b)?;
            Some(if remainder {
                a
            } else {
                self.word(87, &[a, b])?
            })
        } else {
            None
        };

        // Shift the dividend out of q from the MSB and insert one quotient
        // bit at the LSB. The remainder before step n contains at most n-1
        // bits. A single bounded shader loop avoids unrolling 64 copies.
        let mut vars = [0; 5];
        for (dst, value) in
            vars.iter_mut()
                .zip([dividend[0], dividend[1], bits(0), bits(0), bits(64)])
        {
            *dst = self.temp()?;
            self.instruction(54, &[0x0010_0012, *dst], &[value])?;
        }
        let [ql, qh, rl, rh, count] = vars.map(|n| Self::result(n, false));
        self.code.push(0x0100_0030);
        let [q0, q1] = self.shift(7, [ql, qh], bits(1))?;
        let [r0, r1] = self.shift(7, [rl, rh], bits(1))?;
        let top = self.word(85, &[qh, bits(31)])?;
        let r0 = self.word(60, &[r0, top])?;
        let ge = self.compare_words(35, [r0, r1], divisor)?;
        let [sub0, sub1] = self.subtract([r0, r1], divisor)?;
        let bit = self.word(1, &[ge, bits(1)])?;
        let q0 = self.word(60, &[q0, bit])?;
        for (dst, value) in vars.into_iter().zip([
            q0,
            q1,
            self.word(55, &[ge, sub0, r0])?,
            self.word(55, &[ge, sub1, r1])?,
        ]) {
            self.instruction(54, &[0x0010_0012, dst], &[value])?;
        }
        self.instruction(30, &[0x0010_0012, vars[4]], &[count, bits(u32::MAX)])?;
        self.instruction(3, &[], &[count])?;
        self.code.push(0x0100_0016);
        let result = if remainder { [rl, rh] } else { [ql, qh] };
        if let Some(sign) = sign {
            self.conditional_negate(result, sign)
        } else {
            Ok(result)
        }
    }

    pub(super) fn binary64(&mut self, op: u64, lhs: Value, rhs: Value) -> Result<Value> {
        let [a, b] = lhs.halves(self.at)?;
        let [c, d] = rhs.halves(self.at)?;
        let pair = match op {
            0 => {
                let [lo, carry] = self.two_outputs(132, [a, c])?;
                let sum = self.word(30, &[b, d])?;
                [lo, self.word(30, &[sum, carry])?]
            }
            1 => self.subtract([a, b], [c, d])?,
            2 => {
                let [hi, lo] = self.two_outputs(81, [a, c])?;
                let t = self.word(35, &[a, d, hi])?;
                [lo, self.word(35, &[b, c, t])?]
            }
            3..=6 => self.divide(op, [a, b], [c, d])?,
            7..=9 => self.shift(op, [a, b], c)?,
            10..=12 => {
                let code = [1, 60, 87][op as usize - 10];
                [self.word(code, &[a, c])?, self.word(code, &[b, d])?]
            }
            _ => {
                return Err(ShaderError::unsupported(
                    self.at,
                    "DXIL i64 binary operator",
                ));
            }
        };
        self.wide(pair)
    }

    pub(super) fn math64(&mut self, op: u32, name: &str, args: &[Value]) -> Result<Value> {
        match (op, name, args) {
            (30, "unary.i64", &[value]) => {
                let [lo, hi] = value.halves(self.at)?;
                let low = self.word(141, &[hi])?;
                let high = self.word(141, &[lo])?;
                self.wide([low, high])
            }
            (31, "unaryBits.i64", &[value]) => {
                let [lo, hi] = value.halves(self.at)?;
                let a = self.word(134, &[lo])?;
                let b = self.word(134, &[hi])?;
                self.word(30, &[a, b])
            }
            (32..=34, "unaryBits.i64", &[value]) => {
                let [mut lo, mut hi] = value.halves(self.at)?;
                if op == 34 {
                    // Both words use bit 63 as the sign. The low word's own
                    // top bit has no bearing on a signed 64-bit search.
                    let sign = self.word(42, &[hi, bits(31)])?;
                    lo = self.word(87, &[lo, sign])?;
                    hi = self.word(87, &[hi, sign])?;
                }
                let (first, second, scan) = if op == 32 {
                    (lo, hi, 136)
                } else {
                    (hi, lo, 135)
                };
                let word = self.word(55, &[first, first, second])?;
                let index = self.word(scan, &[word])?;
                let offset = self.word(55, &[first, bits(0), bits(32)])?;
                let position = self.word(30, &[index, offset])?;
                // DXIL counts from the selected end, returning -1 for no set bit.
                self.word(55, &[word, position, bits(u32::MAX)])
            }
            (48 | 49, "tertiary.i64", &[lhs, rhs, addend]) => {
                // Signed and unsigned MAD retain the same low 64 bits.
                let product = self.binary64(2, lhs, rhs)?;
                self.binary64(0, product, addend)
            }
            (37..=40, "binary.i64", &[lhs, rhs]) => {
                let greater = self.compare64(if op <= 38 { 38 } else { 34 }, lhs, rhs)?;
                if op.is_multiple_of(2) {
                    self.select64(greater, rhs, lhs)
                } else {
                    self.select64(greater, lhs, rhs)
                }
            }
            _ => Err(ShaderError::unsupported(
                self.at,
                "DXIL i64 math intrinsic or overload",
            )),
        }
    }

    fn compare_words(&mut self, predicate: u64, [a, b]: Pair, [c, d]: Pair) -> Result<Value> {
        // The low half is unsigned even for a signed comparison.
        let high_eq = self.word(32, &[b, d])?;
        if predicate == 32 || predicate == 33 {
            let low_eq = self.word(32, &[a, c])?;
            let eq = self.word(1, &[low_eq, high_eq])?;
            return if predicate == 32 {
                Ok(eq)
            } else {
                self.word(59, &[eq])
            };
        }
        let (lt, ge) = match predicate {
            34..=37 => (79, 80),
            38..=41 => (34, 33),
            _ => return Err(invalid(self.at)),
        };
        let reverse = matches!(predicate, 34 | 37 | 38 | 41);
        let args = |x, y| if reverse { [y, x] } else { [x, y] };
        let strict = predicate.is_multiple_of(2);
        let high = self.word(if strict { lt } else { ge }, &args(b, d))?;
        let low = self.word(if strict { 79 } else { 80 }, &args(a, c))?;
        self.word(55, &[high_eq, low, high])
    }

    pub(super) fn compare64(&mut self, predicate: u64, lhs: Value, rhs: Value) -> Result<Value> {
        self.compare_words(predicate, lhs.halves(self.at)?, rhs.halves(self.at)?)
    }

    pub(super) fn select64(&mut self, condition: Value, yes: Value, no: Value) -> Result<Value> {
        let [a, b] = yes.halves(self.at)?;
        let [c, d] = no.halves(self.at)?;
        if condition.float(self.at)? {
            return Err(invalid(self.at));
        }
        let lo = self.word(55, &[condition, a, c])?;
        let hi = self.word(55, &[condition, b, d])?;
        self.wide([lo, hi])
    }
}
