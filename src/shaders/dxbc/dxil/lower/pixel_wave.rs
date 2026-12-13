use super::{Body, Result, Value, invalid};
use crate::shaders::dxbc::wave::Wave;

impl Body {
    // Branch lowering executes the collective outside its original arm.
    // Keep participation as a final scalar operand on the linked token.
    fn collective(&mut self, wave: Wave, args: &[Value], active: Option<Value>) -> Result<u32> {
        let index = self.temp()?;
        let mask = match wave {
            Wave::Ballot => 15,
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
            _ => Self::result(index, name.ends_with("f32")),
        })
    }
}
