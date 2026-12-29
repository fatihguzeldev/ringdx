//! LLVM arithmetic and conversions. Operands have been resolved against
//! their SSA scope by the function decoder.
use super::{Body, Result, ShaderError, Value, Values, invalid};
impl Body {
    pub(super) fn binary(&mut self, op: u64, args: [Value; 2]) -> Result<Value> {
        let at = self.at;
        if args.iter().any(|v| v.is_boolean()) {
            let token = match op {
                10 => 1,
                11 => 60,
                12 => 87,
                _ => return Err(invalid(at)),
            };
            let args = [args[0].mask(at)?, args[1].mask(at)?];
            return self.scalar(token, &args, false)?.predicate(at);
        }
        if args[0].is_wide() {
            return self.binary64(op, args[0], args[1]);
        }
        let float = args[0].float(at)?;
        if float != args[1].float(at)? {
            return Err(invalid(at));
        }
        let op = match (float, op) {
            (true, 0) => 0,
            (true, 1) => {
                return self.scalar(
                    50,
                    &[args[1], Value::Constant((-1f32).to_bits(), true), args[0]],
                    true,
                );
            }
            (true, 2) => 56,
            (true, 4) => 14,
            (false, 0) => 30,
            (false, 1) => {
                let rhs = self.scalar(40, &args[1..], false)?;
                return self.scalar(30, &[args[0], rhs], false);
            }
            (false, 2) => {
                return self.scalar(35, &[args[0], args[1], Value::Constant(0, false)], false);
            }
            (false, 3..=6) => return self.int_division(op, args),
            (false, 7) => 41,
            (false, 8) => 85,
            (false, 9) => 42,
            (false, 10) => 1,
            (false, 11) => 60,
            (false, 12) => 87,
            _ => return Err(ShaderError::unsupported(at, "DXIL binary operator")),
        };
        self.scalar(op, &args, float)
    }
    pub(super) fn cast(
        &mut self,
        values: &Values,
        src: Value,
        ty: u64,
        kind: u64,
    ) -> Result<Value> {
        let at = self.at;
        if kind == 0 && values.is_i1(ty) {
            let word = if src.is_wide() {
                src.halves(at)?[0]
            } else {
                src
            };
            if word.float(at)? {
                return Err(invalid(at));
            }
            let bit = self.scalar(1, &[word, Value::Constant(1, false)], false)?;
            return self.scalar(40, &[bit], false)?.predicate(at);
        }
        if src.is_boolean() && matches!(kind, 1 | 2 | 5 | 6) {
            let unsigned = matches!(kind, 1 | 5);
            let word = match src {
                Value::Boolean(b) if unsigned => Value::Constant(u32::from(b), false),
                Value::Predicate(_) if unsigned => {
                    self.scalar(1, &[src, Value::Constant(1, false)], false)?
                }
                Value::Predicate(index) => Self::result(index, false),
                _ => src.mask(at)?,
            };
            if values.is_i64(ty) && kind <= 2 {
                return self.extend(word, kind == 2);
            }
            return match (kind, values.scalar_float(ty, at)?) {
                (1 | 2, false) => Ok(word),
                (5, true) => self.scalar(86, &[word], true),
                (6, true) => self.scalar(43, &[word], true),
                _ => Err(invalid(at)),
            };
        }
        if values.is_i64(ty) && matches!(kind, 1 | 2) {
            return self.extend(src, kind == 2);
        }
        if matches!(kind, 3 | 4) && values.is_i64(ty) && src.float(at)? {
            return self.float_to_wide(src, kind == 4);
        }
        let float = values.scalar_float(ty, at)?;
        if matches!(kind, 5 | 6) && float && src.is_wide() {
            return self.wide_to_float(src, kind == 6);
        }
        if kind == 0 && !float && src.is_wide() {
            return Ok(src.halves(at)?[0]);
        }
        let op = match (kind, src.float(at)?, float) {
            (3, true, false) => 28,
            (4, true, false) => 27,
            (5, false, true) => 86,
            (6, false, true) => 43,
            (11, _, _) => 54,
            _ => return Err(ShaderError::unsupported(at, "DXIL scalar cast")),
        };
        self.scalar(op, &[src], float)
    }
    pub(super) fn compare(&mut self, predicate: u64, mut pair: [Value; 2]) -> Result<Value> {
        let at = self.at;
        if pair[0].is_boolean() != pair[1].is_boolean() {
            return Err(invalid(at));
        }
        if pair[0].is_wide() {
            return self.compare64(predicate, pair[0], pair[1])?.predicate(at);
        }
        let float = pair[0].float(at)?;
        if float != pair[1].float(at)? {
            return Err(invalid(at));
        }
        // FCmp uses a four-bit mask of accepted outcomes (equal, greater,
        // less, unordered). Complementing a predicate flips all four bits.
        // Keep the common ordered cases on the single-instruction path.
        if float {
            match predicate {
                0 | 15 => return Ok(Value::Boolean(predicate == 15)),
                6..=9 => {
                    // Classify from the bits, before any float operation can
                    // quiet a NaN. UEQ adds the equal outcome to UNO.
                    let a = self.math(8, "isSpecialFloat.f32", &pair[..1])?;
                    let b = self.math(8, "isSpecialFloat.f32", &pair[1..])?;
                    let mut mask = self.scalar(60, &[a, b], false)?;
                    if matches!(predicate, 6 | 9) {
                        let equal = self.scalar(24, &pair, false)?;
                        mask = self.scalar(60, &[mask, equal], false)?;
                    }
                    if predicate < 8 {
                        mask = self.scalar(59, &[mask], false)?;
                    }
                    return mask.predicate(at);
                }
                10..=13 => {
                    let ordered = self.compare(15 - predicate, pair)?;
                    return self.scalar(59, &[ordered], false)?.predicate(at);
                }
                _ => {}
            }
        }
        let op = match (float, predicate) {
            (true, 1) => 24,
            (true, 2 | 4) => 49,
            (true, 3 | 5) => 29,
            (true, 14) => 57,
            (false, 32) => 32,
            (false, 33) => 39,
            (false, 34 | 36) => 79,
            (false, 35 | 37) => 80,
            (false, 38 | 40) => 34,
            (false, 39 | 41) => 33,
            _ => return Err(ShaderError::unsupported(at, "DXIL comparison predicate")),
        };
        if matches!(predicate, 2 | 5 | 34 | 37 | 38 | 41) {
            pair.swap(0, 1);
        }
        self.scalar(op, &pair, false)?.predicate(at)
    }
    pub(super) fn select(&mut self, args: [Value; 3]) -> Result<Value> {
        let at = self.at;
        if !args[0].is_boolean() {
            return Err(invalid(at));
        }
        if args[1..].iter().any(|v| v.is_boolean()) {
            let args = [args[0], args[1].mask(at)?, args[2].mask(at)?];
            return self.scalar(55, &args, false)?.predicate(at);
        }
        if args[1].is_wide() {
            return self.select64(args[0], args[1], args[2]);
        }
        let float = args[1].float(at)?;
        if args[2].float(at)? != float {
            return Err(invalid(at));
        }
        self.scalar(55, &args, float)
    }
}

#[cfg(test)]
mod tests {
    use crate::shaders::dxbc::{
        container::Parts,
        dxil::{decode, lower},
    };

    #[test]
    fn all_float_predicates_feed_the_integer_result_of_classify() {
        let parts = Parts::parse(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/support/dxil/classify.cs.dxil"
        )))
        .unwrap();
        let chunk = parts.program.unwrap().0;
        let (stage, mut records) = decode(chunk).unwrap();
        let cmp = records
            .iter()
            .position(|r| r.block == 12 && r.code == 28 && r.args[2] == 1)
            .unwrap();
        for predicate in 0..=16 {
            records[cmp].args[2] = predicate;
            let result = lower::program(&parts, stage, &records, chunk.offset);
            assert_eq!(
                result.is_ok(),
                predicate < 16,
                "predicate {predicate}: {:?}",
                result.err()
            );
        }
    }
}
