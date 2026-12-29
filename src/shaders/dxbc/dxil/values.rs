use super::{Result, ShaderError, bitcode::Record, metadata::string};
use std::collections::{BTreeMap, BTreeSet};
mod literals;

#[derive(Clone, Copy, Debug)]
pub(super) enum Address {
    Array,
    Fixed(u32),
    Temp(u32),
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Value {
    Literal {
        id: usize,
        address: Address,
    },
    Local {
        bank: u32,
        address: Address,
    },
    Shared {
        slot: u32,
        address: Address,
        element: u64,
    },
    LibraryGlobal {
        id: usize,
        ty: u64,
        count: Option<u32>,
    },
    LibraryElement {
        id: usize,
        ty: u64,
        address: Address,
    },
    LibraryResource(usize, Address),
    Function {
        id: usize,
        ty: u64,
        body: Option<u32>,
    },
    Constant(u32, bool),
    // Comparisons produce DXBC masks (all bits set for true). Preserve
    // their LLVM i1 type until a cast chooses zero or sign extension.
    Predicate(u32),
    Boolean(bool),
    // Minimum-precision integers occupy a word. Only the low half is
    // significant until a consumer chooses signed or unsigned extension.
    Short(u16),
    ShortReg(u32),
    Int64(u64),
    // One 16-byte constant register, exposed by DXIL as two i64 fields.
    ConstantPair64(u32),
    IntegerPair {
        registers: [u32; 2],
        carry: bool,
    },
    Wide {
        lo: u32,
        hi: u32,
    },
    Undef,
    Other,
    Payload {
        ty: u64,
        field: Option<u32>,
    },
    Scalar {
        file: u32,
        index: u32,
        lane: u32,
        float: bool,
    },
    Vertex {
        file: u32,
        vertex: u32,
        index: u32,
        lane: u32,
        float: bool,
    },
    ShortVector {
        status: Option<u32>,
        index: u32,
        mask: u8,
    },
    Vector {
        status: Option<u32>,
        index: u32,
        mask: u8,
        float: bool,
    },
    Feedback {
        index: HandleIndex,
        map: super::declarations::FeedbackMap,
    },
    Handle {
        class: u32,
        index: HandleIndex,
    },
}

/// DXIL createHandle has already added the declaration's first register.
/// Encode its absolute selector as the second SM5.1 operand index. The
/// first index identifies a declaration, independent of its space. Mesh
/// producers emit already-linked SM5.0 operands with one physical slot.
#[derive(Clone, Copy, Debug)]
pub(super) enum HandleIndex {
    Linked {
        id: u32,
        slot: u32,
    },
    Fixed {
        id: u32,
        register: u32,
    },
    Relative {
        id: u32,
        temp: u32,
        lane: u32,
        nonuniform: bool,
    },
}

impl HandleIndex {
    pub(super) fn id(self) -> u32 {
        match self {
            Self::Linked { id, .. } | Self::Fixed { id, .. } | Self::Relative { id, .. } => id,
        }
    }

    pub(super) fn emit(self, words: &mut Vec<u32>, operand: u32) {
        match self {
            Self::Linked { slot, .. } => words.extend([operand - (1 << 20), slot]),
            Self::Fixed { id, register } => words.extend([operand, id, register]),
            Self::Relative {
                id,
                temp,
                lane,
                nonuniform,
            } => {
                words.push(operand | 2 << 25 | u32::from(nonuniform) << 31);
                if nonuniform {
                    words.push(0x0002_0001);
                }
                words.extend([id, 0x0010_000a | lane << 4, temp]);
            }
        }
    }
}

fn invalid(at: usize) -> ShaderError {
    ShaderError::invalid(at, "invalid DXIL value")
}

fn half_bits(bits: u64, at: usize) -> Result<u32> {
    let bits = u16::try_from(bits).map_err(|_| invalid(at))?;
    Ok(half::f16::from_bits(bits).to_f32().to_bits())
}

impl Value {
    pub fn predicate(self, at: usize) -> Result<Self> {
        match self {
            Self::Scalar {
                file: 0,
                index,
                lane: 0,
                float: false,
            } => Ok(Self::Predicate(index)),
            _ => Err(invalid(at)),
        }
    }
    pub fn is_short(self) -> bool {
        matches!(self, Self::Short(_) | Self::ShortReg(_))
    }
    pub fn is_boolean(self) -> bool {
        matches!(self, Self::Predicate(_) | Self::Boolean(_))
    }
    pub fn mask(self, at: usize) -> Result<Self> {
        match self {
            Self::Predicate(_) => Ok(self),
            Self::Boolean(x) => Ok(Self::Constant(u32::from(x).wrapping_neg(), false)),
            _ => Err(invalid(at)),
        }
    }
    pub fn number(self, at: usize) -> Result<u32> {
        match self {
            Self::Boolean(b) => Ok(u32::from(b)),
            Self::Constant(n, false) => Ok(n),
            _ => Err(invalid(at)),
        }
    }

