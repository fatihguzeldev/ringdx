use super::{
    Device, Error, Host, Interface, InterfaceRef, Object, Process, Result, Texture2D, Value, Write,
    memory::{self, Arguments},
};
use crate::{
    direct3d::programmed::SharedToken,
    direct3d11::{CpuAccess, SamplePattern, Texture2DDesc, TextureBind, TextureUsage},
    graphics::{ImageMapping, Rect, Renderer, modern::TextureDimension},
};

pub(super) struct DcLease {
    dc: Box<dyn super::DxgiDc>,
    mapping: ImageMapping,
    full: Rect,
    discarded: bool,
}

pub(super) fn has_surface(texture: &Texture2D) -> bool {
    matches!(
        texture.dimension(),
        TextureDimension::D2 | TextureDimension::D2Ms
    ) && texture.desc().mip_levels == 1
        && texture.array_size() == 1
}

impl Process {
    pub(super) async fn dxgi_surface_call(
        &mut self,
        host: &mut impl Host,
        renderer: &mut impl Renderer,
        reference: InterfaceRef,
        (texture, index): (&Texture2D, u32),
        slot: u32,
        args: Arguments<'_>,
    ) -> Result<u64> {
        match slot {
            6 | 7 => {
                args.count(2)?;
                let iid = memory::iid(host, args[0])?;
                self.output(host, args[1], Object::Device(texture.device()), iid)?;
                Ok(0)
            }
            8 => {
                args.count(1)?;
                let (image, _) = super::dxgi_resource12::surface_image(texture, index)?;
                let desc = texture.desc();
                let words = [
                    image.width(),
                    image.height(),
                    super::textures::raw_format(desc.format)?,
                    texture.sample_count(),
                    texture.sample_pattern() as u32,
                ];
                let mut bytes = [0; 20];
                for (field, word) in bytes.chunks_exact_mut(4).zip(words) {
                    field.copy_from_slice(&word.to_le_bytes());
                }
                memory::bytes(host, args[0], &bytes)
            }
            9 => {
                args.count(2)?;
                let (_, location) = super::dxgi_resource12::surface_image(texture, index)?;
                self.dxgi_map_surface(
                    host,
                    renderer,
                    reference.id,
                    (texture, location),
                    args[0],
                    args.u32(1),
                )
                .await
            }
            10 => {
                args.count(0)?;
                self.dxgi_unmap_surface(host, reference.id)
            }
            11 => {
                args.count(2)?;
                self.dxgi_get_dc(
                    host,
                    renderer,
                    reference.id,
                    texture,
                    args.u32(0) != 0,
                    args[1],
                )
                .await
            }
            12 => {
                args.count(1)?;
                self.dxgi_release_dc(host, reference.id, args[0])
            }
            13 => self.dxgi_surface_resource(host, texture, index, args),
            _ => Err(super::NOT_IMPLEMENTED),
        }
    }

