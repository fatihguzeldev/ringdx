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

    fn register(&mut self, src: Value) -> Result<u32> {
        if let Value::Scalar {
            file: 0,
            index,
            lane: 0,
            float: false,
        } = src
        {
            return Ok(index);
        }
        if src.float(self.at)? {
            return Err(invalid(self.at));
        }
        let dst = self.temp()?;
        self.instruction(54, &[0x0010_0012, dst], &[src])?;
        Ok(dst)
    }

    fn wide(&mut self, [low, high]: Pair) -> Result<Value> {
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

    fn two_outputs(&mut self, op: u32, args: Pair) -> Result<Pair> {
        let a = self.temp()?;
        let b = self.temp()?;
        self.instruction(op, &[0x0010_0012, a, 0x0010_0012, b], &args)?;
        Ok([Self::result(a, false), Self::result(b, false)])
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
