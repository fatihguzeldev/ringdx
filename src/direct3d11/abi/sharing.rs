use super::{
    Device, Error, Host, Object, Process, Result,
    memory::{self, Arguments},
};
use crate::direct3d::programmed::SharedToken;

impl Process {
    pub(super) fn open_shared_resource(
        &mut self,
        host: &mut impl Host,
        device: &Device,
        args: Arguments<'_>,
    ) -> Result<u64> {
        args.count(3)?;
        let iid = memory::iid(host, args[1])?;
        memory::validate_output(host, args[2], memory::pointer_bytes(host))?;
        let resources = host
            .legacy_shared_resources()
            .ok_or(Error::INVALID_ARGUMENT)?;
        let texture = device.open_shared_resource(resources, SharedToken(args[0]))?;
        self.output(host, args[2], Object::Texture2D(texture), iid)?;
        Ok(0)
    }
}