    pub fn float(self, at: usize) -> Result<bool> {
        match self {
            Self::Boolean(_) | Self::Predicate(_) | Self::Short(_) | Self::ShortReg(_) => Ok(false),
            Self::Constant(_, f)
            | Self::Scalar { float: f, .. }
            | Self::Vertex { float: f, .. } => Ok(f),
            _ => Err(invalid(at)),
        }
    }

    pub fn source(self, words: &mut Vec<u32>, at: usize) -> Result<()> {
        match self {
            Self::Boolean(_) => self.mask(at)?.source(words, at)?,
            Self::Short(x) => words.extend([0x4001, u32::from(x)]),
            Self::ShortReg(index) | Self::Predicate(index) => words.extend([0x0010_000a, index]),
            Self::Constant(bits, _) => words.extend([0x4001, bits]),
            Self::Vertex {
                file,
                vertex,
                index,
                lane,
                ..
            } => {
                words.extend([0x0020_000a | file << 12 | lane << 4, vertex, index]);
            }
            Self::Scalar {
                file, index, lane, ..
            } => {
                let operand = file << 12 | lane << 4 | 10;
                if matches!(file, 28 | 32..=34 | 36) {
                    words.push(operand);
                } else {
                    words.extend([operand | 1 << 20, index]);
                }
            }
            _ => return Err(invalid(at)),
        }
        Ok(())
    }
}

pub(super) struct Values {
    types: Vec<(u32, u64)>,
    arrays: BTreeMap<u64, (u64, u32)>,
    // TGSM slot zero belongs to the compute wave implementation.
    pub literals: literals::Literals,
    pub shared: Vec<(u64, u32)>,
    pub short_intrinsics: BTreeSet<usize>,
    pub names: BTreeMap<usize, String>,
    pub values: Vec<Value>,
    feedback: BTreeSet<usize>,
    pub globals: BTreeSet<usize>,
}

impl Values {
    pub fn parse(records: &[Record], at: usize, body: u32, count: u32) -> Result<Self> {
        Self::read(records, at, body, count, false)
    }
    pub fn library(records: &[Record], at: usize, body: u32, count: u32) -> Result<Self> {
        Self::read(records, at, body, count, true)
    }
    fn read(records: &[Record], at: usize, body: u32, count: u32, library: bool) -> Result<Self> {
        let mut short_intrinsics = BTreeSet::new();
        let mut globals = BTreeSet::new();
        let mut names = BTreeMap::new();
        let mut values = vec![];
        let mut types: Vec<(u32, u64)> = vec![];
        let mut shared = vec![];
        let mut arrays = BTreeMap::new();
        let mut ty = (0, 0);
        let mut constant_type = u64::MAX;
        let mut literals = literals::Literals::default();
        let mut version = false;
        let mut feedback = BTreeSet::new();
        let mut results = 0usize;
        let mut definitions = 0;
        let mut aggregates = vec![];
        let mut module_end = None;
        for r in records {
            if let Some(index) = r.function {
                module_end.get_or_insert(values.len());
                if index >= count || r.block == 8 {
                    return Err(invalid(r.offset));
                }
                if index != body {
                    continue;
                }
            }
            let bad = || invalid(r.offset);
            match (r.block, r.code, r.args.as_slice()) {
                (8, 1, [1]) if !version => version = true,
                (8, 3, layout) => {
                    // SM6.2 native 16-bit storage has a different ABI from
                    // min16 (32-bit slots). Do not widen native accesses.
                    if string(layout, r.offset)?
                        .split('-')
                        .any(|item| matches!(item, "i16:16" | "f16:16"))
                    {
                        return Err(ShaderError::unsupported(
                            r.offset,
                            "native 16-bit DXIL storage",
                        ));
                    }
                }
                // Library loads reference resources through external globals.
                (8, 7, &[ty, 2 | 3, 0, 0, 0..=4, 0]) if library => {
                    values.push(Value::LibraryGlobal {
                        id: values.len(),
                        ty,
                        count: arrays
                            .get(&ty)
                            .filter(|_| types[ty as usize].0 == 11)
                            .map(|&(_, len)| len),
                    });
                }
                // Internal constants in address space zero, with optional unnamed_addr.
                (
                    8,
                    7,
                    &[array, 3, init, 3, align @ 0..=4, 0]
                    | &[array, 3, init, 3, align @ 0..=4, 0, 0, 0, 1, 0, 0, 0],
                ) => {
                    let &(element, len) = arrays.get(&array).ok_or_else(bad)?;
                    if types[array as usize].0 != 11 {
                        return Err(bad());
                    }
                    let wide = match types.get(usize::try_from(element).map_err(|_| bad())?) {
                        Some((3 | 10, _) | (7, 16 | 32)) if align <= 3 => false,
                        Some((7, 64)) => true,
                        _ => return Err(bad()),
                    };
                    values.push(literals.declare(array, len, wide, init, r.offset)?);
                }
                // Mutable external global, explicit type, address space 3.
                (8, 7, &[ty, 14, 0, 0, align @ 0..=4, 0]) => {
                    let (element, len, address) = match arrays.get(&ty) {
                        Some(&(element, len)) => (element, len, Address::Array),
                        None => (ty, 1, Address::Fixed(0)),
                    };
                    let words = match types.get(usize::try_from(element).map_err(|_| bad())?) {
                        Some((3 | 10, _) | (7, 16 | 32)) if align <= 3 => len,
                        Some((7, 64)) => len * 2,
                        _ => {
                            return Err(ShaderError::unsupported(
                                r.offset,
                                "DXIL shared element type",
                            ));
                        }
                    };
                    shared.push((ty, words));
                    values.push(Value::Shared {
                        slot: shared.len() as u32,
                        address,
                        element,
                    });
                }
                (8, 8, [ty, _, external @ (0 | 1), ..]) => {
                    let body = (*external == 0).then(|| {
                        definitions += 1;
                        definitions - 1
                    });
                    values.push(Value::Function {
                        id: values.len(),
                        ty: *ty,
                        body,
                    });
                }
                (8, 1 | 7..=9, _) => {
                    return Err(ShaderError::unsupported(
                        r.offset,
                        "DXIL module declaration",
                    ));
                }
                (17, 1 | 19, _) => {}
                // A wider-than-word constant must retain all its bits, even
                // when later used as an allocation length or array index.
                (17, 7, &[width @ (1..=32 | 64)]) => types.push((7, width)),
                (17, 7, _) => return Err(bad()),
                (17, 11, &[len @ 1..=8192, element]) => {
                    arrays.insert(types.len() as u64, (element, len as u32));
                    types.push((11, element));
                }
                // A homogeneous, unpacked structure has the same offsets as
                // an array of its scalar fields. Preserve the struct ID for GEP.
                (17, 20, [0, fields @ ..])
                    if !fields.is_empty()
                        && fields.len() <= 4096
                        && fields.iter().all(|&x| x == fields[0]) =>
                {
                    let ty = types.len() as u64;
                    let info = (fields[0], fields.len() as u32);
                    arrays.insert(ty, info);
                    types.push((20, fields[0]));
                }
                (17, 8, &[element, 0]) => types.push((0x10008, element)),
                (17, 8, &[element, 3]) => types.push((8, element)),
                // Type zero is a valid pointee. Never let another address
                // space match a constant group-memory GEP through it.
                (17, 8, _) => types.push((8, u64::MAX)),
                (17, 21, [_, ret, ..]) => types.push((21, *ret)),
                (17, _, _) => types.push((r.code, 0)),
                // LLVM serializes arrays of half as aggregate references.
                // They can point forward within the module constant pool.
                (11, 7, ids) if r.function.is_none() && ty.0 == 11 => {
                    aggregates.push((values.len(), constant_type, ids, r.offset));
                    values.push(Value::Other);
                }
                (11, 22, data) if r.function.is_none() => {
                    literals.initialize(values.len(), constant_type, data, r.offset)?;
                    values.push(Value::Other);
                }
                (11, 1, [t]) => {
                    constant_type = *t;
                    ty = *types
                        .get(usize::try_from(*t).map_err(|_| bad())?)
                        .ok_or_else(bad)?
                }
                (11, 2, []) if ty.0 == 11 && r.function.is_none() => {
                    literals.fill(values.len(), constant_type, None, r.offset)?;
                    values.push(Value::Other);
                }
                (11, 2, []) if ty == (7, 1) => values.push(Value::Boolean(false)),
                (11, 2, []) if ty == (7, 16) => values.push(Value::Short(0)),
                (11, 2, []) if ty == (7, 64) => values.push(Value::Int64(0)),
                (11, 2, []) => values.push(Value::Constant(0, matches!(ty.0, 3 | 10))),
                (11, 3, []) => values.push(Value::Undef),
                (11, 4, [n]) if ty.0 == 7 => {
                    // LLVM's sign-rotated integers reserve 1 for INT64_MIN.
                    let magnitude = n >> 1;
                    let v = if n & 1 == 0 {
                        magnitude
                    } else if *n == 1 {
                        1 << 63
                    } else {
                        magnitude.wrapping_neg()
                    };
                    // Constants carry the bit pattern of the declared LLVM integer.
                    // In particular i1 true is encoded as sign-rotated -1.
                    let v = v & (u64::MAX >> (64 - ty.1));
                    values.push(match ty.1 {
                        1 => Value::Boolean(v != 0),
                        16 => Value::Short(v as u16),
                        64 => Value::Int64(v),
                        _ => Value::Constant(v as u32, false),
                    });
                }
                (11, 6, [bits]) if ty.0 == 10 => {
                    values.push(Value::Constant(half_bits(*bits, r.offset)?, true))
                }
                (11, 6, [bits]) if ty.0 == 3 => values.push(Value::Constant(
                    u32::try_from(*bits).map_err(|_| bad())?,
                    true,
                )),
                // DXC also uses an immutable zero-initialized array for
                // control-flow hints. Check GEP types and bounds in both spaces.
                (11, 12 | 20, &[array, ptr, base, zty, zero, ity, index])
                    if matches!(ty.0, 8 | 0x10008) =>
                {
                    let get = |id| values.get(usize::try_from(id).ok()?).copied();
                    let lookup = |id| types.get(usize::try_from(id).ok()?).copied();
                    let Some(Value::Constant(index, false)) = get(index) else {
                        return Err(bad());
                    };
                    let (declared, len) = arrays.get(&array).copied().ok_or_else(bad)?;
                    if ty.1 != declared
                        || lookup(ptr) != Some((ty.0, array))
                        || lookup(zty) != Some((7, 32))
                        || lookup(ity) != Some((7, 32))
                        || !matches!(get(zero), Some(Value::Constant(0, false)))
                        || index >= len
                    {
                        return Err(bad());
                    }
                    let pointer = match (ty.0, get(base)) {
                        (
                            0x10008,
                            Some(Value::LibraryGlobal {
                                id,
                                ty,
                                count: Some(_),
                            }),
                        ) if ty == array => Value::LibraryElement {
                            id,
                            ty: declared,
                            address: Address::Fixed(index),
                        },
                        (
                            0x10008,
                            Some(Value::Literal {
                                id,
                                address: Address::Array,
                            }),
                        ) if literals.table(id).ty == array => Value::Literal {
                            id,
                            address: Address::Fixed(index),
                        },
                        (
                            8,
                            Some(Value::Shared {
                                slot,
                                address: Address::Array,
                                element,
                            }),
                        ) if declared == element && shared[slot as usize - 1].0 == array => {
                            let stride = if lookup(element) == Some((7, 64)) {
                                8
                            } else {
                                4
                            };
                            Value::Shared {
                                slot,
                                address: Address::Fixed(index * stride),
                                element,
                            }
                        }
                        _ => return Err(bad()),
                    };
                    values.push(pointer);
                }
                (11, _, _) => values.push(Value::Other),
                // Both global loads and extractvalue #4 (residency status) use
                // relative SSA IDs. Count only value-producing records,
                // including calls with a non-void return type.
                (12, 43, &[_, ty, delta, _, _]) if library => {
                    let index = (values.len() + results)
                        .checked_sub(usize::try_from(delta).map_err(|_| bad())?)
                        .ok_or_else(bad)?;
                    if let Some(Value::LibraryGlobal {
                        id,
                        ty: declared,
                        count: Some(_),
                    }) = values.get(index)
                    {
                        if ty != *declared {
                            return Err(bad());
                        }
                        globals.insert(*id);
                    }
                    results += 1;
                }
                (12, 20, &[delta, ty, _, 0]) if library => {
                    let index = (values.len() + results)
                        .checked_sub(usize::try_from(delta).map_err(|_| bad())?)
                        .ok_or_else(bad)?;
                    if let Some(
                        Value::LibraryGlobal {
                            id,
                            ty: declared,
                            count: None,
                        }
                        | Value::LibraryElement {
                            id, ty: declared, ..
                        },
                    ) = values.get(index)
                    {
                        if ty != *declared {
                            return Err(bad());
                        }
                        globals.insert(*id);
                    }
                    results += 1;
                }
                (12, 26, [delta, 4]) => {
                    let source = (values.len() + results)
                        .checked_sub(usize::try_from(*delta).map_err(|_| bad())?)
                        .ok_or_else(bad)?;
                    feedback.insert(source);
                    results += 1;
                }
                (12, 34, [_, 32768, ty, ..]) => {
                    let lookup = |i| {
                        types
                            .get(usize::try_from(i).map_err(|_| bad())?)
                            .copied()
                            .ok_or_else(bad)
                    };
                    let (21, ret) = lookup(*ty)? else {
                        return Err(bad());
                    };
                    if lookup(ret)?.0 != 2 {
                        results += 1;
                    }
                }
                (12, 2 | 3 | 16 | 19 | 20 | 26 | 28 | 29 | 38 | 43 | 46, _) => results += 1,
                (14, 1, [id, name @ ..]) => {
                    let key = usize::try_from(*id).map_err(|_| bad())?;
                    let mut name = string(name, r.offset)?;
                    if name.starts_with("dx.op.")
                        && (name.ends_with(".i16") || name.ends_with(".f16"))
                    {
                        if name.ends_with(".i16") {
                            short_intrinsics.insert(key);
                        }
                        name.replace_range(name.len() - 2.., "32");
                    }
                    if names.insert(key, name).is_some() {
                        return Err(bad());
                    }
                }
                _ => {}
            }
        }
        for (id, array, ids, offset) in aggregates {
            let &(element, _) = arrays.get(&array).ok_or_else(|| invalid(offset))?;
            if types.get(element as usize) != Some(&(10, 0)) {
                continue;
            }
            let pool = &values[..module_end.unwrap_or(values.len())];
            let mut data = Vec::with_capacity(ids.len());
            for &index in ids {
                let index = usize::try_from(index).map_err(|_| invalid(offset))?;
                let Some(Value::Constant(bits, true)) = pool.get(index) else {
                    return Err(invalid(offset));
                };
                data.push(u64::from(*bits));
            }
            literals.initialize(id, array, &data, offset)?;
        }
        if definitions != count || !version || !literals.complete() {
            return Err(invalid(at));
        }
        Ok(Self {
            types,
            arrays,
            literals,
            shared,
            names,
            short_intrinsics,
            values,
            feedback,
            globals,
        })
    }
    pub fn exclude_shared(&mut self) {
        self.shared.clear();
        for value in &mut self.values {
            if matches!(value, Value::Shared { .. }) {
                *value = Value::Other;
            }
        }
    }
    pub fn payload_type(&self, function: usize, bytes: u32, at: usize) -> Result<u64> {
        let Some(Value::Function { ty, .. }) = self.values.get(function) else {
            return Err(invalid(at));
        };
        let lookup = |t: u64| {
            usize::try_from(t)
                .ok()
                .and_then(|i| self.types.get(i))
                .copied()
        };
        let Some((21, ret)) = lookup(*ty) else {
            return Err(invalid(at));
        };
        let Some((0x10008, record)) = lookup(ret) else {
            return Err(invalid(at));
        };
        let (_, n) = self.record_layout(record, at)?;
        if n * 4 != bytes {
            return Err(invalid(at));
        }
        Ok(record)
    }
    pub fn record_layout(&self, ty: u64, at: usize) -> Result<(u64, u32)> {
        self.aggregate(ty, 20, at)
    }
    pub fn array_layout(&self, ty: u64, at: usize) -> Result<(u64, u32)> {
        self.aggregate(ty, 11, at)
    }
    fn aggregate(&self, ty: u64, kind: u32, at: usize) -> Result<(u64, u32)> {
        self.arrays
            .get(&ty)
            .copied()
            .filter(|_| self.types[ty as usize].0 == kind)
            .ok_or_else(|| invalid(at))
    }
    pub fn needs_feedback(&self) -> bool {
        self.feedback.contains(&self.values.len())
    }
    pub fn is_i1(&self, ty: u64) -> bool {
        usize::try_from(ty).ok().and_then(|n| self.types.get(n)) == Some(&(7, 1))
    }
    pub fn is_i16(&self, ty: u64) -> bool {
        usize::try_from(ty).ok().and_then(|n| self.types.get(n)) == Some(&(7, 16))
    }
    pub fn return_is_i16(&self, ty: u64) -> bool {
        matches!(self.types.get(ty as usize), Some((21, ret)) if self.is_i16(*ret))
    }
    pub fn is_i64(&self, ty: u64) -> bool {
        usize::try_from(ty).ok().and_then(|n| self.types.get(n)) == Some(&(7, 64))
    }
    pub fn scalar_float(&self, ty: u64, at: usize) -> Result<bool> {
        match self
            .types
            .get(usize::try_from(ty).map_err(|_| invalid(at))?)
        {
            Some((3 | 10, _)) => Ok(true),
            Some((7, 16 | 32)) => Ok(false),
            Some(_) => Err(ShaderError::unsupported(at, "DXIL scalar type")),
            None => Err(invalid(at)),
        }
    }

