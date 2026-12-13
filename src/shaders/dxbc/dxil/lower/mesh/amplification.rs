//! One parent group publishes its child grid and payload exactly once.
//! Prove a bound on fanout before allocating GPU output slices.
use super::super::super::values::Address;
use super::super::ShaderError;
use super::*;

#[derive(Clone, Copy)]
pub(in crate::shaders::dxbc::dxil) struct Bound {
    axis: Option<usize>,
    offset: u32,
}

#[derive(Clone, Copy)]
pub(in crate::shaders::dxbc::dxil) struct Fanout([Bound; 3]);

pub(crate) struct Amplification {
    pub resources: Vec<MeshResource>,
    pub compute: std::rc::Rc<ComputeShader>,
    pub stride: u32,
    fanout: Fanout,
}

impl Amplification {
    pub(crate) fn indirect_capacity(&self) -> Option<u32> {
        // An uncapped dependence on a GPU-provided axis has no practical
        // fixed schedule for every legal grid. Require a proved bound.
        if self.fanout.0.iter().any(|b| b.axis.is_some()) {
            return None;
        }
        self.capacity([1; 3])
    }

    pub(crate) fn capacity(&self, groups: [u32; 3]) -> Option<u32> {
        let mut total = 1u32;
        for b in self.fanout.0 {
            let last = b.axis.map_or(0, |i| groups[i].saturating_sub(1));
            let n = last.checked_add(b.offset)?;
            if n > 65535 {
                return None;
            }
            total = total.checked_mul(n)?;
        }
        (total <= 1 << 22).then_some(total)
    }

    pub(crate) fn parse(bytes: &[u8], payload_bytes: u32) -> Result<Self> {
        let parts = Parts::parse(bytes)?;
        let (chunk, b"DXIL") = parts.program.ok_or_else(|| invalid(0))? else {
            return Err(invalid(0));
        };
        let at = chunk.offset;
        let bad = || invalid(at);
        let (
            Profile {
                stage: 14,
                minor: 5,
            },
            records,
        ) = super::super::super::decode(chunk)?
        else {
            return Err(bad());
        };
        Self::lower(&parts, &records, at, payload_bytes)
    }

    fn lower(parts: &Parts<'_>, records: &[Record], at: usize, payload_bytes: u32) -> Result<Self> {
        let bad = || invalid(at);
        let values = Values::parse(records, at, 0, 1)?;
        let md = Metadata::new(records, &values.values, at)?;
        let [0, resources, props] = entry(&md, "as", at)? else {
            return Err(bad());
        };
        let [dims, payload] = *md.property(props, 10)? else {
            return Err(bad());
        };
        if md.number(payload)? != payload_bytes
            || payload_bytes == 0
            || payload_bytes > 16384
            || !parts.input_signature()?.is_empty()
            || !parts.output_signature()?.is_empty()
        {
            return Err(bad());
        }
        let (workgroup, mut words) = prologue(&md, dims, 1, 1, at)?;
        let sig = Signatures {
            stage: 14,
            mesh_resources: resources::declare(&md, resources, &mut words, 0, 1, at)?,
            mesh_workgroup: workgroup,
            threads: workgroup.into_iter().product(),
            payload_bytes,
            ..Default::default()
        };
        let sig = function(&mut words, sig, values, records, 0, false, at)?;
        let fanout = sig.amplification.ok_or_else(bad)?;
        Ok(Self {
            resources: sig.mesh_resources,
            compute: std::rc::Rc::new(compile(words, at)?),
            stride: 16 + payload_bytes.next_multiple_of(16),
            fanout,
        })
    }
}

impl Body {
    fn bound(&self, v: Value) -> Option<Bound> {
        match v {
            Value::Constant(offset, false) => Some(Bound { axis: None, offset }),
            Value::Scalar {
                file: 33,
                lane: lane @ 0..=2,
                ..
            } => Some(Bound {
                axis: Some(lane as usize),
                offset: 0,
            }),
            Value::Scalar {
                file: 0,
                index,
                lane: 0,
                float: false,
            } => self
                .group_offsets
                .iter()
                .find(|(id, _)| *id == index)
                .map(|(_, b)| *b),
            _ => None,
        }
    }

    pub(in crate::shaders::dxbc::dxil::lower) fn track_bound(
        &mut self,
        value: Value,
        axis: Option<usize>,
        offset: u32,
    ) {
        if let Value::Scalar {
            file: 0,
            index,
            lane: 0,
            float: false,
        } = value
        {
            self.group_offsets.push((index, Bound { axis, offset }));
        }
    }

