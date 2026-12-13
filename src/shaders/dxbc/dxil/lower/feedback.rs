use super::{Body, Result, Value, invalid};

impl Body {
    pub(super) fn write_feedback(&mut self, op: u32, name: &str, args: &[Value]) -> Result<()> {
        use Value::{Feedback, Handle, Undef};
        let at = self.at;
        let [
            Feedback { index, map },
            Handle {
                class: 0,
                index: texture,
            },
            Handle {
                class: 3,
                index: sampler,
            },
            u,
            v,
            layer,
            Undef,
            ref tail @ ..,
        ] = *args
        else {
            return Err(invalid(at));
        };
        if self.sig.typed_buffers.contains_key(&(0, texture.id()))
            || self.sig.texture_arrays.contains(&texture.id()) != map.array
            || matches!(layer, Undef) == map.array
        {
            return Err(invalid(at));
        }
        let coords = if map.array {
            [0x0010_0246, self.vector(&[u, v, layer], true)?]
        } else {
            [0x0010_0046, self.vector(&[u, v], true)?]
        };
        let mut operands = Vec::with_capacity(18);
        index.emit(&mut operands, 0x0021_e0f2);
        texture.emit(&mut operands, 0x0020_7e46);
        sampler.emit(&mut operands, 0x0020_6000);
        operands.extend(coords);
        let (level, clamp) = match (op, name, tail) {
            (174, "writeSamplerFeedback", &[clamp]) => (None, clamp),
            (175, "writeSamplerFeedbackBias", &[bias, clamp]) => (Some(bias), clamp),
            (176, "writeSamplerFeedbackLevel", &[lod]) => (Some(lod), Undef),
            (177, "writeSamplerFeedbackGrad", &[x, y, Undef, z, w, Undef, clamp]) => {
                operands.extend([
                    0x0010_0046,
                    self.vector(&[x, y], true)?,
                    0x0010_0046,
                    self.vector(&[z, w], true)?,
                ]);
                (None, clamp)
            }
            _ => return Err(invalid(at)),
        };
        let has_clamp = !matches!(clamp, Undef);
        for value in level.into_iter().chain(has_clamp.then_some(clamp)) {
            if !value.float(at)? {
                return Err(invalid(at));
            }
            value.source(&mut operands, at)?;
        }
        // Private linked opcodes retain the descriptor operands for stage remapping.
        let opcode =
            (0x700 + op - 174) | u32::from(map.region_used) << 11 | u32::from(has_clamp) << 12;
        self.instruction(opcode, &operands, &[])
    }
}