    pub fn relative(
        &self,
        delta: u64,
        at: usize,
        visible: impl FnOnce(usize) -> bool,
    ) -> Result<Value> {
        usize::try_from(delta)
            .ok()
            .and_then(|d| self.values.len().checked_sub(d))
            .filter(|&i| visible(i))
            .and_then(|i| self.values.get(i))
            .copied()
            .ok_or_else(|| invalid(at))
    }
}

#[test]
fn minimum_precision_does_not_admit_native_half_storage() {
    let layout = |s: &str| {
        [
            Record {
                block: 8,
                code: 1,
                args: vec![1],
                offset: 0,
                function: None,
            },
            Record {
                block: 8,
                code: 3,
                args: s.bytes().map(u64::from).collect(),
                offset: 4,
                function: None,
            },
        ]
    };
    assert!(Values::parse(&layout("e-i16:32-f16:32"), 0, 0, 0).is_ok());
    assert!(Values::parse(&layout("e-i16:16-f16:16"), 0, 0, 0).is_err());
    assert!(half_bits(0x10000, 0).is_err());
}

#[test]
fn integer_constants_never_silently_lose_the_high_word() {
    let record = |block, code, args| Record {
        block,
        code,
        args,
        offset: 0,
        function: None,
    };
    for width in [33, 63, 64] {
        let records = [
            record(8, 1, vec![1]),
            record(17, 7, vec![width]),
            record(11, 1, vec![0]),
            record(11, 4, vec![0x2_0000_0002]),
        ];
        let result = Values::parse(&records, 0, 0, 0);
        if width == 64 {
            assert!(matches!(
                result.unwrap().values[..],
                [Value::Int64(0x1_0000_0001)]
            ));
        } else {
            assert!(result.is_err());
        }
    }
}

#[test]
fn true_is_one_in_metadata_and_an_all_ones_shader_mask() {
    for b in [true, false] {
        let literal = Value::Boolean(b);
        assert_eq!(literal.number(0).unwrap(), u32::from(b));
        let mut words = vec![];
        literal.source(&mut words, 0).unwrap();
        assert_eq!(words, [0x4001, if b { u32::MAX } else { 0 }]);
    }
    assert!(Value::Constant(1, false).mask(0).is_err());
}