    // Unsigned min and bitwise AND are both bounded by either operand.
    // Prefer an input-independent cap so indirect dispatch can reuse it.
    pub(in crate::shaders::dxbc::dxil::lower) fn track_cap(
        &mut self,
        args: &[Value],
        result: Value,
    ) {
        if let Some(limit) = args
            .iter()
            .filter_map(|&v| self.bound(v))
            .filter(|b| b.axis.is_none())
            .map(|b| b.offset)
            .min()
        {
            self.track_bound(result, None, limit);
        }
    }

    pub(in crate::shaders::dxbc::dxil::lower) fn track_group_offset(
        &mut self,
        args: [Value; 2],
        result: Value,
    ) {
        if let [Some(a), Some(b)] = args.map(|v| self.bound(v))
            && (a.axis.is_none() || b.axis.is_none())
            && let Some(offset) = a.offset.checked_add(b.offset)
        {
            self.track_bound(result, a.axis.or(b.axis), offset);
        }
    }

    pub(in crate::shaders::dxbc::dxil::lower) fn amplify(
        &mut self,
        values: &Values,
        dims: [Value; 3],
        payload: Value,
    ) -> Result<()> {
        let at = self.at;
        let bad = || invalid(at);
        let Value::Shared {
            slot,
            address: Address::Array,
            ..
        } = payload
        else {
            return Err(bad());
        };
        let (ty, len) = values.shared[slot as usize - 1];
        if len * 4 != self.sig.payload_bytes
            || values.record_layout(ty, at)?.1 != len
            || self.sig.amplification.is_some()
        {
            return Err(bad());
        }
        let [Some(x), Some(y), Some(z)] = dims.map(|d| self.bound(d)) else {
            return Err(ShaderError::unsupported(
                at,
                "unbounded mesh dispatch dimensions",
            ));
        };
        self.sig.amplification = Some(Fanout([x, y, z]));
        let linear = self.group_linear();
        let base = self.binary(
            2,
            [
                linear,
                uint(16 + self.sig.payload_bytes.next_multiple_of(16)),
            ],
        )?;
        let xy = self.binary(2, [dims[0], dims[1]])?;
        let n = self.binary(2, [xy, dims[2]])?;
        self.code.push(0x0100_18be);
        let lane = Value::Scalar {
            file: 36,
            index: 0,
            lane: 0,
            float: false,
        };
        self.instruction(31, &[], &[lane])?;
        for (i, v) in dims.into_iter().chain([n]).enumerate() {
            let address = self.binary(0, [base, uint(4 * i as u32)])?;
            self.mesh_store(0, address, v)?;
        }
        self.code.push(0x0100_0015);
        // Stride through shared words in the shader. Unrolling the 16 KiB
        // limit for a one-lane group would exhaust temporary registers.
        let payload_base = self.binary(0, [base, uint(16)])?;
        let cursor = self.temp()?;
        self.instruction(54, &[0x0010_0012, cursor], &[lane])?;
        let i = Self::result(cursor, false);
        self.code.push(0x0100_0030); // loop
        let active = self.compare(36, [i, uint(len)])?;
        self.instruction(3, &[], &[active])?; // breakc_z
        let byte = self.binary(2, [i, uint(4)])?;
        let value = self.shared_load(slot, byte, false)?;
        let dst = self.binary(0, [payload_base, byte])?;
        self.mesh_store(0, dst, value)?;
        self.instruction(30, &[0x0010_0012, cursor], &[i, uint(self.sig.threads)])?;
        self.code.push(0x0100_0016); // endloop
        Ok(())
    }
}

#[test]
fn mesh_payload_copy_uses_constant_shader_space_for_sixteen_kib() {
    let bytes = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/support/dxil/payload.as.dxil"
    ));
    let small = Amplification::parse(bytes, 8).unwrap();
    let parts = Parts::parse(bytes).unwrap();
    let (chunk, _) = parts.program.unwrap();
    let (_, mut records) = super::super::super::decode(chunk).unwrap();
    // Grow the fixture's two-u32 payload and its sign-rotated size metadata.
    let payload = records
        .iter_mut()
        .find(|r| r.block == 17 && r.code == 20 && matches!(&r.args[..], [0, a, b] if a == b))
        .unwrap();
    payload.args.resize(4097, payload.args[1]);
    let size = records
        .iter_mut()
        .find(|r| r.block == 11 && r.code == 4 && r.args == [8 << 1])
        .unwrap();
    size.args[0] = 16384 << 1;
    let large = Amplification::lower(&parts, &records, chunk.offset, 16384).unwrap();
    assert_eq!(large.stride, 16400);
    assert!(large.compute.source().len() < small.compute.source().len() + 256);
    let shader = naga::front::wgsl::parse_str(large.compute.source()).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&shader)
    .unwrap();
}
