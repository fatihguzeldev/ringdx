//! Lower scalar SSA into the same SM5.1 register representation as tokenized
//! shaders. Descriptor locations stay in their original register spaces until
//! the common pipeline linker packs them into per-stage backend slots.
mod buffers;
mod feedback;
mod flow;
mod local;
mod math;
pub(super) mod mesh;
mod pixel;
mod pixel_wave;
mod sampling;
mod scalar;
mod shared;
mod wave;
mod wide;
use super::{
    Result, ShaderError, Value,
    bitcode::Record,
    declarations::{self, Signatures},
    metadata::Metadata,
    values::{HandleIndex, Values},
};
use crate::shaders::dxbc::{TextureDimension, container::Parts};

struct Body {
    code: Vec<u32>,
    sig: Signatures,
    patch: bool,
    temps: u32,
    locals: Vec<local::Array>,
    buffer_masks: Vec<u8>,
    thread_mask: [u32; 4],
    geometry_ids: [bool; 2],
    coverage: Option<u32>,
    waves: Option<Vec<wave::Call>>,
    wave_address: Option<Value>,
    wave_index: Value,
    group_bounds: std::collections::BTreeMap<u32, mesh::Bound>,
    at: usize,
}

fn invalid(at: usize) -> ShaderError {
    ShaderError::invalid(at, "invalid DXIL instruction")
}

impl Values {
    fn intrinsic(&self, id: usize, at: usize) -> Result<&str> {
        self.names
            .get(&id)
            .and_then(|s| s.strip_prefix("dx.op."))
            .ok_or_else(|| invalid(at))
    }
}

