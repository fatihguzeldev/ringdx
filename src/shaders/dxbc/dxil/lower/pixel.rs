use super::{Body, Result, Value, invalid};

impl Body {
    pub(super) fn pixel(&mut self, op: u32, name: &str, args: &[Value]) -> Result<Value> {
        let at = self.at;
        match (op, name, args) {
            (76, "renderTargetGetSamplePosition", &[sample]) if !sample.float(at)? => {
                let index = self.temp()?;
                self.instruction(110, &[0x0010_0032, index, 0x0000_ee46], args)?;
                return Ok(Value::Vector {
                    index,
                    status: None,
                    mask: 3,
                    float: true,
                });
            }
            (77, "renderTargetGetSampleCount", []) => {
                let index = self.temp()?;
                self.instruction(111 | 0x800, &[0x0010_0012, index, 0x0000_e006], &[])?;
                return Ok(Self::result(index, false));
            }
            (90, "sampleIndex.i32", []) => {
                let (_, index) = self.sig.sample_index.ok_or_else(|| invalid(at))?;
                return Ok(Value::Scalar {
                    file: 1,
                    index,
                    lane: 0,
                    float: false,
                });
            }
            (91, "coverage.i32", []) | (92, "innerCoverage.i32", []) => {
                let operand = if op == 91 { 0x0002_3001 } else { 0x0002_a001 };
                if self
                    .coverage
                    .replace(operand)
                    .is_some_and(|prior| prior != operand)
                {
                    return Err(invalid(at));
                }
                let index = self.temp()?;
                self.instruction(54, &[0x0010_0012, index, operand], &[])?;
                return Ok(Self::result(index, false));
            }
            _ => {}
        }
        if let (83..=86, "unary.f32", &[value]) = (op, name, args)
            && value.float(at)?
        {
            // DXIL orders by precision, DXBC orders by axis.
            return self.scalar([122, 124, 123, 125][(op - 83) as usize], args, true);
        }
        let &[id, row, col, ref tail @ ..] = args else {
            return Err(invalid(at));
        };
        let (index, lane, float) = self.sig.input.location(id, row, col, at)?;
        if !float {
            return Err(invalid(at));
        }
        let input = Value::Scalar {
            file: 1,
            index,
            lane,
            float,
        };
        match (op, name, tail) {
            (89, "evalCentroid.f32", []) => self.scalar(205, &[input], true),
            (88, "evalSampleIndex.f32", &[sample]) if !sample.float(at)? => {
                self.scalar(204, &[input, sample], true)
            }
            (87, "evalSnapped.f32", [_, _]) => {
                let offsets = self.vector(tail, false)?;
                let dst = self.temp()?;
                self.packet(203, |code| {
                    code.extend([0x0010_0012, dst]);
                    input.source(code, at)?;
                    code.extend([0x0010_0046, offsets]);
                    Ok(())
                })?;
                Ok(Self::result(dst, true))
            }
            _ => Err(invalid(at)),
        }
    }
}
