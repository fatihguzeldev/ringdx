//! DXIL buffer reads return a tuple. Only the extracted lanes are reads:
//! widening a scalar load can cross a structure, page or resource boundary.
use super::{Body, Result, Value, invalid};

impl Body {
    pub(super) fn buffer_store(
        &mut self,
        index: super::HandleIndex,
        [address, byte]: [Value; 2],
        lanes: [Value; 4],
        mask: u32,
        float: bool,
    ) -> Result<()> {
        let at = self.at;
        let n = match mask {
            1 => 1,
            3 => 2,
            7 => 3,
            15 => 4,
            _ => return Err(invalid(at)),
        };
        if address.float(at)? || lanes[n..].iter().any(|v| !matches!(v, Value::Undef)) {
            return Err(invalid(at));
        }
        for v in &lanes[..n] {
            if v.float(at)? != float {
                return Err(invalid(at));
            }
        }
        let op = match (byte, self.sig.typed_buffers.get(&(1, index.id()))) {
            (Value::Undef, Some(&component)) if n == 4 && component == float => 164,
            (Value::Undef, None) => 166,
            (_, None) if !byte.float(at)? => 168,
            _ => return Err(invalid(at)),
        };
        // A store from one load can swizzle its original register directly.
        let vector = match n {
            1 => None,
            _ => Some(match swizzle(&lanes[..n]) {
                Some(src) => src,
                None => [0x0010_0e46, self.vector(&lanes[..n], float)?],
            }),
        };
        self.packet(op, |words| {
            index.emit(words, 0x0021_e002 | mask << 4);
            address.source(words, at)?;
            if op == 168 {
                byte.source(words, at)?;
            }
            if let Some(src) = vector {
                words.extend(src);
            } else {
                lanes[0].source(words, at)?;
            }
            Ok(())
        })
    }

    // Patching after the control-flow pass also sees extractions made in a
    // successor block. Every register is SSA here, before the SM5.1 linker.
    pub(super) fn finish_loads(&mut self) -> Result<()> {
        if self.buffer_masks.is_empty() {
            return Ok(());
        }
        let mut code = self.code.as_mut_slice();
        while !code.is_empty() {
            let size = (code[0] >> 24) as usize;
            let (packet, rest) = code
                .split_at_mut_checked(size)
                .filter(|(p, _)| !p.is_empty())
                .ok_or_else(|| invalid(self.at))?;
            if matches!(packet[0] & 0x7ff, 165 | 167 | 226 | 227) {
                let dst = *packet.get(2).ok_or_else(|| invalid(self.at))? as usize;
                let mask = *self.buffer_masks.get(dst).ok_or_else(|| invalid(self.at))?;
                packet[1] = 0x0010_0002 | (u32::from(mask.max(1)) << 4);
            }
            code = rest;
        }
        Ok(())
    }
}

fn swizzle(values: &[Value]) -> Option<[u32; 2]> {
    let Value::Scalar { file: 0, index, .. } = values[0] else {
        return None;
    };
    let mut src = 0x0010_0006;
    for (i, &v) in values.iter().enumerate() {
        let Value::Scalar {
            file: 0,
            index: other,
            lane,
            ..
        } = v
        else {
            return None;
        };
        if index != other {
            return None;
        }
        src |= lane << (4 + 2 * i);
    }
    Some([src, index])
}
