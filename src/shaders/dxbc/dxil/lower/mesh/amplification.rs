//! One parent group publishes its child grid and payload exactly once.
//! Prove a bound on fanout before allocating GPU output slices.
use super::super::super::values::Address;
use super::*;

#[derive(Clone, Copy)]
pub(in crate::shaders::dxbc::dxil) struct Bound {
    axis: Option<usize>,
    offset: u32,
}

#[derive(Clone, Copy)]
pub(in crate::shaders::dxbc::dxil) struct Fanout([Option<Bound>; 3]);

pub(crate) struct Amplification {
    pub resources: Vec<MeshResource>,
    pub compute: std::rc::Rc<ComputeShader>,
    pub stride: u32,
    fanout: Fanout,
}

impl Amplification {
    pub(crate) fn indirect_capacity(&self) -> Option<u32> {
        // When both grids are opaque, only schedule the proved fixed bounds.
        self.fanout.0.iter().try_fold(1u32, |total, bound| {
            let Bound { axis: None, offset } = (*bound)? else {
                return None;
            };
            let n = total.checked_mul(offset)?;
            (offset <= 65535 && n <= 1 << 22).then_some(n)
        })
    }

    pub(crate) fn capacity(&self, groups: [u32; 3]) -> u32 {
        // The GPU validates the child grid before its scan. Unknown axes
        // can occupy the entire legal range, including multiple windows.
        self.fanout.0.iter().fold(1u32, |total, b| {
            let n = b.map_or(65535, |b| {
                let last = b.axis.map_or(0, |i| groups[i].saturating_sub(1));
                last.saturating_add(b.offset).min(65535)
            });
            total.saturating_mul(n).min(1 << 22)
        })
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
            mesh_workgroup: workgroup,
            threads: workgroup.into_iter().product(),
            payload_bytes,
            ..resources::declare(&md, resources, &mut words, 0, 1, at)?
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
            } => self.group_bounds.get(&index).copied(),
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
            self.group_bounds.insert(index, Bound { axis, offset });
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

    // A conditional result needs a proof for every incoming value. Missing
    // loop-carried inputs and uncapped GPU reads leave the result unknown.
    pub(in crate::shaders::dxbc::dxil::lower) fn track_join(
        &mut self,
        result: Value,
        mut alternatives: impl Iterator<Item = Option<Value>>,
    ) {
        let limit = alternatives.try_fold(0, |limit, value| {
            let bound = self.bound(value?)?;
            bound.axis.is_none().then_some(limit.max(bound.offset))
        });
        if let Some(limit) = limit {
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
        self.sig.amplification = Some(Fanout(dims.map(|d| self.bound(d))));
        let linear = self.group_linear();
        let base = self.binary(
            2,
            [
                linear,
                uint(16 + self.sig.payload_bytes.next_multiple_of(16)),
            ],
        )?;
        self.code.push(0x0100_18be);
        let lane = Value::Scalar {
            file: 36,
            index: 0,
            lane: 0,
            float: false,
        };
        self.instruction(31, &[], &[lane])?;
        for (i, v) in dims.into_iter().enumerate() {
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
