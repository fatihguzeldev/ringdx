//! DXIL buffer reads return a tuple. Only the extracted lanes are reads:
//! widening a scalar load can cross a structure, page or resource boundary.
use super::{Body, Result, Value, invalid};

impl Body {
    pub(super) fn buffer_data(
        &mut self,
        words: &mut Vec<u32>,
        lanes: &[Value; 4],
        mask: u32,
        float: bool,
    ) -> Result<()> {
        let n = match mask {
            1 => 1,
            3 => 2,
            7 => 3,
            15 => 4,
            _ => return Err(invalid(self.at)),
        };
        if lanes[n..].iter().any(|v| !matches!(v, Value::Undef)) {
            return Err(invalid(self.at));
        }
        if n == 1 {
            if lanes[0].float(self.at)? != float {
                return Err(invalid(self.at));
            }
            return lanes[0].source(words, self.at);
        }
        let index = self.vector(&lanes[..n], float)?;
        words.extend([0x0010_0e46, index]);
        Ok(())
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