impl Body {
    fn new(sig: Signatures, patch: bool, at: usize) -> Self {
        Self {
            code: vec![],
            patch,
            sig,
            temps: 0,
            locals: Vec::new(),
            buffer_masks: Vec::new(),
            thread_mask: [0; 4],
            geometry_ids: [false; 2],
            coverage: None,
            waves: None,
            wave_address: None,
            wave_index: wave::GROUP_INDEX,
            group_bounds: Default::default(),
            at,
        }
    }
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
    fn register(&mut self, src: Value) -> Result<u32> {
        if let Value::Scalar {
            file: 0,
            index,
            lane: 0,
            float: false,
        } = src
        {
            return Ok(index);
        }
        if src.float(self.at)? {
            return Err(invalid(self.at));
        }
        let dst = self.temp()?;
        self.instruction(54, &[0x0010_0012, dst], &[src])?;
        Ok(dst)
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

    fn texture(&self, class: u32, index: HandleIndex) -> Result<TextureDimension> {
        self.sig
            .textures
            .get(&(class, index.id()))
            .copied()
            .ok_or_else(|| invalid(self.at))
    }

    fn texture_coords(
        &mut self,
        dim: TextureDimension,
        coords: &[Value],
        sample: bool,
    ) -> Result<[u32; 2]> {
        self.coordinate_operand(dim.coordinate_mask(), coords, sample)
    }

    fn coordinate_operand(&mut self, mask: u8, coords: &[Value], float: bool) -> Result<[u32; 2]> {
        let n = mask.count_ones() as usize;
        if n > coords.len() || !coords[n..].iter().all(|v| matches!(v, Value::Undef)) {
            return Err(invalid(self.at));
        }
        let token = [0x0010_0006, 0x0010_0046, 0x0010_0246, 0x0010_0e46][n - 1];
        Ok([token, self.vector(&coords[..n], float)?])
    }

    // DXBC encodes signed four-bit texel offsets in an extended opcode.
    // Array slices, sample indices and mip levels are never offset axes.
    fn texture_instruction(
        &mut self,
        opcode: u32,
        operands: &[u32],
        args: &[Value],
        srv: Option<TextureDimension>,
        offsets: [Value; 3],
    ) -> Result<()> {
        use TextureDimension::*;
        let axes = match srv {
            Some(D1 | D1Array) => 1,
            Some(D2 | D2Array | D2Ms | D2MsArray) => 2,
            Some(D3) => 3,
            Some(Cube | CubeArray) | None => 0,
        };
        let mut extension = 0;
        for (axis, value) in offsets.into_iter().enumerate() {
            match value {
                Value::Undef | Value::Constant(0, false) => {}
                Value::Constant(n, false) if axis < axes && (-8..=7).contains(&(n as i32)) => {
                    extension |= (n & 15) << (9 + axis * 4);
                }
                _ => return Err(ShaderError::unsupported(self.at, "DXIL texture offset")),
            }
        }
        if extension == 0 {
            return self.instruction(opcode, operands, args);
        }
        self.emit(opcode | 0x8000_0000, args, |words| {
            words.push(extension | 1);
            words.extend_from_slice(operands);
        })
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

    fn call(&mut self, id: usize, values: &Values, args: &[Value]) -> Result<Option<Value>> {
        use Value::*;
        let at = self.at;
        let bad = || invalid(at);
        let (&op, args) = args.split_first().ok_or_else(bad)?;
        let op = op.number(at)?;
        let name = values.intrinsic(id, at)?;
        let reads_status = values.needs_feedback();
        let result = match (op, name, args) {
            (108, "primitiveID.i32", &[]) | (100, "gsInstanceID.i32", &[])
                if self.sig.stage == 2 || (op == 108 && matches!(self.sig.stage, 3 | 4)) =>
            {
                let instance = op == 100;
                self.geometry_ids[instance as usize] = true;
                let dst = self.temp()?;
                self.instruction(
                    54,
                    &[
                        0x0010_0012,
                        dst,
                        if instance { 0x0002_5001 } else { 0x0000_b001 },
                    ],
                    &[],
                )?;
                Self::result(dst, false)
            }
            (4, "loadInput.f32" | "loadInput.i32", &[id, row, col, vertex])
            | (
                103,
                "loadOutputControlPoint.f32" | "loadOutputControlPoint.i32",
                &[id, row, col, vertex],
            ) if op == 4 || self.patch => {
                let (signature, width, file) = if op == 103 {
                    (&self.sig.output, self.sig.output_points, 26)
                } else {
                    (
                        &self.sig.input,
                        self.sig.width,
                        if self.sig.stage == 4 || self.patch {
                            25
                        } else {
                            1
                        },
                    )
                };
                let (index, lane, float) = signature.location(id, row, col, at)?;
                if name.ends_with("f32") != float {
                    return Err(bad());
                }
                match (width, vertex) {
                    (None, Undef) => Scalar {
                        file: 1,
                        index,
                        lane,
                        float,
                    },
                    (Some(width), Constant(vertex, false)) if vertex < width => Vertex {
                        file,
                        vertex,
                        index,
                        lane,
                        float,
                    },
                    (
                        Some(_),
                        Scalar {
                            file: 0,
                            index: selector,
                            lane: component,
                            float: false,
                        },
                    ) => {
                        let dst = self.temp()?;
                        self.instruction(
                            54,
                            &[
                                0x0010_0012,
                                dst,
                                0x00a0_000a | file << 12 | lane << 4,
                                0x0010_000a | component << 4,
                                selector,
                                index,
                            ],
                            &[],
                        )?;
                        Self::result(dst, float)
                    }
                    _ => return Err(bad()),
                }
            }
            (107, "outputControlPointID.i32", &[]) if self.sig.stage == 3 && !self.patch => {
                let dst = self.temp()?;
                self.instruction(54, &[0x0010_0012, dst, 0x0001_6001], &[])?;
                Self::result(dst, false)
            }
            (5, "storeOutput.f32" | "storeOutput.i32", &[id, row, col, value])
            | (106, "storePatchConstant.f32" | "storePatchConstant.i32", &[id, row, col, value])
                if (op == 106) == self.patch =>
            {
                let output = if self.patch {
                    &self.sig.patch
                } else {
                    &self.sig.output
                };
                let (token, index, float) = output.destination(id, row, col, at)?;
                if value.float(at)? != float || name.ends_with("f32") != float {
                    return Err(bad());
                }
                self.emit(54, &[value], |code| {
                    code.push(token);
                    code.extend(index);
                })?;
                return Ok(None);
            }
            (104, "loadPatchConstant.f32" | "loadPatchConstant.i32", &[id, row, col])
                if self.sig.stage == 4 =>
            {
                let (index, lane, float) = self.sig.patch.location(id, row, col, at)?;
                if name.ends_with("f32") != float {
                    return Err(bad());
                }
                Scalar {
                    file: 27,
                    index,
                    lane,
                    float,
                }
            }
            (105, "domainLocation.f32", &[Constant(lane, false)])
                if self.sig.stage == 4
                    && self
                        .sig
                        .domain
                        .is_some_and(|d| lane < d.coordinates() as u32) =>
            {
                Scalar {
                    file: 28,
                    index: 0,
                    lane,
                    float: true,
                }
            }
            (97, "emitStream", &[Constant(0, false)])
            | (98, "cutStream", &[Constant(0, false)])
            | (99, "emitThenCutStream", &[Constant(0, false)])
                if self.sig.stage == 2 =>
            {
                self.instruction(
                    match op {
                        97 => 19,
                        98 => 9,
                        _ => 20,
                    },
                    &[],
                    &[],
                )?;
                return Ok(None);
            }
            (160, name, &[LibraryResource(global, address)])
                if name.starts_with("createHandleForLib.") =>
            {
                use super::values::Address;
                let &(class, id, first) =
                    self.sig.library.get(&global).ok_or_else(|| invalid(at))?;
                // LLVM GEP is relative to the array. SM5.1 selectors are
                // absolute registers, even for a range in a nonzero space.
                let register = match address {
                    Address::Fixed(offset) => {
                        Constant(first.checked_add(offset).ok_or_else(|| invalid(at))?, false)
                    }
                    Address::Temp(temp) => {
                        let selector = Self::result(temp, false);
                        if first == 0 {
                            selector
                        } else {
                            self.scalar(30, &[selector, Constant(first, false)], false)?
                        }
                    }
                    Address::Array => return Err(invalid(at)),
                };
                Handle {
                    class,
                    index: if matches!(self.sig.stage, 13 | 14) {
                        mesh::MeshResource::handle(
                            &self.sig.mesh_resources,
                            class,
                            id,
                            register.number(at)?,
                            at,
                        )?
                    } else {
                        self.handle_index(id, register, true)?
                    },
                }
            }
            (57, "createHandle", &[class, id, index, Boolean(flag)]) => {
                let class = class.number(at)?;
                let id = id.number(at)?;
                let index = if matches!(self.sig.stage, 13 | 14) {
                    mesh::MeshResource::handle(
                        &self.sig.mesh_resources,
                        class,
                        id,
                        index.number(at)?,
                        at,
                    )?
                } else {
                    self.handle_index(id, index, flag)?
                };
                if class == 1
                    && let Some(&map) = self.sig.feedback.get(&id)
                {
                    Feedback { index, map }
                } else {
                    Handle { class, index }
                }
            }
            (76 | 77 | 83..=92, _, _) if self.sig.stage == 0 => self.pixel(op, name, args)?,
            (82, "discard", &[condition]) if self.sig.stage == 0 => {
                self.instruction(13 | 1 << 18, &[], &[condition.mask(at)?])?;
                return Ok(None);
            }
            (174..=177, _, _) => {
                self.write_feedback(op, name, args)?;
                return Ok(None);
            }
            (
                59,
                "cbufferLoadLegacy.f32" | "cbufferLoadLegacy.i32" | "cbufferLoadLegacy.i64",
                &[Handle { class: 2, index }, row],
            ) => {
                let dst = self.temp()?;
                let relative = if matches!(row, Constant(_, false)) {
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
                if name.ends_with(".i64") {
                    ConstantPair64(dst)
                } else {
                    Vector {
                        status: None,
                        index: dst,
                        mask: 15,
                        float: name.ends_with("f32"),
                    }
                }
            }
            (6..=56, _, _) => {
                let value = self.math(op, name, args)?;
                if self.sig.stage == 14 && op == 40 {
                    self.track_cap(args, value);
                }
                value
            }
            (124, "bitcastI16toF16", &[value]) if value.is_short() => {
                self.scalar(131, args, true)?
            }
            (125, "bitcastF16toI16", &[value]) if value.float(at)? => {
                let bits = self.scalar(130, args, false)?;
                self.narrow(bits)?
            }
            (126, "bitcastI32toF32", &[value])
                if !value.float(at)? && !value.is_short() && !value.is_boolean() =>
            {
                self.scalar(54, args, true)?
            }
            (127, "bitcastF32toI32", &[value]) if value.float(at)? => {
                self.scalar(54, args, false)?
            }
            (130, "legacyF32ToF16", &[value]) if value.float(at)? => {
                self.scalar(130, args, false)?
            }
            (131, "legacyF16ToF32", &[value]) if !value.float(at)? => {
                self.scalar(131, args, true)?
            }
            (60..=65, _, _) => self.sample(op, name, args, reads_status)?,
            (73 | 74, _, _) => self.gather(op, name, args, reads_status)?,
            (81, "calculateLOD.f32", _) => self.lod(args)?,
            (71, "checkAccessFullyMapped.i32", &[value]) if !value.float(at)? => {
                self.scalar(234, args, false)?
            }
            (75, "texture2DMSGetSamplePosition", &[Handle { class: 0, index }, sample])
                if self.texture(0, index)?.is_multisampled() && !sample.float(at)? =>
            {
                let dst = self.temp()?;
                self.packet(110, |words| {
                    words.extend([0x0010_0032, dst]);
                    index.emit(words, 0x0020_7e46);
                    sample.source(words, at)
                })?;
                Vector {
                    status: None,
                    index: dst,
                    mask: 3,
                    float: true,
                }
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
                    layer,
                    ox,
                    oy,
                    oz,
                ],
            ) => {
                let zero = Constant(0, false);
                let dim = self.texture(class, index)?;
                let (op, reg, level, sample) = match (class, mip) {
                    (0, _) if dim.is_multisampled() && !mip.float(at)? => {
                        (46, 0x0020_7e46, zero, std::slice::from_ref(&mip))
                    }
                    (0, _) if !dim.is_multisampled() => (45, 0x0020_7e46, mip, &[][..]),
                    (1, Undef) => (163, 0x0021_ee46, zero, &[][..]),
                    _ => return Err(bad()),
                };
                if matches!(dim, TextureDimension::Cube | TextureDimension::CubeArray) {
                    return Err(bad());
                }
                let n = dim.coordinate_mask().count_ones() as usize;
                let mut xyz = [x, y, layer, level];
                for coord in &mut xyz[n..3] {
                    if !matches!(coord, Undef) {
                        return Err(bad());
                    }
                    *coord = zero;
                }
                let coords = self.vector(&xyz, false)?;
                let dst = self.temp()?;
                let mut operands = vec![0x0010_00f2, dst];
                let status = self.feedback(&mut operands, reads_status)?;
                operands.extend([0x0010_0e46, coords]);
                index.emit(&mut operands, reg);
                let opcode = match (status, op) {
                    (None, _) => op,
                    (_, 45) => 223,
                    (_, 46) => 224,
                    _ => 225,
                };
                self.texture_instruction(
                    opcode,
                    &operands,
                    sample,
                    (class == 0).then_some(dim),
                    [ox, oy, oz],
                )?;
                Vector {
                    status,
                    index: dst,
                    mask: 15,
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
                    z,
                    r,
                    g,
                    b,
                    a,
                    Constant(15, false),
                ],
            ) => {
                let coords = self.texture_coords(self.texture(1, index)?, &[x, y, z], false)?;
                let color = self.vector(&[r, g, b, a], name.ends_with("f32"))?;
                self.emit(164, &[], |out| {
                    index.emit(out, 0x0021_e0f2);
                    out.extend(coords);
                    out.extend([0x0010_0e46, color]);
                })?;
                return Ok(None);
            }
            (
                72,
                "getDimensions",
                &[
                    Handle {
                        class: class @ (0 | 1),
                        index,
                    },
                    mip,
                ],
            ) => {
                // Both buffers and MSAA textures omit the mip. DXIL returns
                // the sample count in W, which DXBC queries separately.
                let dim = self.sig.textures.get(&(class, index.id())).copied();
                let ms = dim.is_some_and(TextureDimension::is_multisampled);
                let buffer = dim.is_none();
                if matches!(mip, Undef) != (buffer || ms) {
                    return Err(bad());
                }
                let mip = if ms { Constant(0, false) } else { mip };
                if !buffer && (mip.float(at)? || (class == 1 && mip.number(at)? != 0)) {
                    return Err(bad());
                }
                let mut mask = if let Some(dim) = dim {
                    let dimensions = match dim {
                        TextureDimension::Cube => 3,
                        TextureDimension::CubeArray => 7,
                        d => d.coordinate_mask(),
                    };
                    dimensions | if class == 0 && !ms { 8 } else { 0 }
                } else {
                    1
                };
                let dst = self.temp()?;
                let opcode = if buffer { 121 } else { 61 | (2 << 11) };
                self.packet(opcode, |words| {
                    words.extend([0x0010_0002 | (u32::from(mask) << 4), dst]);
                    if !buffer {
                        mip.source(words, at)?;
                    }
                    index.emit(words, if class == 0 { 0x0020_7e46 } else { 0x0021_ee46 });
                    Ok(())
                })?;
                if ms {
                    self.packet(111 | 0x800, |words| {
                        words.extend([0x0010_0082, dst]);
                        index.emit(words, 0x0020_7006);
                        Ok(())
                    })?;
                    mask |= 8;
                }
                Vector {
                    status: None,
                    index: dst,
                    mask,
                    float: false,
                }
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
                68 | 139,
                name,
                &[
                    Handle {
                        class: class @ (0 | 1),
                        index,
                    },
                    address,
                    byte,
                    ref tail @ ..,
                ],
            ) => {
                let mask = match (op, name, tail) {
                    (68, "bufferLoad.i32" | "bufferLoad.f32", []) => 15,
                    (139, "rawBufferLoad.i32" | "rawBufferLoad.f32", [mask, align]) => {
                        let align = align.number(at)?;
                        let mask = mask.number(at)?;
                        if !(1..=15).contains(&mask)
                            || align < 4
                            || !align.is_power_of_two()
                            || self.sig.typed_buffers.contains_key(&(class, index.id()))
                        {
                            return Err(bad());
                        }
                        mask as u8
                    }
                    _ => return Err(bad()),
                };
                if address.float(at)? {
                    return Err(bad());
                }
                let dst = self.temp()?;
                let typed = self.sig.typed_buffers.get(&(class, index.id())).copied();
                if let Some(float) = typed {
                    if !matches!(byte, Undef) || float != name.ends_with("f32") {
                        return Err(bad());
                    }
                } else {
                    self.buffer_masks.resize(dst as usize + 1, 0);
                }
                let mut operands = vec![
                    if typed.is_some() {
                        0x0010_00f2
                    } else {
                        0x0010_0012
                    },
                    dst,
                ];
                let status = self.feedback(&mut operands, reads_status)?;
                address.source(&mut operands, at)?;
                let op = match byte {
                    Undef if typed.is_some() && class == 0 => 45,
                    Undef if typed.is_some() => 163,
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
                    match (status, op) {
                        (None, _) => op,
                        (Some(_), 45) => 223,
                        (Some(_), _) => 225 + (op - 163) / 2,
                    },
                    &operands,
                    &[],
                )?;
                Vector {
                    status,
                    index: dst,
                    mask,
                    float: name.ends_with("f32"),
                }
            }
            (
                69 | 140,
                name,
                &[
                    Handle { class: 1, index },
                    address,
                    byte,
                    x,
                    y,
                    z,
                    w,
                    Constant(mask, false),
                    ref tail @ ..,
                ],
            ) => {
                match (op, name, tail) {
                    (69, "bufferStore.i32" | "bufferStore.f32", []) => {}
                    (140, "rawBufferStore.i32" | "rawBufferStore.f32", [align]) => {
                        let align = align.number(at)?;
                        if align < 4
                            || !align.is_power_of_two()
                            || self.sig.typed_buffers.contains_key(&(1, index.id()))
                        {
                            return Err(bad());
                        }
                    }
                    _ => return Err(bad()),
                }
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
                if matches!(self.sig.stage, 13 | 14) && op != 95 {
                    return self.window_id(lane, op == 93).map(Some);
                }
                self.thread_mask[(op - 93) as usize] |= 16 << lane;
                Scalar {
                    file: 32 + op - 93,
                    index: 0,
                    lane,
                    float: false,
                }
            }
            (170, _, []) if self.sig.stage == 13 && name.starts_with("getMeshPayload.") => {
                Value::Payload {
                    ty: values.payload_type(id, self.sig.payload_bytes, at)?,
                    field: None,
                }
            }
            (173, _, &[x, y, z, payload])
                if self.sig.stage == 14 && name.starts_with("dispatchMesh.") =>
            {
                self.amplify(values, [x, y, z], payload)?;
                return Ok(None);
            }
            (168 | 169 | 171 | 172, _, _) if self.sig.stage == 13 => {
                self.mesh_output(op, name, args)?;
                return Ok(None);
            }
            (110..=123 | 135 | 136, _, _) => {
                if self.waves.is_some() && !matches!(op, 111 | 112) {
                    self.defer_wave(op, id, name.ends_with("f32"), args)?
                } else {
                    self.wave(op, name, args, None)?
                }
            }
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
        // SampleGrad has 17 operands including the opcode and min-LOD clamp.
        const MAX_INTRINSIC_ARGS: usize = 17;
        match (r.code, r.args.as_slice()) {
            (19, _) => self.allocate_local(r, values).map(Some),
            (20 | 38 | 43 | 44 | 46, _) => self.shared_op(r, values, get),
            (2, &[lhs, rhs, op, ..]) => {
                let args = [get(lhs)?, get(rhs)?];
                let result = self.binary(op, args)?;
                if self.sig.stage == 14 {
                    self.track_binary_bound(op, args, result);
                }
                Ok(Some(result))
            }
            (3, &[src, ty, kind]) => self.cast(values, get(src)?, ty, kind).map(Some),
            (28, &[lhs, rhs, predicate, ..]) => {
                self.compare(predicate, [get(lhs)?, get(rhs)?]).map(Some)
            }
            (29, &[yes, no, condition]) => {
                let choices = [get(yes)?, get(no)?];
                let result = self.select([get(condition)?, choices[0], choices[1]])?;
                if self.sig.stage == 14 {
                    self.track_join(result, choices.into_iter().map(Some));
                }
                Ok(Some(result))
            }
            (26, &[src, lane]) if lane <= 4 => {
                let src = get(src)?;
                if let Value::IntegerPair { registers, carry } = src {
                    let index = *registers.get(lane as usize).ok_or_else(|| invalid(at))?;
                    let word = Self::result(index, false);
                    // DXBC emits a numeric 0/1. The second DXIL result is i1
                    // and must behave as a mask until it is explicitly cast.
                    if carry && lane == 1 {
                        return self.scalar(40, &[word], false)?.predicate(at).map(Some);
                    }
                    return Ok(Some(word));
                }
                if let Value::ConstantPair64(index) = src {
                    if lane > 1 {
                        return Err(invalid(at));
                    }
                    return self
                        .wide([0, 1].map(|part| Value::Scalar {
                            file: 0,
                            index,
                            lane: lane as u32 * 2 + part,
                            float: false,
                        }))
                        .map(Some);
                }
                let (status, index, mask, float, short) = match src {
                    Value::ShortVector {
                        status,
                        index,
                        mask,
                    } => (status, index, mask, false, true),
                    Value::Vector {
                        status,
                        index,
                        mask,
                        float,
                    } => (status, index, mask, float, false),
                    _ => return Err(invalid(at)),
                };
                if lane == 4 {
                    return Ok(Some(Value::Scalar {
                        file: 0,
                        index: status.ok_or_else(|| invalid(at))?,
                        lane: 0,
                        float: false,
                    }));
                }
                if mask & (1 << lane) == 0 {
                    return Err(invalid(at));
                }
                if let Some(mask) = self.buffer_masks.get_mut(index as usize) {
                    *mask |= 1 << lane;
                }
                let word = Value::Scalar {
                    file: 0,
                    index,
                    lane: lane as u32,
                    float,
                };
                Ok(Some(if short { self.narrow(word)? } else { word }))
            }
            (34, [_, 32768, ty, callee, args @ ..]) if args.len() <= MAX_INTRINSIC_ARGS => {
                let Value::Function {
                    id,
                    ty: declared,
                    body: None,
                } = get(*callee)?
                else {
                    return Err(invalid(at));
                };
                if *ty != declared {
                    return Err(invalid(at));
                }
                let mut parameters = [Value::Undef; MAX_INTRINSIC_ARGS];
                for (p, &v) in parameters.iter_mut().zip(args) {
                    *p = get(v)?
                }
                let parameters = &mut parameters[..args.len()];
                if !values.short_intrinsics.contains(&id) {
                    return self.call(id, values, parameters);
                }
                self.short_call(id, values, *ty, parameters)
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
    profile: super::Profile,
    records: &[Record],
    at: usize,
) -> Result<super::Program> {
    stage(parts, profile, records, None, at)
}

pub(super) fn stage(
    parts: &Parts<'_>,
    profile: super::Profile,
    records: &[Record],
    library: Option<&super::library::Entry>,
    at: usize,
) -> Result<super::Program> {
    let mut first = match library {
        Some(entry) => Values::library(records, at, entry.body, entry.count)?,
        None => Values::parse(records, at, 0, if profile.stage == 3 { 2 } else { 1 })?,
    };
    // Other library entry points may own group-shared storage. A graphics
    // entry cannot use it, so references to those pointers must stay invalid.
    if library.is_some() && profile.stage < 5 {
        first.exclude_shared();
    }
    let md = Metadata::new(records, &first.values, at)?;
    // A library can place the patch function anywhere in the module. Its
    // global references contribute to the same hull resource declarations.
    let second = if profile.stage == 3 {
        Some(if let Some(entry) = library {
            let [patch, ..] = *md.property(entry.metadata[4], 3)? else {
                return Err(invalid(at));
            };
            let Value::Function {
                body: Some(index), ..
            } = md.value(patch)?
            else {
                return Err(invalid(at));
            };
            let mut values = Values::library(records, at, index, entry.count)?;
            values.exclude_shared();
            first.globals.extend(&values.globals);
            values
        } else {
            Values::parse(records, at, 1, 2)?
        })
    } else {
        None
    };
    let mut words = vec![profile.stage << 16 | 0x51, 0];
    let mut sig = declarations::declarations(
        &mut words,
        parts,
        &md,
        profile,
        library.map(|entry| (entry, &first.globals)),
        at,
    )?;
    let sample_index = sig.sample_index;
    if let Some(hull) = sig.hull.take() {
        let second = second.ok_or_else(|| invalid(at))?;
        let (control, patch) = if library.is_some() || hull.entry == 0 {
            (first, second)
        } else {
            (second, first)
        };
        words.extend(hull.control);
        sig = function(&mut words, sig, control, records, hull.entry, false, at)?;
        words.extend(hull.patch);
        function(&mut words, sig, patch, records, hull.patch_entry, true, at)?;
    } else {
        function(
            &mut words,
            sig,
            first,
            records,
            library.map_or(0, |entry| entry.body),
            false,
            at,
        )?;
    }
    words[1] = words.len() as u32;
    Ok(super::Program {
        words,
        sample_index,
    })
}

fn function(
    words: &mut Vec<u32>,
    sig: Signatures,
    mut values: Values,
    records: &[Record],
    index: u32,
    patch: bool,
    at: usize,
) -> Result<Signatures> {
    let mut body = Body::new(sig, patch, at);
    if body.sig.stage == 14 {
        body.begin_amplification()?;
    }
    if body.sig.threads != 0 && values.names.values().any(|n| n.starts_with("dx.op.quad")) {
        body.prepare_quad_index()?;
    }
    let mut ops = records
        .iter()
        .filter(|r| r.block == 12 && r.function == Some(index));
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
    if !values.shared.is_empty() && !matches!(body.sig.stage, 5 | 13 | 14) {
        return Err(invalid(at));
    }
    for (index, &(_, len)) in values.shared.iter().enumerate() {
        words.extend([0x0400_009f, 0x0011_f000, index as u32 + 1, len * 4]);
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
    if let Some(operand) = body.coverage {
        words.extend([0x0200_005f, operand]);
    }
    for (used, file) in body.geometry_ids.into_iter().zip([11, 37]) {
        if used {
            words.extend([0x0200_005f, file << 12 | 1]);
        }
    }
    if body.temps > 0 {
        words.extend([0x0200_0068, body.temps]);
    }
    values.literals.emit(words);
    for (bank, local) in body.locals.iter().enumerate() {
        words.extend([0x0400_0069, bank as u32, local.len, local.components]);
    }
    body.finish_loads()?;
    words.extend(body.code);
    words.push(0x0100_003e);
    Ok(body.sig)
}
