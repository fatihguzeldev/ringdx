//! Lower scalar SSA into the same SM5.1 register representation as tokenized
//! shaders. Descriptor locations stay in their original register spaces until
//! the common pipeline linker packs them into per-stage backend slots.
mod buffers;
mod flow;
mod math;
mod wave;
mod wide;
use super::{
    Result, ShaderError, Value,
    bitcode::Record,
    declarations::{self, Signatures},
    metadata::Metadata,
    values::{HandleIndex, Values},
};
use crate::shaders::dxbc::{ComponentType, Input, container::Parts};

struct Body {
    code: Vec<u32>,
    sig: Signatures,
    temps: u32,
    buffer_masks: Vec<u8>,
    thread_mask: [u32; 4],
    entry_block: bool,
    wave_address: Option<Value>,
    reads_status: bool,
    at: usize,
}

fn invalid(at: usize) -> ShaderError {
    ShaderError::invalid(at, "invalid DXIL instruction")
}

fn location(sig: &[Input], id: Value, col: Value, at: usize) -> Result<(u32, u32, bool)> {
    let row = sig
        .get(id.number(at)? as usize)
        .ok_or_else(|| invalid(at))?;
    let col = col.number(at)?;
    if col >= row.mask.count_ones() {
        return Err(invalid(at));
    }
    Ok((
        row.location,
        row.mask.trailing_zeros() + col,
        row.component_type == ComponentType::Float,
    ))
}

impl Body {
    fn temp(&mut self) -> Result<u32> {
        if self.temps >= 4096 {
            return Err(ShaderError::unsupported(self.at, "DXIL temporary count"));
        }
        self.temps += 1;
        Ok(self.temps - 1)
    }
    fn instruction(&mut self, op: u32, operands: &[u32], args: &[Value]) -> Result<()> {
        self.emit(op, args, |code| code.extend_from_slice(operands))
    }

    fn emit(
        &mut self,
        op: u32,
        args: &[Value],
        operands: impl FnOnce(&mut Vec<u32>),
    ) -> Result<()> {
        let at = self.at;
        self.packet(op, |code| {
            operands(code);
            for arg in args {
                arg.source(code, at)?;
            }
            Ok(())
        })
    }

    fn packet(&mut self, op: u32, write: impl FnOnce(&mut Vec<u32>) -> Result<()>) -> Result<()> {
        let pos = self.code.len();
        self.code.push(op);
        write(&mut self.code)?;
        let count = (self.code.len() - pos) as u32;
        self.code[pos] |= count << 24;
        Ok(())
    }
    fn scalar(&mut self, op: u32, args: &[Value], float: bool) -> Result<Value> {
        let index = self.temp()?;
        self.instruction(op, &[0x0010_0012, index], args)?;
        Ok(Self::result(index, float))
    }

    fn vector(&mut self, lanes: &[Value], float: bool) -> Result<u32> {
        let index = self.temp()?;
        for (i, value) in lanes.iter().enumerate() {
            if value.float(self.at)? != float {
                return Err(invalid(self.at));
            }
            self.instruction(
                54,
                &[0x0010_0002 | (16 << i), index],
                std::slice::from_ref(value),
            )?;
        }
        Ok(index)
    }

    fn feedback(&mut self, operands: &mut Vec<u32>, enabled: bool) -> Result<Option<u32>> {
        if !enabled {
            return Ok(None);
        }
        let id = self.temp()?;
        operands.extend([0x0010_0012, id]);
        Ok(Some(id))
    }

    fn handle_index(&mut self, id: u32, index: Value, nonuniform: bool) -> Result<HandleIndex> {
        let (temp, lane) = match index {
            Value::Constant(register, false) => return Ok(HandleIndex::Fixed { id, register }),
            Value::Scalar {
                file: 0,
                index,
                lane,
                float: false,
            } => (index, lane),
            // The SM5.1 relative index operand must refer to a temporary,
            // including direct uses of thread IDs or input attributes.
            Value::Scalar { float: false, .. } => {
                let temp = self.temp()?;
                self.instruction(54, &[0x0010_0012, temp], &[index])?;
                (temp, 0)
            }
            _ => return Err(invalid(self.at)),
        };
        Ok(HandleIndex::Relative {
            id,
            temp,
            lane,
            nonuniform,
        })
    }

