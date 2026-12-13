use super::{Body, Result, Value, invalid};

impl Body {
    pub(super) fn sample(
        &mut self,
        op: u32,
        name: &str,
        args: &[Value],
        reads_status: bool,
    ) -> Result<Value> {
        use Value::{Constant, Handle, Undef};
        let at = self.at;
        let [
            Handle { class: 0, index },
            Handle {
                class: 3,
                index: sampler,
            },
            x,
            y,
            z,
            w,
            ox,
            oy,
            oz,
            ref tail @ ..,
        ] = *args
        else {
            return Err(invalid(at));
        };
        let dim = self.texture(0, index)?;
        let coords = self.texture_coords(dim, &[x, y, z, w], true)?;
        // Clamped operations use the feedback variant even if the caller
        // discards residency. SampleLevel and SampleCmpLevelZero have no clamp.
        let (base, feedback, extra, clamp) = match (op, name, tail) {
            (60, "sample.f32", &[clamp]) => (69, 230, None, clamp),
            (61, "sampleBias.f32", &[bias, clamp]) => (74, 231, Some(bias), clamp),
            (62, "sampleLevel.f32", &[lod]) => (72, 228, Some(lod), Undef),
            (63, "sampleGrad.f32", &[_, _, _, _, _, _, clamp]) => (73, 232, None, clamp),
            (64, "sampleCmp.f32", &[reference, clamp]) => (70, 233, Some(reference), clamp),
            (65, "sampleCmpLevelZero.f32", &[reference]) => (71, 229, Some(reference), Undef),
            _ => return Err(invalid(at)),
        };
        let dst = self.temp()?;
        let mut operands = vec![0x0010_00f2, dst];
        let status = self.feedback(&mut operands, reads_status || !matches!(clamp, Undef))?;
        operands.extend(coords);
        index.emit(
            &mut operands,
            if matches!(op, 64 | 65) {
                0x0020_7006
            } else {
                0x0020_7e46
            },
        );
        sampler.emit(&mut operands, 0x0020_6000);
        if op == 63 {
            for gradient in tail[..6].chunks_exact(3) {
                operands.extend(self.coordinate_operand(dim.gradient_mask(), gradient, true)?);
            }
        }
        let clamp = (status.is_some() && feedback >= 230).then_some(match clamp {
            Undef => Constant(0, true),
            _ => clamp,
        });
        for arg in extra.into_iter().chain(clamp) {
            if !arg.float(at)? {
                return Err(invalid(at));
            }
            arg.source(&mut operands, at)?;
        }
        let opcode = if status.is_some() { feedback } else { base };
        self.texture_instruction(opcode, &operands, &[], Some(dim), [ox, oy, oz])?;
        Ok(Value::Vector {
            status,
            index: dst,
            mask: 15,
            float: true,
        })
    }

    pub(super) fn gather(
        &mut self,
        op: u32,
        name: &str,
        args: &[Value],
        reads_status: bool,
    ) -> Result<Value> {
        use Value::{Constant, Handle, Undef};
        let at = self.at;
        let [
            Handle { class: 0, index },
            Handle {
                class: 3,
                index: sampler,
            },
            x,
            y,
            z,
            w,
            ox,
            oy,
            Constant(channel @ 0..=3, false),
            ref tail @ ..,
        ] = *args
        else {
            return Err(invalid(at));
        };
        let comparison = match (op, name, tail) {
            (73, "textureGather.f32" | "textureGather.i32", []) => false,
            (74, "textureGatherCmp.f32", &[reference])
                if channel == 0 && reference.float(at)? =>
            {
                true
            }
            _ => return Err(invalid(at)),
        };
        let dim = self.texture(0, index)?;
        let coords = self.texture_coords(dim, &[x, y, z, w], true)?;
        let dst = self.temp()?;
        let mut operands = vec![0x0010_00f2, dst];
        let status = self.feedback(&mut operands, reads_status)?;
        operands.extend(coords);
        // Programmable gather offsets are six-bit values, distinct from
        // the signed four-bit immediate offsets of sample instructions.
        let offset = !matches!(
            (ox, oy),
            (Undef, Undef) | (Constant(0, false), Constant(0, false))
        );
        if offset {
            operands.extend([0x0010_0046, self.vector(&[ox, oy], false)?]);
        }
        index.emit(&mut operands, 0x0020_7e46);
        sampler.emit(&mut operands, 0x0020_600a | channel << 4);
        let opcode = match (offset, comparison, reads_status) {
            (false, false, false) => 109,
            (false, true, false) => 126,
            (true, false, false) => 127,
            (true, true, false) => 128,
            (false, false, true) => 219,
            (false, true, true) => 220,
            (true, false, true) => 221,
            (true, true, true) => 222,
        };
        self.instruction(opcode, &operands, tail)?;
        Ok(Value::Vector {
            status,
            index: dst,
            mask: 15,
            float: name.ends_with("f32"),
        })
    }

    pub(super) fn lod(&mut self, args: &[Value]) -> Result<Value> {
        use Value::{Boolean, Handle};
        let [
            Handle { class: 0, index },
            Handle {
                class: 3,
                index: sampler,
            },
            x,
            y,
            z,
            Boolean(clamped),
        ] = *args
        else {
            return Err(invalid(self.at));
        };
        let dim = self.texture(0, index)?;
        let coords = self.coordinate_operand(dim.gradient_mask(), &[x, y, z], true)?;
        let dst = self.temp()?;
        self.emit(108, &[], |words| {
            words.extend([0x0010_0012, dst]);
            words.extend(coords);
            // lod returns clamped detail in x and unbounded detail in y.
            index.emit(words, if clamped { 0x0020_7006 } else { 0x0020_7556 });
            sampler.emit(words, 0x0020_6000);
        })?;
        Ok(Self::result(dst, true))
    }
}
