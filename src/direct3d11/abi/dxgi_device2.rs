use super::{
    Device, Error, Host, Interface, Object, Process, Result,
    memory::{self, Arguments},
};
use crate::{
    direct3d11::{OfferPriority, OfferResource},
    graphics::Renderer,
};

impl Process {
    /// Apply host budget pressure at a renderer scheduling boundary.
    pub fn discard_offered_dxgi_resources(
        &self,
        renderer: &mut impl Renderer,
        adapter: &crate::dxgi::Adapter,
        bytes: u64,
    ) -> Result<u64> {
        self.shared_textures
            .offers
            .discard(renderer, bytes, Some(adapter))
    }

    pub(super) async fn dxgi_device2_call(
        &mut self,
        host: &mut impl Host,
        renderer: &mut impl Renderer,
        device: &Device,
        slot: u32,
        args: Arguments<'_>,
    ) -> Result<u64> {
        match slot {
            14 | 15 => {
                args.count(3)?;
                let count = args.u32(0) as usize;
                if count == 0 {
                    return Err(Error::INVALID_ARGUMENT);
                }
                let resources = self.offer_array(host, count, args[1])?;
                if slot == 14 {
                    let priority =
                        OfferPriority::from_raw(args.u32(2)).ok_or(Error::INVALID_ARGUMENT)?;
                    self.shared_textures
                        .offer_resources(device, renderer, &resources, priority)?;
                } else {
                    let size = count.checked_mul(4).ok_or(Error::INVALID_ARGUMENT)?;
                    let mut bytes = Vec::new();
                    if args[2] != 0 {
                        memory::validate_output(host, args[2], size)?;
                        bytes
                            .try_reserve_exact(size)
                            .map_err(|_| Error::OUT_OF_MEMORY)?;
                    }
                    let reclaim = self
                        .shared_textures
                        .offers
                        .prepare_reclaim(device, &resources)?;
                    reclaim.restore(device, renderer).await?;
                    if args[2] != 0 {
                        for discarded in reclaim.discarded() {
                            bytes.extend_from_slice(&u32::from(discarded).to_le_bytes());
                        }
                        memory::bytes(host, args[2], &bytes)?;
                    }
                    reclaim.commit();
                }
                Ok(0)
            }
            16 => {
                args.count(1)?;
                device.dxgi_device().check_renderer(renderer)?;
                let event = host.dxgi_retain_queue_event(args[0])?;
                device.immediate_context().flush(renderer)?;
                if let Some(receipt) = renderer
                    .blit_completion()
                    .map_err(|err| device.render_error(err))?
                {
                    let lifetime = device.dxgi_device().backend().cloned();
                    receipt.on_complete(move || {
                        if lifetime.as_ref().is_none_or(|loss| !loss.is_lost()) {
                            event();
                        }
                    });
                } else {
                    event();
                }
                Ok(0)
            }
            _ => Err(super::NOT_IMPLEMENTED),
        }
    }

    fn offer_array(
        &self,
        host: &impl Host,
        count: usize,
        address: u64,
    ) -> Result<Vec<OfferResource>> {
        let pointer = memory::pointer_bytes(host);
        let len = count.checked_mul(pointer).ok_or(Error::INVALID_ARGUMENT)?;
        let bytes = memory::read_vec(host, address, len)?;
        let mut resources = Vec::new();
        resources
            .try_reserve_exact(count)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        for offset in (0..len).step_by(pointer) {
            let resource = self
                .get(
                    host,
                    memory::at_pointer(host, &bytes, offset),
                    Interface::DxgiResource,
                )
                .map_err(|_| Error::INVALID_ARGUMENT)?;
            resources.push(match resource {
                Object::Buffer(buffer) => OfferResource::Buffer(buffer),
                Object::Texture2D(texture) => OfferResource::Texture2D(texture),
                Object::Texture3D(texture) => OfferResource::Texture3D(texture),
                _ => return Err(Error::INVALID_ARGUMENT),
            });
        }
        Ok(resources)
    }
}
