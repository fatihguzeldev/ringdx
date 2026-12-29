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
        if let (20, &[_, ty, 0..=4, 0]) = (r.code, r.args.as_slice()) {
            match get(first)? {
                Value::LibraryGlobal {
                    id,
                    ty: declared,
                    count: None,
                } if ty == declared => {
                    return Ok(Some(Value::LibraryResource(id, Address::Fixed(0))));
                }
                Value::LibraryElement {
                    id,
                    ty: declared,
                    address,
                } if ty == declared => return Ok(Some(Value::LibraryResource(id, address))),
                _ => {}
            }
        }
        if r.code == 43 {
            let &[0 | 1, ty, base, zero, i] = r.args.as_slice() else {
                return Err(bad());
            };
            if let Value::LibraryGlobal {
                id,
                ty: declared,
                count: Some(len),
            } = get(base)?
            {
                if ty != declared || !matches!(get(zero)?, Value::Constant(0, false)) {
                    return Err(bad());
                }
                let (element, _) = values.array_layout(ty, at)?;
                let address = self.array_address(get(i)?, len)?;
                return Ok(Some(Value::LibraryElement {
                    id,
                    ty: element,
                    address,
                }));
            }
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
                element,
            } = get(base)?
            else {
                return Err(bad());
            };
            let (declared, words) = values.shared[slot as usize - 1];
            if declared != ty || !matches!(get(zero)?, Value::Constant(0, false)) {
                return Err(bad());
            }
            let (len, shift) = if values.is_i64(element) {
                (words / 2, 3)
            } else {
                (words, 2)
            };
            let address = match get(i)? {
                Value::Constant(n, false) if n < len => Address::Fixed(n << shift),
                v @ Value::Scalar { float: false, .. } => {
                    let byte = self.scalar(41, &[v, Value::Constant(shift, false)], false)?;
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
                element,
            }));
        }
        if let Value::Literal { id, address } = get(first)? {
            let (20, &[_, element, align @ 0..=4, 0]) = (r.code, r.args.as_slice()) else {
                return Err(bad());
            };
            let table = values.literals.table(id);
            if values.array_layout(table.ty, at)?.0 != element || (align == 4 && !table.wide) {
                return Err(bad());
            }
            let mut load = |word: usize| -> Result<u32> {
                let dst = self.temp()?;
                let column = table.columns[word];
                let op = 0x0010_900a | column.lane << 4;
                self.packet(54, |out| {
                    out.extend([0x0010_0012, dst]);
                    match address {
                        Address::Fixed(i) => out.extend([op, column.base + i]),
                        Address::Temp(index) => {
                            out.extend([op | 0x00c0_0000, column.base, 0x0010_000a, index])
                        }
                        Address::Array => return Err(bad()),
                    }
                    Ok(())
                })?;
                Ok(dst)
            };
            let lo = load(0)?;
            return Ok(Some(if table.wide {
                Value::Wide { lo, hi: load(1)? }
            } else if values.is_i16(element) {
                Value::ShortReg(lo)
            } else {
                Self::result(lo, values.scalar_float(element, at)?)
            }));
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
            element,
        } = get(first)?
        else {
            return Err(bad());
        };
        let byte = match address {
            Address::Array => return Err(bad()),
            Address::Fixed(n) => Value::Constant(n, false),
            Address::Temp(n) => Self::result(n, false),
        };
        if values.is_i64(element) {
            // Plain i64 accesses use adjacent words. A pair of word operations
            // cannot implement an atomic update, so reject atomic records here.
            let high = self.binary(0, [byte, Value::Constant(4, false)])?;
            return match (r.code, r.args.as_slice()) {
                (20, &[_, ty, 0..=4, 0]) if ty == element => {
                    let lo = self.shared_load(slot, byte, false)?;
                    let hi = self.shared_load(slot, high, false)?;
                    self.wide([lo, hi]).map(Some)
                }
                (44, &[_, src, 0..=4, 0]) => {
                    let [lo, hi] = get(src)?.halves(at)?;
                    self.instruction(166, &[0x0011_f012, slot], &[byte, lo])?;
                    self.instruction(166, &[0x0011_f012, slot], &[high, hi])?;
                    Ok(None)
                }
                _ => Err(bad()),
            };
        }
        let float = values.scalar_float(element, at)?;
        match (r.code, r.args.as_slice()) {
            (20, &[_, ty, 0..=3, 0]) if ty == element => {
                let word = self.shared_load(slot, byte, float)?;
                Ok(Some(if values.is_i16(element) {
                    self.narrow(word)?
                } else {
                    word
                }))
            }
            (44, &[_, src, 0..=3, 0]) => {
                let value = get(src)?;
                if value.float(at)? != float
                    || value.is_boolean()
                    || value.is_short() != values.is_i16(element)
                {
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

#[cfg(test)]
mod tests {
    use crate::shaders::dxbc::{
        ComputeShader,
        container::Parts,
        dxil::{decode, lower},
        registers,
    };

    const SHARED64: &[u8] = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/support/dxil/shared64.cs.dxil"
    ));

    #[test]
    fn group_shared_i64_array_and_scalar_reserve_two_words_per_element() {
        let (tokens, _) = registers(SHARED64).unwrap();
        let shader = ComputeShader::parse(&tokens).unwrap();
        assert_eq!(shader.workgroup_storage_bytes(), 9 * 8);
        validate(&shader);
    }

    #[test]
    fn constant_i64_tables_support_signed_and_unsigned_comparisons() {
        let (tokens, _) = registers(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/support/dxil/lookup64.cs.dxil"
        )))
        .unwrap();
        let shader = ComputeShader::parse(&tokens).unwrap();
        assert_eq!(shader.workgroup_storage_bytes(), 0);
        validate(&shader);
    }

    fn validate(shader: &ComputeShader) {
        let module = naga::front::wgsl::parse_str(shader.source()).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap();
    }

    #[test]
    fn group_shared_i64_rejects_narrow_load_and_overaligned_store() {
        let parts = Parts::parse(SHARED64).unwrap();
        let chunk = parts.program.unwrap().0;
        for code in [20, 44] {
            let (stage, mut records) = decode(chunk).unwrap();
            let i32_ty = records
                .iter()
                .filter(|r| r.block == 17 && r.code != 1 && r.code != 19)
                .position(|r| r.code == 7 && r.args == [32])
                .unwrap();
            let op = records
                .iter_mut()
                .find(|r| r.block == 12 && r.code == code)
                .unwrap();
            if code == 20 {
                op.args[1] = i32_ty as u64;
            } else {
                op.args[2] = 5;
            }
            assert!(lower::program(&parts, stage, &records, chunk.offset).is_err());
        }
    }
}
