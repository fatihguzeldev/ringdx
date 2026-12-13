//! Preserve the declared address space and element type up to the memory
//! operation. Each global gets a separate raw TGSM range in the common IR.
use super::super::values::Address;
use super::{Body, Record, Result, Value, Values, invalid};

impl Body {
    pub(super) fn shared_op(
        &mut self,
        r: &Record,
        values: &Values,
        get: impl Fn(u64) -> Result<Value>,
    ) -> Result<Option<Value>> {
        let at = r.offset;
        let bad = || invalid(at);
        let &[first, ..] = r.args.as_slice() else {
            return Err(bad());
        };
        if r.code == 43 {
            let &[0 | 1, ty, base, zero, i] = r.args.as_slice() else {
                return Err(bad());
            };
            if let Value::Literal {
                id,
                address: Address::Array,
            } = get(base)?
            {
                let table = values.literals.table(id);
                if table.ty != ty || !matches!(get(zero)?, Value::Constant(0, false)) {
                    return Err(bad());
                }
                let address = self.array_address(get(i)?, table.len)?;
                return Ok(Some(Value::Literal { id, address }));
            }
            if let Value::Local {
                bank,
                address: Address::Array,
            } = get(base)?
            {
                if !matches!(get(zero)?, Value::Constant(0, false)) {
                    return Err(bad());
                }
                return self.local_element(bank, ty, get(i)?).map(Some);
            }
            if let Value::Payload {
                ty: record,
                field: None,
            } = get(base)?
            {
                let field = get(i)?.number(at)?;
                if record != ty
                    || get(zero)?.number(at)? != 0
                    || field >= values.record_layout(ty, at)?.1
                {
                    return Err(bad());
                }
                return Ok(Some(Value::Payload {
                    ty,
                    field: Some(field),
                }));
            }
            let Value::Shared {
                slot,
                address: Address::Array,
                float,
            } = get(base)?
            else {
                return Err(bad());
            };
            let (declared, len) = values.shared[slot as usize - 1];
            if declared != ty || !matches!(get(zero)?, Value::Constant(0, false)) {
                return Err(bad());
            }
            let address = match get(i)? {
                Value::Constant(n, false) if n < len => Address::Fixed(n * 4),
                v @ Value::Scalar { float: false, .. } => {
                    let byte = self.scalar(41, &[v, Value::Constant(2, false)], false)?;
                    let Value::Scalar { index, .. } = byte else {
                        return Err(bad());
                    };
                    Address::Temp(index)
                }
                _ => return Err(bad()),
            };
            return Ok(Some(Value::Shared {
                slot,
                address,
                float,
            }));
        }
        if let Value::Literal { id, address } = get(first)? {
            let (20, &[_, element, 0..=3, 0]) = (r.code, r.args.as_slice()) else {
                return Err(bad());
            };
            let table = values.literals.table(id);
            if values.array_layout(table.ty, at)?.0 != element {
                return Err(bad());
            }
            let dst = self.temp()?;
            let op = 0x0010_900a | table.lane << 4;
            self.packet(54, |out| {
                out.extend([0x0010_0012, dst]);
                match address {
                    Address::Fixed(i) => out.extend([op, table.base + i]),
                    Address::Temp(index) => {
                        out.extend([op | 0x00c0_0000, table.base, 0x0010_000a, index])
                    }
                    Address::Array => return Err(bad()),
                }
                Ok(())
            })?;
            return Ok(Some(Self::result(dst, values.scalar_float(element, at)?)));
        }
        if let Value::Local { bank, address } = get(first)? {
            return self.local_access(r, bank, address, get);
        }
        if let Value::Payload {
            ty,
            field: Some(field),
        } = get(first)?
        {
            let (20, &[_, element, 0..=3, 0]) = (r.code, r.args.as_slice()) else {
                return Err(bad());
            };
            if element != values.record_layout(ty, at)?.0 {
                return Err(bad());
            }
            return self
                .payload_word(field, values.scalar_float(element, at)?)
                .map(Some);
        }
        let Value::Shared {
            slot,
            address,
            float,
        } = get(first)?
        else {
            return Err(bad());
        };
        let byte = match address {
            Address::Array => return Err(bad()),
            Address::Fixed(n) => Value::Constant(n, false),
            Address::Temp(n) => Self::result(n, false),
        };
        match (r.code, r.args.as_slice()) {
            (20, &[_, ty, 0..=3, 0]) if values.scalar_float(ty, at)? == float => {
                self.shared_load(slot, byte, float).map(Some)
            }
            (44, &[_, src, 0..=3, 0]) => {
                let value = get(src)?;
                if value.float(at)? != float || value.is_boolean() {
                    return Err(bad());
                }
                self.instruction(166, &[0x0011_f012, slot], &[byte, value])?;
                Ok(None)
            }
            // LLVM cmpxchg returns { old, success }. DXIL extracts the
            // original integer. Restrict the mask to this defined lane.
            (46, &[_, compare, value, 0, 6, 1, 6, 0]) if !float => {
                let data = [byte, get(compare)?, get(value)?];
                for v in &data[1..] {
                    if v.float(at)? || v.is_boolean() {
                        return Err(bad());
                    }
                }
                let index = self.temp()?;
                self.instruction(185, &[0x0010_0012, index, 0x0011_f000, slot], &data)?;
                Ok(Some(Value::Vector {
                    status: None,
                    index,
                    mask: 1,
                    float: false,
                }))
            }
            (38, &[_, src, kind, 0, 6, 1]) if !float => {
                let v = get(src)?;
                if v.float(at)? || v.is_boolean() {
                    return Err(bad());
                }
                let op = match kind {
                    0 => 184,
                    1 => 180,
                    3 => 181,
                    5 => 182,
                    6 => 183,
                    7 => 186,
                    8 => 187,
                    9 => 188,
                    10 => 189,
                    _ => return Err(bad()),
                };
                let dst = self.temp()?;
                self.instruction(op, &[0x0010_0012, dst, 0x0011_f000, slot], &[byte, v])?;
                Ok(Some(Self::result(dst, false)))
            }
            _ => Err(bad()),
        }
    }

    pub(super) fn shared_load(&mut self, slot: u32, byte: Value, float: bool) -> Result<Value> {
        self.raw_load(0x0011_f006, slot, byte, float)
    }

    pub(super) fn raw_load(
        &mut self,
        register: u32,
        slot: u32,
        byte: Value,
        float: bool,
    ) -> Result<Value> {
        let dst = self.temp()?;
        let at = self.at;
        self.packet(165, |w| {
            w.extend([0x0010_0012, dst]);
            byte.source(w, at)?;
            w.extend([register, slot]);
            Ok(())
        })?;
        self.buffer_masks.resize(dst as usize + 1, 0);
        Ok(Self::result(dst, float))
    }
}
