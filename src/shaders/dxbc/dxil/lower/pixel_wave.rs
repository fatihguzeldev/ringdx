use super::{Body, Result, Value, invalid};
use crate::shaders::dxbc::wave::Wave;

impl Body {
    pub(super) fn pixel_quad(&mut self, op: u32, name: &str, args: &[Value]) -> Result<Value> {
        let at = self.at;
        let [value, lane] = args else {
            return Err(invalid(at));
        };
        let float = value.float(at)?;
        if float != name.ends_with("f32") || lane.float(at)? {
            return Err(invalid(at));
        }
        let (token, count) = match (op, name) {
            (122, "quadReadLaneAt.i32" | "quadReadLaneAt.f32") => (0x704, 2),
            (123, "quadOp.i32" | "quadOp.f32") => {
                let direction = lane.number(at)?;
                if direction > 2 {
                    return Err(invalid(at));
                }
                (0x705 + direction, 1)
            }
            _ => return Err(invalid(at)),
        };
        let index = self.temp()?;
        self.instruction(token, &[0x0010_0012, index], &args[..count])?;
        Ok(Self::result(index, float))
    }

    pub(super) fn pixel_wave(&mut self, op: u32, name: &str, args: &[Value]) -> Result<Value> {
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
        let index = self.temp()?;
        let mask = if wave == Ballot { 15 } else { 1 };
        let count = if wave == Read { 2 } else { args.len().min(1) };
        self.instruction(
            wave.token(),
            &[0x0010_0002 | mask << 4, index],
            &args[..count],
        )?;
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