    fn call(&mut self, name: &str, args: &[Value]) -> Result<Option<Value>> {
        use Value::*;
        let at = self.at;
        let bad = || invalid(at);
        let (&op, args) = args.split_first().ok_or_else(bad)?;
        let op = op.number(at)?;
        let name = name.strip_prefix("dx.op.").ok_or_else(bad)?;
        let result = match (op, name, args) {
            (4, "loadInput.f32" | "loadInput.i32", &[id, row, col, Undef])
                if row.number(at)? == 0 =>
            {
                let (index, lane, float) = location(&self.sig.input, id, col, at)?;
                if name.ends_with("f32") != float {
                    return Err(bad());
                }
                Scalar {
                    file: 1,
                    index,
                    lane,
                    float,
                }
            }
            (5, "storeOutput.f32" | "storeOutput.i32", &[id, row, col, value])
                if row.number(at)? == 0 =>
            {
                let (index, lane, float) = location(&self.sig.output, id, col, at)?;
                if value.float(at)? != float || name.ends_with("f32") != float {
                    return Err(bad());
                }
                self.instruction(54, &[0x0010_2002 | (16 << lane), index], &[value])?;
                return Ok(None);
            }
            (57, "createHandle", &[class, id, index, Boolean(flag)]) => Handle {
                class: class.number(at)?,
                index: self.handle_index(id.number(at)?, index, flag)?,
            },
            (
                59,
                "cbufferLoadLegacy.f32" | "cbufferLoadLegacy.i32",
                &[Handle { class: 2, index }, row],
            ) => {
                let dst = self.temp()?;
                let row = row.number(at)?;
                self.emit(54, &[], |out| {
                    out.extend([0x0010_00f2, dst]);
                    index.emit(out, 0x0030_8e46);
                    out.push(row);
                })?;
                Vector {
                    status: None,
                    index: dst,
                    lanes: 4,
                    float: name.ends_with("f32"),
                }
            }
            (6..=56, _, _) => self.math(op, name, args)?,
            (
                60 | 62,
                "sample.f32" | "sampleLevel.f32",
                &[
                    Handle { class: 0, index },
                    Handle { class: 3, index: s },
                    u,
                    v,
                    Undef,
                    Undef,
                    Constant(0, false),
                    Constant(0, false),
                    Undef,
                    lod,
                ],
            ) => {
                let feedback = self.reads_status || (op == 60 && !matches!(lod, Undef));
                let zero = Constant(0, true);
                let (opcode, level) = match (op, name, lod) {
                    (60, "sample.f32", Undef) if !feedback => (69, &[][..]),
                    (60, "sample.f32", Undef) => (230, std::slice::from_ref(&zero)),
                    (60, "sample.f32", v) if v.float(at)? => (230, std::slice::from_ref(&lod)),
                    (62, "sampleLevel.f32", v) if v.float(at)? => {
                        (if feedback { 228 } else { 72 }, std::slice::from_ref(&lod))
                    }
                    _ => return Err(bad()),
                };
                let uv = self.vector(&[u, v], true)?;
                let dst = self.temp()?;
                let mut operands = vec![0x0010_00f2, dst];
                let status = self.feedback(&mut operands, feedback)?;
                operands.extend([0x0010_0046, uv]);
                index.emit(&mut operands, 0x0020_7e46);
                s.emit(&mut operands, 0x0020_6000);
                self.instruction(opcode, &operands, level)?;
                Vector {
                    status,
                    index: dst,
                    lanes: 4,
                    float: true,
                }
            }
            (71, "checkAccessFullyMapped.i32", &[value]) if !value.float(at)? => {
                self.scalar(234, args, false)?
            }
            (
                66,
                "textureLoad.i32" | "textureLoad.f32",
                &[
                    Handle {
                        class: class @ (0 | 1),
                        index,
                    },
                    mip,
                    x,
                    y,
                    Undef,
                    Undef | Constant(0, false),
                    Undef | Constant(0, false),
                    Undef,
                ],
            ) => {
                let zero = Constant(0, false);
                let (op, reg, level) = match (class, mip) {
                    (0, _) => (45, 0x0020_7e46, mip),
                    (1, Undef) => (163, 0x0021_ee46, zero),
                    _ => return Err(bad()),
                };
                let coords = self.vector(&[x, y, zero, level], false)?;
                let dst = self.temp()?;
                let mut operands = vec![0x0010_00f2, dst];
                let status = self.feedback(&mut operands, self.reads_status)?;
                operands.extend([0x0010_0e46, coords]);
                index.emit(&mut operands, reg);
                let opcode = if status.is_none() {
                    op
                } else if class == 0 {
                    223
                } else {
                    225
                };
                self.instruction(opcode, &operands, &[])?;
                Vector {
                    status,
                    index: dst,
                    lanes: 4,
                    float: name.ends_with("f32"),
                }
            }
            (
                67,
                "textureStore.i32" | "textureStore.f32",
                &[
                    Handle { class: 1, index },
                    x,
                    y,
                    Undef,
                    r,
                    g,
                    b,
                    a,
                    Constant(15, false),
                ],
            ) => {
                let coords = self.vector(&[x, y], false)?;
                let color = self.vector(&[r, g, b, a], name.ends_with("f32"))?;
                self.emit(164, &[], |out| {
                    index.emit(out, 0x0021_e0f2);
                    out.extend([0x0010_0046, coords, 0x0010_0e46, color]);
                })?;
                return Ok(None);
            }
            (70, "bufferUpdateCounter", &[Handle { class: 1, index }, Constant(inc, false)])
                if matches!(inc, 1 | 255) =>
            {
                let dst = self.temp()?;
                self.emit(if inc == 1 { 178 } else { 179 }, &[], |out| {
                    out.extend([0x0010_0012, dst]);
                    index.emit(out, 0x0021_e000);
                })?;
                Scalar {
                    file: 0,
                    index: dst,
                    lane: 0,
                    float: false,
                }
            }
            (
                68,
                "bufferLoad.i32" | "bufferLoad.f32",
                &[
                    Handle {
                        class: class @ (0 | 1),
                        index,
                    },
                    address,
                    byte,
                ],
            ) => {
                if address.float(at)? {
                    return Err(bad());
                }
                let dst = self.temp()?;
                self.buffer_masks.resize(dst as usize + 1, 0);
                let mut operands = vec![0x0010_0012, dst];
                let status = self.feedback(&mut operands, self.reads_status)?;
                address.source(&mut operands, at)?;
                let op = match byte {
                    Undef => 165,
                    _ if !byte.float(at)? => {
                        byte.source(&mut operands, at)?;
                        167
                    }
                    _ => return Err(bad()),
                };
                index.emit(
                    &mut operands,
                    if class == 0 { 0x0020_7e46 } else { 0x0021_ee46 },
                );
                self.instruction(
                    if status.is_some() {
                        226 + (op - 165) / 2
                    } else {
                        op
                    },
                    &operands,
                    &[],
                )?;
                Vector {
                    status,
                    index: dst,
                    lanes: 4,
                    float: name.ends_with("f32"),
                }
            }
            (
                69,
                "bufferStore.i32" | "bufferStore.f32",
                &[
                    Handle { class: 1, index },
                    address,
                    byte,
                    x,
                    y,
                    z,
                    w,
                    Constant(mask, false),
                ],
            ) => {
                self.buffer_store(
                    index,
                    [address, byte],
                    [x, y, z, w],
                    mask,
                    name.ends_with("f32"),
                )?;
                return Ok(None);
            }
            (78 | 79, _, [Handle { class: 1, index }, rest @ ..]) => {
                let (token, coords, data) = match (op, name, rest) {
                    (78, "atomicBinOp.i32", [kind, x, y, z, value]) => {
                        let token = [180, 181, 182, 183, 187, 186, 189, 188, 184]
                            .get(kind.number(at)? as usize)
                            .copied()
                            .ok_or_else(bad)?;
                        (token, [*x, *y, *z], std::slice::from_ref(value))
                    }
                    (79, "atomicCompareExchange.i32", [x, y, z, tail @ ..]) if tail.len() == 2 => {
                        (185, [*x, *y, *z], tail)
                    }
                    _ => return Err(bad()),
                };
                for v in data {
                    if v.float(at)? {
                        return Err(bad());
                    }
                }
                let lanes = match coords {
                    [_, Undef, Undef] => 1,
                    [_, _, Undef] => 2,
                    _ => 3,
                };
                let address = self.vector(&coords[..lanes], false)?;
                let dst = self.temp()?;
                self.emit(token, data, |out| {
                    out.extend([0x0010_0012, dst]);
                    index.emit(out, 0x0021_e000);
                    out.extend([0x0010_0e46, address]);
                })?;
                Self::result(dst, false)
            }
            (80, "barrier", &[mode]) => {
                let mode = mode.number(at)?;
                if mode == 0 || mode & !15 != 0 {
                    return Err(bad());
                }
                // DXIL and tokenized sync put the shared/global fences in
                // opposite bit positions. The group-scoped flag is unchanged.
                let flags =
                    (mode & 1) << 11 | (mode & 2) << 13 | (mode & 4) << 11 | (mode & 8) << 9;
                self.instruction(190 | flags, &[], &[])?;
                return Ok(None);
            }
            (96, "flattenedThreadIdInGroup.i32", &[]) => {
                self.thread_mask[3] = 16;
                Scalar {
                    file: 36,
                    index: 0,
                    lane: 0,
                    float: false,
                }
            }
            (93, "threadId.i32", &[column])
            | (94, "groupId.i32", &[column])
            | (95, "threadIdInGroup.i32", &[column]) => {
                let lane = column.number(at)?;
                if lane > 2 {
                    return Err(bad());
                }
                self.thread_mask[(op - 93) as usize] |= 16 << lane;
                Scalar {
                    file: 32 + op - 93,
                    index: 0,
                    lane,
                    float: false,
                }
            }
            (110..=121 | 135 | 136, _, _) => self.wave(op, name, args)?,
            _ => return Err(ShaderError::unsupported(at, "DXIL intrinsic or overload")),
        };
        if matches!(op, 71 | 110 | 113..=115) {
            return result.predicate(at).map(Some);
        }
        Ok(Some(result))
    }