    pub(super) async fn dxgi_create_surface(
        &mut self,
        host: &mut impl Host,
        renderer: &mut impl Renderer,
        device: &Device,
        args: Arguments<'_>,
    ) -> Result<u64> {
        args.count(5)?;
        let count = args.u32(1) as usize;
        let flags = args.u32(2);
        let pointer = memory::pointer_bytes(host);
        if count == 0 || flags & !(0xf | 0x10 | 0x20 | 0x80 | 0x400) != 0 {
            return Err(Error::INVALID_CALL);
        }
        let length = count.checked_mul(pointer).ok_or(Error::INVALID_CALL)?;
        memory::validate_output(host, args[4], length)?;
        let bytes = memory::read::<20>(host, args[0])?;
        let format = super::textures::format(memory::at_u32(&bytes, 8))?;
        let samples = memory::at_u32(&bytes, 12);
        let quality = memory::at_u32(&bytes, 16);
        if samples == 0 || samples == 1 && quality != 0 {
            return Err(Error::INVALID_CALL);
        }
        let pattern = SamplePattern::from_quality(quality).ok_or(Error::INVALID_CALL)?;
        let usage = match flags & 0xf {
            0 => TextureUsage::Default,
            1 => TextureUsage::Dynamic,
            2 | 3 => TextureUsage::Staging(CpuAccess::ReadWrite),
            _ => return Err(Error::INVALID_CALL),
        };
        let bind = TextureBind(((flags & 0x10) >> 1) | (flags & 0x20) | ((flags & 0x400) >> 3));
        let desc = Texture2DDesc {
            width: memory::at_u32(&bytes, 0),
            height: memory::at_u32(&bytes, 4),
            format,
            mip_levels: 1,
            usage,
            bind,
        };
        device.dxgi_device().check_renderer(renderer)?;
        let shared = if args[3] == 0 {
            None
        } else {
            Some(SharedToken(memory::pointer(host, args[3])?))
        };
        if (flags & 0x80 != 0) != shared.is_some() || shared.is_some() && count != 1 {
            return Err(Error::INVALID_CALL);
        }

        let mut surfaces = Vec::new();
        let mut writes = Vec::new();
        surfaces
            .try_reserve_exact(count)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        writes
            .try_reserve_exact(count)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        for _ in 0..count {
            let texture = if let Some(token) = shared {
                let texture = match self.shared_textures.open_for_process(
                    device,
                    token,
                    Some(self.process_id),
                )? {
                    Some(texture) => texture,
                    None => device.open_shared_resource(
                        host.legacy_shared_resources()
                            .ok_or(Error::INVALID_ARGUMENT)?,
                        token,
                    )?,
                };
                if !has_surface(&texture)
                    || texture.desc() != desc
                    || texture.sample_count() != samples
                    || texture.sample_pattern() != pattern
                {
                    return Err(Error::INVALID_CALL);
                }
                texture
            } else if samples == 1 {
                device.create_texture_2d(desc, None)?
            } else {
                device.create_multisampled_texture_2d_with_pattern(desc, samples, 1, pattern)?
            };
            if shared.is_none() && !matches!(usage, TextureUsage::Staging(_)) {
                renderer
                    .prepare_images(std::slice::from_ref(texture.image()))
                    .await
                    .map_err(|error| device.render_error(error))?;
                device.dxgi_device().check_live()?;
            }
            surfaces.push(texture);
        }
        for (index, texture) in surfaces.into_iter().enumerate() {
            match self.export(Object::Texture2D(texture), Interface::DxgiSurface) {
                Ok(reference) => writes.push(Write {
                    address: args[4] + (index * pointer) as u64,
                    value: Value::Interface(Some(reference)),
                }),
                Err(error) => {
                    for write in writes {
                        if let Value::Interface(Some(reference)) = write.value {
                            self.release(reference)?;
                        }
                    }
                    return Err(error);
                }
            }
        }
        self.publish(host, &writes)?;
        Ok(0)
    }

    pub(super) fn dxgi_resource_residency(
        &self,
        host: &mut impl Host,
        renderer: &impl Renderer,
        device: &Device,
        args: Arguments<'_>,
    ) -> Result<u64> {
        args.count(3)?;
        let count = args.u32(2) as usize;
        let pointer = memory::pointer_bytes(host);
        let output_size = count.checked_mul(4).ok_or(Error::INVALID_ARGUMENT)?;
        let array_size = count.checked_mul(pointer).ok_or(Error::INVALID_ARGUMENT)?;
        memory::validate_output(host, args[1], output_size)?;
        let resource_pointers = memory::read_vec(host, args[0], array_size)?;
        let mut status = Vec::new();
        status
            .try_reserve_exact(output_size)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        let live = device.dxgi_device().check_renderer(renderer);
        if let Err(error) = live
            && error != crate::dxgi::Error::DEVICE_REMOVED
        {
            return Err(error.into());
        }
        for offset in (0..array_size).step_by(pointer) {
            let object = self.get(
                host,
                memory::at_pointer(host, &resource_pointers, offset),
                Interface::Unknown,
            )?;
            let (owner, resident) = match object {
                Object::Texture2D(texture) => (
                    texture.device(),
                    texture
                        .storage
                        .levels()
                        .iter()
                        .all(|image| renderer.image_resident(image)),
                ),
                Object::Texture3D(texture) => (
                    texture.device(),
                    texture
                        .1
                        .levels
                        .iter()
                        .all(|image| renderer.image_resident(image)),
                ),
                Object::Buffer(buffer) => (
                    buffer.device(),
                    renderer.modern_buffer_resident(&buffer.1.memory),
                ),
                _ => return Err(Error::INVALID_ARGUMENT),
            };
            if !device.same_object(&owner) {
                return Err(Error::INVALID_ARGUMENT);
            }
            let residency = if resident && live.is_ok() { 1u32 } else { 2 };
            status.extend_from_slice(&residency.to_le_bytes());
        }
        memory::bytes(host, args[1], &status)?;
        live.map_err(Into::into).map(|_| 0)
    }

