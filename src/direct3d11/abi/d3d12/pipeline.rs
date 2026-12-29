//! Convert pointer-sized PSO layouts and root methods to typed D3D12 state.
use super::*;
use api::root::{self, Kind, Pipeline, Signature};

pub(super) fn bytecode(h: &impl Host, p: u64, len: u64) -> Result<Vec<u8>> {
    if len > crate::shaders::dxbc::MAX_CONTAINER_BYTES as u64 {
        return Err(Error::UNSUPPORTED);
    }
    memory::read_vec(h, p, len as usize)
}

impl Process {
    pub(super) fn root12(&self, h: &impl Host, d: &api::Device, ptr: u64) -> Result<Rc<Signature>> {
        let Object::Root(root) = self.explicit_object(h, ptr, Interface::RootSignature12)? else {
            return Err(Error::INVALID_ARGUMENT);
        };
        if !root.device.same_object(d) {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(root.value.clone())
    }

    pub(super) fn pipeline_root12(
        &self,
        h: &impl Host,
        device: &api::Device,
        ptr: u64,
        serialized: Option<&[u8]>,
        shader: &[u8],
    ) -> Result<Rc<Signature>> {
        if let Some(desc) = serialized {
            let address = memory::at_pointer(h, desc, 0);
            let size = memory::at_pointer(h, desc, memory::pointer_bytes(h));
            let bytes = bytecode(h, address, size)?;
            Ok(Signature::parse(device, &bytes)?)
        } else if ptr != 0 {
            self.root12(h, device, ptr)
        } else {
            Ok(Signature::parse(device, shader)?)
        }
    }

    fn pipeline12(&self, h: &impl Host, d: &api::Device, ptr: u64) -> Result<Rc<Pipeline>> {
        let Object::Pipeline(pipeline) =
            self.explicit_object(h, ptr, Interface::PipelineState12)?
        else {
            return Err(Error::INVALID_ARGUMENT);
        };
        if !pipeline.device.same_object(d) {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(pipeline.value.pipeline())
    }

    pub(super) fn create_compute12(
        &mut self,
        h: &mut impl Host,
        d: api::Device,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        d.check_live()?;
        if slot == 16 {
            if a.u32(0) > 1 {
                return Err(Error::INVALID_ARGUMENT);
            }
            let root = Signature::parse(&d, &bytecode(h, a[1], a[2])?)?;
            return self.publish12(h, a[3], a[4], Object::Root(Child::new(d, root)));
        }
        let width = memory::pointer_bytes(h);
        let desc = memory::read_vec(h, a[0], width * 7)?;
        self.compute_descriptor12(h, d, a, &desc, None)
    }

    pub(super) fn compute_descriptor12(
        &mut self,
        h: &mut impl Host,
        d: api::Device,
        a: Arguments<'_>,
        desc: &[u8],
        serialized: Option<&[u8]>,
    ) -> Result<u64> {
        let width = memory::pointer_bytes(h);
        let field = |index| memory::at_pointer(h, desc, index * width);
        if memory::at_u32(desc, 3 * width) > 1 {
            return Err(Error::INVALID_ARGUMENT);
        }
        if memory::at_u32(desc, 6 * width) != 0 {
            return Err(Error::UNSUPPORTED);
        }
        let code = bytecode(h, field(1), field(2))?;
        let root = self.pipeline_root12(h, &d, field(0), serialized, &code)?;
        let pipeline = self.explicit.cache.link(
            h,
            &d,
            root,
            cache::Source::Compute(&code),
            Some(&desc[4 * width..6 * width]),
        )?;
        self.publish12(h, a[1], a[2], Object::Pipeline(Child::new(d, pipeline)))
    }

    pub(super) fn initial_pipeline12(
        &self,
        h: &impl Host,
        d: &api::Device,
        kind: api::QueueType,
        ptr: u64,
    ) -> Result<root::State> {
        let mut state = root::State::default();
        if ptr != 0 {
            state.pipeline(kind, self.pipeline12(h, d, ptr)?)?;
        }
        Ok(state)
    }

    pub(super) fn bind_root12(
        &self,
        h: &impl Host,
        device: &api::Device,
        state: &mut root::State,
        kind: api::QueueType,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<()> {
        let index = a.u32(0);
        if slot == 84 {
            return Ok(state.pipeline(kind, self.program12(h, device, a[0])?)?);
        }
        if slot == 25 {
            return Ok(state.pipeline(kind, self.pipeline12(h, device, a[0])?)?);
        }
        let graphics = slot.is_multiple_of(2);
        let state = if graphics {
            if !matches!(kind, api::QueueType::Direct | api::QueueType::Bundle) {
                return Err(Error::INVALID_ARGUMENT);
            }
            &mut state.graphics
        } else {
            if !matches!(kind, api::QueueType::Direct | api::QueueType::Compute) {
                return Err(Error::INVALID_ARGUMENT);
            }
            &mut state.compute
        };
        match slot - u32::from(graphics) {
            29 => state.signature(
                (a[0] != 0)
                    .then(|| self.root12(h, device, a[0]))
                    .transpose()?,
            ),
            33 => state.constants(index, a.u32(2), &a.u32(1).to_le_bytes())?,
            35 => {
                let n = a.u32(1);
                if n > 64 {
                    return Err(Error::INVALID_ARGUMENT);
                }
                if n != 0 {
                    let bytes = memory::read_vec(h, a[2], n as usize * 4)?;
                    state.constants(index, a.u32(3), &bytes)?;
                }
            }
            37 => state.descriptor(device, index, Kind::Cbv, a[1])?,
            39 => state.descriptor(device, index, Kind::Srv, a[1])?,
            41 => state.descriptor(device, index, Kind::Uav, a[1])?,
            _ => return Err(Error::UNSUPPORTED),
        }
        Ok(())
    }
}
