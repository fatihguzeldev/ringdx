//! Function-local arrays use indexable registers. Unlike TGSM each invocation
//! owns its elements and indices count scalar elements, not bytes.
use super::super::values::Address;
use super::{Body, Record, Result, Value, Values, invalid};

pub(super) struct Array {
    ty: u64,
    pub len: u32,
    element: u64,
    pub components: u32,
    float: bool,
    short: bool,
}

impl Body {
    pub(super) fn allocate_local(&mut self, r: &Record, values: &Values) -> Result<Value> {
        let bad = || invalid(r.offset);
        // LLVM ALLOCA encodes an absolute element-count ID, unlike the
        // relative operands of subsequent load, store and GEP instructions.
        let &[ty, count_ty, count, flags @ 64..=68] = r.args.as_slice() else {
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
        let wide = values.is_i64(element);
        if flags == 68 && !wide {
            return Err(bad());
        }
        let components = if wide { 2 } else { 1 };
        let float = !wide && values.scalar_float(element, r.offset)?;
        let bank = self.locals.len() as u32;
        self.locals.push(Array {
            ty,
            len,
            element,
            components,
            short: values.is_i16(element),
            float,
        });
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
        let address = self.array_address(index, array.len)?;
        Ok(Value::Local { bank, address })
    }

    pub(super) fn array_address(&mut self, index: Value, len: u32) -> Result<Address> {
        Ok(match index {
            Value::Constant(i, false) if i < len => Address::Fixed(i),
            Value::Scalar { float: false, .. } => Address::Temp(self.register(index)?),
            _ => return Err(invalid(self.at)),
        })
    }

    pub(super) fn local_access(
        &mut self,
        r: &Record,
        bank: u32,
        address: Address,
        get: impl Fn(u64) -> Result<Value>,
    ) -> Result<Option<Value>> {
        let at = r.offset;
        let Array {
            element,
            components,
            short,
            float,
            ..
        } = self.locals[bank as usize];
        let wide = components == 2;
        let alignment = if wide { 4 } else { 3 };
        let operand = |out: &mut Vec<u32>, token| {
            match address {
                Address::Fixed(i) => out.extend([token, bank, i]),
                Address::Temp(id) => out.extend([token | 0x0400_0000, bank, 0x0010_000a, id]),
                Address::Array => return Err(invalid(at)),
            }
            Ok(())
        };
        match (r.code, r.args.as_slice()) {
            (20, &[_, ty, align, 0]) if ty == element && align <= alignment => {
                let mut load = |token| -> Result<u32> {
                    let dst = self.temp()?;
                    self.packet(54, |out| {
                        out.extend([0x0010_0012, dst]);
                        operand(out, token)
                    })?;
                    Ok(dst)
                };
                let lo = load(0x0020_300a)?;
                Ok(Some(if wide {
                    Value::Wide {
                        lo,
                        hi: load(0x0020_301a)?,
                    }
                } else if short {
                    Value::ShortReg(lo)
                } else {
                    Self::result(lo, float)
                }))
            }
            (44, &[_, src, align, 0]) if align <= alignment => {
                let src = get(src)?;
                let mut store = |token, value: Value| {
                    self.packet(54, |out| {
                        operand(out, token)?;
                        value.source(out, at)
                    })
                };
                if wide {
                    let [lo, hi] = src.halves(at)?;
                    store(0x0020_3012, lo)?;
                    store(0x0020_3022, hi)?;
                } else {
                    if src.float(at)? != float || src.is_boolean() || src.is_short() != short {
                        return Err(invalid(at));
                    }
                    store(0x0020_3012, src)?;
                }
                Ok(None)
            }
            _ => Err(invalid(at)),
        }
    }
}