    async fn dxgi_get_dc(
        &mut self,
        host: &mut impl Host,
        renderer: &mut impl Renderer,
        resource: u64,
        texture: &Texture2D,
        discard: bool,
        output: u64,
    ) -> Result<u64> {
        let pointer = memory::pointer_bytes(host);
        memory::validate_output(host, output, pointer)?;
        if !host.dxgi_gdi_available() {
            return Err(crate::dxgi::Error::UNSUPPORTED.into());
        }
        if self.dxgi_dcs.contains_key(&resource)
            || !texture.is_gdi_compatible()
            || texture.image().leased()
        {
            return Err(Error::INVALID_CALL);
        }
        texture.check_keyed_access(true)?;
        self.dxgi_dcs
            .try_reserve(1)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        let device = texture.device();
        let image = texture.image();
        device.dxgi_device().check_renderer(renderer)?;
        if discard {
            device.immediate_context().flush(renderer)?;
        } else if !image.cpu_is_current() {
            renderer
                .synchronize_image(image)
                .await
                .map_err(|err| device.render_error(err))?;
            device.dxgi_device().check_live()?;
        }
        let full = image.bounds();
        let mapping = image
            .lock_region(full, discard)
            .map_err(super::super::texture::image_error)?;
        let dc = host.open_dxgi_dc(
            mapping.bytes(),
            [image.width(), image.height()],
            image.pitch(),
            image.format(),
            discard,
        )?;
        device.dxgi_device().check_live()?;
        memory::span(host, dc.handle(), 1)?;
        memory::bytes(host, output, &dc.handle().to_le_bytes()[..pointer])?;
        self.dxgi_dcs.insert(
            resource,
            DcLease {
                dc,
                mapping,
                full,
                discarded: discard,
            },
        );
        Ok(0)
    }

    fn dxgi_release_dc(&mut self, host: &impl Host, resource: u64, dirty: u64) -> Result<u64> {
        let full = self
            .dxgi_dcs
            .get(&resource)
            .ok_or(Error::INVALID_CALL)?
            .full;
        let hint = if dirty == 0 {
            None
        } else {
            damage(memory::read(host, dirty)?, full)?
        };
        let DcLease {
            dc,
            mut mapping,
            discarded,
            ..
        } = self.dxgi_dcs.remove(&resource).unwrap();
        let tracked = dc.close(mapping.bytes_mut())?;
        let rect = match tracked {
            _ if discarded => Some(full),
            None => Some(full),
            Some(rect) => {
                let tracked = intersect(rect, full)?;
                match (tracked, hint) {
                    (Some(a), Some(b)) => Some(Rect {
                        left: a.left.min(b.left),
                        top: a.top.min(b.top),
                        right: a.right.max(b.right),
                        bottom: a.bottom.max(b.bottom),
                    }),
                    (a, b) => a.or(b),
                }
            }
        };
        if let Some(rect) = rect {
            mapping
                .commit_rect(rect)
                .map_err(super::super::texture::image_error)?;
        }
        Ok(0)
    }
}

fn damage(bytes: [u8; 16], bounds: Rect) -> Result<Option<Rect>> {
    let coordinate = |offset| (memory::at_u32(&bytes, offset) as i32).max(0) as u32;
    intersect(
        Rect {
            left: coordinate(0),
            top: coordinate(4),
            right: coordinate(8),
            bottom: coordinate(12),
        },
        bounds,
    )
}

fn intersect(rect: Rect, bounds: Rect) -> Result<Option<Rect>> {
    if rect.left > rect.right || rect.top > rect.bottom {
        return Err(Error::INVALID_CALL);
    }
    let rect = Rect {
        left: rect.left.max(bounds.left),
        top: rect.top.max(bounds.top),
        right: rect.right.min(bounds.right),
        bottom: rect.bottom.min(bounds.bottom),
    };
    Ok((rect.left < rect.right && rect.top < rect.bottom).then_some(rect))
}
