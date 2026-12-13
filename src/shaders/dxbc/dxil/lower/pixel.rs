use super::{Body, Result, Value, invalid};

impl Body {
    pub(super) fn pixel(&mut self, op: u32, name: &str, args: &[Value]) -> Result<Value> {
        let at = self.at;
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