    fn eval(
        &mut self,
        r: &Record,
        values: &Values,
        visible: impl Fn(usize) -> bool,
    ) -> Result<Option<Value>> {
        let at = r.offset;
        self.at = at;
        let get = |i| values.relative(i, at, &visible);
        match (r.code, r.args.as_slice()) {
            (2, &[lhs, rhs, op, ..]) => {
                let args = [get(lhs)?, get(rhs)?];
                if args.iter().any(|v| v.is_boolean()) {
                    let token = match op {
                        10 => 1,
                        11 => 60,
                        12 => 87,
                        _ => return Err(invalid(at)),
                    };
                    let args = [args[0].mask(at)?, args[1].mask(at)?];
                    return self.scalar(token, &args, false)?.predicate(at).map(Some);
                }
                if args[0].is_wide() {
                    return self.binary64(op, args[0], args[1]).map(Some);
                }
                let float = args[0].float(at)?;
                if float != args[1].float(at)? {
                    return Err(invalid(at));
                }
                let op = match (float, op) {
                    (true, 0) => 0,
                    (true, 1) => {
                        return self
                            .scalar(
                                50,
                                &[args[1], Value::Constant((-1f32).to_bits(), true), args[0]],
                                true,
                            )
                            .map(Some);
                    }
                    (true, 2) => 56,
                    (true, 4) => 14,
                    (false, 0) => 30,
                    (false, 1) => {
                        let rhs = self.scalar(40, &args[1..], false)?;
                        return self.scalar(30, &[args[0], rhs], false).map(Some);
                    }
                    (false, 2) => {
                        return self
                            .scalar(35, &[args[0], args[1], Value::Constant(0, false)], false)
                            .map(Some);
                    }
                    (false, 3..=6) => return self.int_division(op, args).map(Some),
                    (false, 7) => 41,
                    (false, 8) => 85,
                    (false, 9) => 42,
                    (false, 10) => 1,
                    (false, 11) => 60,
                    (false, 12) => 87,
                    _ => return Err(ShaderError::unsupported(at, "DXIL binary operator")),
                };
                self.scalar(op, &args, float).map(Some)
            }
            (3, &[src, ty, kind]) => {
                let src = get(src)?;
                if kind == 0 && values.is_i1(ty) {
                    let word = if src.is_wide() {
                        src.halves(at)?[0]
                    } else {
                        src
                    };
                    if word.float(at)? {
                        return Err(invalid(at));
                    }
                    let bit = self.scalar(1, &[word, Value::Constant(1, false)], false)?;
                    return self.scalar(40, &[bit], false)?.predicate(at).map(Some);
                }
                if src.is_boolean() && matches!(kind, 1 | 2 | 5 | 6) {
                    let unsigned = matches!(kind, 1 | 5);
                    let word = match src {
                        Value::Boolean(b) if unsigned => Value::Constant(u32::from(b), false),
                        Value::Predicate(_) if unsigned => {
                            self.scalar(1, &[src, Value::Constant(1, false)], false)?
                        }
                        Value::Predicate(index) => Self::result(index, false),
                        _ => src.mask(at)?,
                    };
                    if values.is_i64(ty) && kind <= 2 {
                        return self.extend(word, kind == 2).map(Some);
                    }
                    return match (kind, values.scalar_float(ty, at)?) {
                        (1 | 2, false) => Ok(Some(word)),
                        (5, true) => self.scalar(86, &[word], true).map(Some),
                        (6, true) => self.scalar(43, &[word], true).map(Some),
                        _ => Err(invalid(at)),
                    };
                }
                if values.is_i64(ty) && matches!(kind, 1 | 2) {
                    return self.extend(src, kind == 2).map(Some);
                }
                let float = values.scalar_float(ty, at)?;
                if kind == 0 && !float && src.is_wide() {
                    return Ok(Some(src.halves(at)?[0]));
                }
                let op = match (kind, src.float(at)?, float) {
                    (3, true, false) => 28,
                    (4, true, false) => 27,
                    (5, false, true) => 86,
                    (6, false, true) => 43,
                    (11, _, _) => 54,
                    _ => return Err(ShaderError::unsupported(at, "DXIL scalar cast")),
                };
                self.scalar(op, &[src], float).map(Some)
            }
            (28, &[lhs, rhs, predicate, ..]) => {
                let mut pair = [get(lhs)?, get(rhs)?];
                if pair[0].is_boolean() != pair[1].is_boolean() {
                    return Err(invalid(at));
                }
                if pair[0].is_wide() {
                    return self
                        .compare64(predicate, pair[0], pair[1])?
                        .predicate(at)
                        .map(Some);
                }
                let float = pair[0].float(at)?;
                if float != pair[1].float(at)? {
                    return Err(invalid(at));
                }
                // LLVM ordered floating comparisons and signed/unsigned ICmp.
                // Swapping operands preserves NaN behavior where negation would not.
                let op = match (float, predicate) {
                    (true, 1) => 24,
                    (true, 2 | 4) => 49,
                    (true, 3 | 5) => 29,
                    (true, 14) => 57,
                    (false, 32) => 32,
                    (false, 33) => 39,
                    (false, 34 | 36) => 79,
                    (false, 35 | 37) => 80,
                    (false, 38 | 40) => 34,
                    (false, 39 | 41) => 33,
                    _ => return Err(ShaderError::unsupported(at, "DXIL comparison predicate")),
                };
                if matches!(predicate, 2 | 5 | 34 | 37 | 38 | 41) {
                    pair.swap(0, 1);
                }
                self.scalar(op, &pair, false)?.predicate(at).map(Some)
            }
            (29, &[yes, no, condition]) => {
                let args = [get(condition)?, get(yes)?, get(no)?];
                if args[1..].iter().any(|v| v.is_boolean()) {
                    let args = [args[0], args[1].mask(at)?, args[2].mask(at)?];
                    return self.scalar(55, &args, false)?.predicate(at).map(Some);
                }
                if args[1].is_wide() {
                    return self.select64(args[0], args[1], args[2]).map(Some);
                }
                let float = args[1].float(at)?;
                if args[0].float(at)? || args[2].float(at)? != float {
                    return Err(invalid(at));
                }
                self.scalar(55, &args, float).map(Some)
            }
            (26, &[src, lane]) if lane <= 4 => {
                let Value::Vector {
                    status,
                    index,
                    float,
                    lanes,
                } = get(src)?
                else {
                    return Err(invalid(at));
                };
                if lane == 4 {
                    return Ok(Some(Value::Scalar {
                        file: 0,
                        index: status.ok_or_else(|| invalid(at))?,
                        lane: 0,
                        float: false,
                    }));
                }
                if lane >= u64::from(lanes) {
                    return Err(ShaderError::unsupported(at, "DXIL buffer load component"));
                }
                if let Some(mask) = self.buffer_masks.get_mut(index as usize) {
                    *mask |= 1 << lane;
                }
                Ok(Some(Value::Scalar {
                    file: 0,
                    index,
                    lane: lane as u32,
                    float,
                }))
            }
            (34, [_, 32768, ty, callee, args @ ..]) if args.len() <= 16 => {
                let Value::Function {
                    id,
                    ty: declared,
                    external: true,
                } = get(*callee)?
                else {
                    return Err(invalid(at));
                };
                if *ty != declared {
                    return Err(invalid(at));
                }
                let name = values.names.get(&id).ok_or_else(|| invalid(at))?;
                let mut parameters = [Value::Undef; 16];
                for (p, &v) in parameters.iter_mut().zip(args) {
                    *p = get(v)?
                }
                self.call(name, &parameters[..args.len()])
            }
            _ => Err(ShaderError::unsupported(
                at,
                "DXIL instruction or control flow",
            )),
        }
    }
}

