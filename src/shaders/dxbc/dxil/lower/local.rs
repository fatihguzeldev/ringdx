//! Function-local arrays use indexable registers. Unlike TGSM each invocation
//! owns its elements and indices count scalar elements, not bytes.
use super::super::values::Address;
use super::{Body, Record, Result, Value, Values, invalid};

pub(super) struct Array {
    ty: u64,
    pub len: u32,
    float: bool,
}

impl Body {
    pub(super) fn allocate_local(&mut self, r: &Record, values: &Values) -> Result<Value> {
        let bad = || invalid(r.offset);
        // LLVM ALLOCA encodes an absolute element-count ID, unlike the
        // relative operands of subsequent load, store and GEP instructions.
        let &[ty, count_ty, count, 64..=67] = r.args.as_slice() else {
            return Err(bad());
        };
        if values.scalar_float(count_ty, r.offset)?
            || !matches!(
                values
                    .values
                    .get(usize::try_from(count).map_err(|_| bad())?),
                Some(Value::Constant(1, false))
            )
        {
            return Err(bad());
        }
        let (element, len) = values.array_layout(ty, r.offset)?;
        let float = values.scalar_float(element, r.offset)?;
        let bank = self.locals.len() as u32;
        self.locals.push(Array { ty, len, float });
        Ok(Value::Local {
            bank,
            address: Address::Array,
        })
    }

    pub(super) fn local_element(&mut self, bank: u32, ty: u64, index: Value) -> Result<Value> {
        let array = &self.locals[bank as usize];
        if ty != array.ty {
            return Err(invalid(self.at));
        }
        let address = match index {
            Value::Constant(i, false) if i < array.len => Address::Fixed(i),
            Value::Scalar { float: false, .. } => Address::Temp(self.register(index)?),
            _ => return Err(invalid(self.at)),
        };
        Ok(Value::Local { bank, address })
    }

    pub(super) fn local_access(
        &mut self,
        r: &Record,
        bank: u32,
        address: Address,
        values: &Values,
        get: impl Fn(u64) -> Result<Value>,
    ) -> Result<Option<Value>> {
        let at = r.offset;
        let float = self.locals[bank as usize].float;
        let operand = |out: &mut Vec<u32>, token| {
            match address {
                Address::Fixed(i) => out.extend([token, bank, i]),
                Address::Temp(id) => out.extend([token | 0x0400_0000, bank, 0x0010_000a, id]),
                Address::Array => return Err(invalid(at)),
            }
            Ok(())
        };
        match (r.code, r.args.as_slice()) {
            (20, &[_, ty, 0..=3, 0]) if values.scalar_float(ty, at)? == float => {
                let dst = self.temp()?;
                self.packet(54, |out| {
                    out.extend([0x0010_0012, dst]);
                    operand(out, 0x0020_300a)
                })?;
                Ok(Some(Self::result(dst, float)))
            }
            (44, &[_, src, 0..=3, 0]) => {
                let src = get(src)?;
                if src.float(at)? != float || src.is_boolean() {
                    return Err(invalid(at));
                }
                self.packet(54, |out| {
                    operand(out, 0x0020_3012)?;
                    src.source(out, at)
                })?;
                Ok(None)
            }
            _ => Err(invalid(at)),
        }
    }
}
