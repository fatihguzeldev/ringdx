//! DXIL exposes both row-addressed legacy and byte-addressed linear loads.
//! Keep descriptor indexing and register spaces identical on both paths.
use super::{Body, HandleIndex, Result, Value, invalid};

fn uint(x: u32) -> Value {
    Value::Constant(x, false)
}

impl Body {
    pub(super) fn constant_row(&mut self, index: HandleIndex, row: Value) -> Result<u32> {
        let at = self.at;
        let dst = self.temp()?;
        let relative = if matches!(row, Value::Constant(_, false)) {
            None
        } else if row.is_boolean() {
            return Err(invalid(at));
        } else {
            Some(self.register(row)?)
        };
        self.packet(54, |out| {
            out.extend([0x0010_00f2, dst]);
            // Linked mesh operands omit the declaration ID, shifting the
            // index mode of the final (constant row) dimension down one.
            let shift = if matches!(index, HandleIndex::Linked { .. }) {
                25
            } else {
                28
            };
            let mode = if relative.is_some() { 2 << shift } else { 0 };
            index.emit(out, 0x0030_8e46 | mode);
            if let Some(temp) = relative {
                out.extend([0x0010_000a, temp]);
            } else {
                out.push(row.number(at)?);
            }
            Ok(())
        })?;
        Ok(dst)
    }

    fn constant_word(&mut self, index: HandleIndex, address: Value) -> Result<Value> {
        let lane = |index, lane| Value::Scalar {
            file: 0,
            index,
            lane,
            float: false,
        };
        if let Value::Constant(byte, false) = address {
            if byte >= 65536 {
                return Ok(uint(0));
            }
            return Ok(lane(
                self.constant_row(index, uint(byte >> 4))?,
                (byte >> 2) & 3,
            ));
        }
        let row = self.binary(8, [address, uint(4)])?;
        let dst = self.constant_row(index, row)?;
        let component = self.scalar(138, &[uint(2), uint(2), address], false)?;
        let mut word = lane(dst, 0);
        for i in 1..4 {
            let selected = self.compare(32, [component, uint(i)])?;
            word = self.select([selected, lane(dst, i), word])?;
        }
        Ok(word)
    }

    fn next_word(&mut self, address: Value) -> Result<Value> {
        if let Value::Constant(byte, false) = address {
            return Ok(uint(byte.saturating_add(4)));
        }
        // An out-of-range address must never wrap back into row zero.
        let next = self.binary(0, [address, uint(4)])?;
        self.scalar(83, &[address, next], false)
    }

    pub(super) fn constant_load(
        &mut self,
        index: HandleIndex,
        address: Value,
        alignment: u32,
        name: &str,
    ) -> Result<Value> {
        if !alignment.is_power_of_two()
            || address.float(self.at)?
            || address.is_short()
            || address.is_boolean()
        {
            return Err(invalid(self.at));
        }
        let count = if name.ends_with(".i64") { 2 } else { 1 };
        let mut words = [Value::Undef; 3];
        let mut byte = address;
        words[0] = self.constant_word(index, byte)?;
        for word in &mut words[1..count + usize::from(alignment < 4)] {
            byte = self.next_word(byte)?;
            *word = self.constant_word(index, byte)?;
        }
        if alignment < 4 {
            // Assemble little-endian words from adjacent lanes, including
            // byte windows that cross a 16-byte constant register boundary.
            let skip = self.binary(10, [address, uint(3)])?;
            let bits = self.binary(7, [skip, uint(3)])?;
            let opposite = self.binary(1, [uint(32), bits])?;
            let aligned = self.compare(32, [skip, uint(0)])?;
            for i in 0..count {
                let lo = self.binary(8, [words[i], bits])?;
                let hi = self.binary(7, [words[i + 1], opposite])?;
                let hi = self.select([aligned, uint(0), hi])?;
                words[i] = self.binary(11, [lo, hi])?;
            }
        }
        if count == 2 {
            self.wide([words[0], words[1]])
        } else if name.ends_with(".f32") {
            self.scalar(54, &words[..1], true)
        } else {
            Ok(words[0])
        }
    }
}