pub(super) fn program(
    parts: &Parts<'_>,
    stage: u32,
    records: &[Record],
    at: usize,
) -> Result<Vec<u32>> {
    let mut values = Values::parse(records, at)?;
    let md = Metadata::new(records, &values.values, at)?;
    let mut words = vec![stage << 16 | 0x51, 0];
    let sig = declarations::declarations(&mut words, parts, &md, stage, at)?;
    let mut body = Body {
        code: vec![],
        sig,
        temps: 0,
        buffer_masks: Vec::new(),
        thread_mask: [0; 4],
        entry_block: true,
        wave_address: None,
        reads_status: records
            .iter()
            .any(|r| r.block == 12 && r.code == 26 && r.args.get(1) == Some(&4)),
        at,
    };
    let mut ops = records.iter().filter(|r| r.block == 12);
    let count = match ops.next() {
        Some(Record { code: 1, args, .. }) if args.len() == 1 => {
            usize::try_from(args[0]).map_err(|_| invalid(at))?
        }
        _ => return Err(invalid(at)),
    };
    if count == 1 {
        if !matches!(ops.next_back(),Some(r) if r.code==10 && r.args.is_empty()) {
            return Err(invalid(at));
        }
        for r in ops {
            if let Some(value) = body.eval(r, &values, |_| true)? {
                values.values.push(value)
            }
        }
    } else {
        flow::lower(&mut body, &mut values, ops, count)?;
    }
    if body.wave_address.is_some() {
        words.extend([0x0400_009f, 0x0011_f000, 0, body.sig.threads * 4]);
    }
    for (i, mask) in body.thread_mask.into_iter().enumerate() {
        if mask != 0 {
            let file = [32, 33, 34, 36][i];
            words.extend([0x0200_005f, (file << 12) | mask | 2]);
        }
    }
    if body.temps > 0 {
        words.extend([0x0200_0068, body.temps]);
    }
    body.finish_loads()?;
    words.extend(body.code);
    words.push(0x0100_003e);
    words[1] = words.len() as u32;
    Ok(words)
}
