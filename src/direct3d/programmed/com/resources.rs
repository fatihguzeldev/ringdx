use super::super::resources::SurfaceParent;
use super::*;

impl Objects {
    pub fn swap_chain_display_mode(&self, chain: ObjectId) -> Result<abi::DisplayModeEx> {
        if !matches!(
            chain.interface,
            Interface::SwapChain9 | Interface::SwapChain9Ex
        ) {
            return Err(Error::INVALID_CALL);
        }
        let entry = self.entry(chain)?;
        let d = self.device(entry.parent.ok_or(Error::INVALID_CALL)?)?;
        match &entry.object {
            Object::Chain(extra) => d.validate(extra.life())?,
            Object::ImplicitChain { .. } => (),
            _ => return Err(Error::INVALID_CALL),
        }
        d.factory().display_mode(d.creation_parameters().adapter)
    }
    pub fn swap_chain_display_mode_ex(
        &self,
        chain: ObjectId,
        bytes: &mut [u8],
        rotation: Option<&mut u32>,
    ) -> Result<()> {
        if chain.interface != Interface::SwapChain9Ex {
            return Err(Error::INVALID_CALL);
        }
        self.swap_chain_display_mode(chain)?
            .write_ex(Some(bytes), rotation)
    }

    /// PreLoad is a best-effort hint with no native HRESULT. A valid call can
    /// leave a busy or unaffordable resource for the draw that actually uses it.
    pub fn preload(
        &self,
        id: ObjectId,
        renderer: &mut impl crate::graphics::Renderer,
    ) -> Result<()> {
        let object = &self.entry(id)?.object;
        let texture = match object {
            Object::Texture(t) => t,
            Object::Mono(_) => return Ok(()),
            Object::Surface(s) if id.interface == Interface::Surface9 => {
                if s.pool() != Pool::Managed {
                    return Ok(());
                }
                if let Some(SurfaceParent::Texture(t)) = s.parent.as_deref() {
                    t
                } else {
                    if !s.image().leased() && !renderer.image_resident(s.image()) {
                        let _ = renderer.preload(s.image());
                    }
                    return Ok(());
                }
            }
            Object::Buffer(b) => {
                if b.pool() == Pool::Managed
                    && let Ok(bytes) = b.snapshot()
                {
                    let _ = renderer.preload_buffer(&bytes);
                }
                return Ok(());
            }
            _ => return Err(Error::INVALID_CALL),
        };
        if texture.pool() == Pool::Managed {
            for level in texture.levels.iter().skip(texture.lod() as usize).flatten() {
                let img = level.image();
                if !img.leased() && !renderer.image_resident(img) && renderer.preload(img).is_err()
                {
                    break;
                }
            }
        }
        Ok(())
    }

    pub fn private_data(&self, id: ObjectId) -> Result<ResourcePrivateData> {
        use super::super::private_data::View;
        let (life, view) = match &self.entry(id)?.object {
            Object::Texture(t) => (t.life(), View::Resource),
            Object::Buffer(b) => (b.life(), View::Resource),
            Object::Surface(s) => (s.life(), View::Surface(s.id())),
            Object::Volume(level) => (self.volume(id)?.0.life(), View::Volume(*level)),
            Object::Mono(m) => (
                m.backing.life(),
                if id.interface == Interface::Surface9 {
                    View::Surface(id.instance)
                } else {
                    View::Resource
                },
            ),
            _ => return Err(Error::INVALID_CALL),
        };
        Ok(ResourcePrivateData::new(
            life.private.get_or_init(Default::default),
            view,
        ))
    }

    fn priority_cell(&self, id: ObjectId) -> Result<Option<&std::cell::Cell<u32>>> {
        let life = match &self.entry(id)?.object {
            Object::Texture(t) => t.life(),
            Object::Buffer(b) => b.life(),
            Object::Surface(s) if id.interface == Interface::Surface9 => s.life(),
            Object::Mono(m) => m.backing.life(),
            _ => return Err(Error::INVALID_CALL),
        };
        let version = self.device(self.owning_device(id)?)?.version();
        let eligible = if version == Version::D3d9Ex {
            Pool::Default
        } else {
            Pool::Managed
        };
        Ok((life.pool == eligible).then(|| {
            life.shared
                .get()
                .map_or(&life.priority, |backing| &backing.priority)
        }))
    }

    pub fn resource_priority(&self, id: ObjectId) -> Result<u32> {
        Ok(self.priority_cell(id)?.map_or(0, std::cell::Cell::get))
    }

    pub fn set_resource_priority(&self, id: ObjectId, value: u32) -> Result<u32> {
        Ok(self
            .priority_cell(id)?
            .map_or(0, |priority| priority.replace(value)))
    }

    fn chain_interface(v: Version) -> Interface {
        match v {
            Version::D3d8 => Interface::SwapChain8,
            Version::D3d9 => Interface::SwapChain9,
            Version::D3d9Ex => Interface::SwapChain9Ex,
        }
    }
    fn additional(&mut self, device: ObjectId, chain: SwapChain) -> Result<ObjectId> {
        let interface = Self::chain_interface(self.device(device)?.version());
        self.child(
            device,
            chain.id(),
            interface,
            Object::Chain(chain.reference(true)),
        )
    }
    pub fn create_additional_chain(
        &mut self,
        device: ObjectId,
        params: PresentationParameters,
    ) -> Result<ObjectId> {
        let chain = self
            .device_mut(device)?
            .create_additional_swap_chain(params)?;
        self.additional(device, chain)
    }
    pub fn swap_chain(&mut self, device: ObjectId, index: usize) -> Result<ObjectId> {
        let d = self.device(device)?;
        if index == 0 {
            let interface = Self::chain_interface(d.version());
            let back = d.back_buffer(0)?;
            self.child(
                device,
                device.device,
                interface,
                Object::ImplicitChain { _back_buffer: back },
            )
        } else {
            let chain = d.additional_swap_chain(index - 1)?;
            self.additional(device, chain)
        }
    }
    fn surface_child(&mut self, parent: ObjectId, surface: Surface) -> Result<ObjectId> {
        let d = self.owning_device(parent)?;
        let interface = if self.device(d)?.version() == Version::D3d8 {
            Interface::Surface8
        } else {
            Interface::Surface9
        };
        let id = ObjectId {
            device: d.device,
            instance: surface.life().id,
            subresource: surface.id(),
            interface,
        };
        self.add(id, Some(parent), Object::Surface(surface))
    }
    pub fn back_buffer(&mut self, chain: ObjectId, index: u32) -> Result<ObjectId> {
        let e = self.entry(chain)?;
        let surface = match &e.object {
            Object::Chain(c) => c.back_buffer(index)?,
            Object::ImplicitChain { .. } => self
                .device(e.parent.ok_or(Error::INVALID_CALL)?)?
                .back_buffer(index)?,
            _ => return Err(Error::INVALID_CALL),
        };
        self.surface_child(chain, surface)
    }
    pub fn device_back_buffer(
        &mut self,
        device: ObjectId,
        chain: usize,
        index: u32,
    ) -> Result<ObjectId> {
        let c = self.swap_chain(device, chain)?;
        let out = self.back_buffer(c, index);
        self.release(c)?;
        out
    }
    pub fn container(&mut self, id: ObjectId, iid: &[u8; 16]) -> Result<ObjectId> {
        let e = self.entry(id)?;
        if !matches!(
            id.interface,
            Interface::Surface8 | Interface::Surface9 | Interface::Volume8 | Interface::Volume9
        ) {
            return Err(Error::INVALID_CALL);
        }
        let p = e.parent.ok_or(Error::INVALID_CALL)?;
        self.query_interface(p, iid)
    }
    /// A level surface keeps its logical texture/chain alive even after the application has
    /// released its own container pointer and the surface is held only by device state.
    pub fn export_surface(&mut self, device: ObjectId, surface: Surface) -> Result<ObjectId> {
        let d = self.device(device)?;
        if surface.life().owner != d.id() {
            return Err(Error::INVALID_CALL);
        }
        let parent = match surface.parent.as_deref() {
            Some(SurfaceParent::Texture(t)) => {
                Some(self.export_texture(device, t.reference(true))?)
            }
            Some(SurfaceParent::Additional(c)) => Some(self.additional(device, c.clone())?),
            None if d
                .chain
                .buffers
                .iter()
                .any(|b| b.life().id == surface.life().id) =>
            {
                Some(self.swap_chain(device, 0)?)
            }
            None => None,
        };
        let out = self.surface_child(parent.unwrap_or(device), surface);
        if let Some(p) = parent {
            self.release(p)?;
        }
        out
    }
    pub fn surface(&self, id: ObjectId) -> Result<&Surface> {
        match &self.entry(id)?.object {
            Object::Surface(s) => Ok(s),
            _ => Err(Error::INVALID_CALL),
        }
    }
    pub fn export_buffer(&mut self, device: ObjectId, buffer: Buffer) -> Result<ObjectId> {
        let d = self.device(device)?;
        if buffer.owner_id() != d.id() {
            return Err(Error::INVALID_CALL);
        }
        let interface = match (
            d.version() == Version::D3d8,
            buffer.kind() == BufferKind::Vertex,
        ) {
            (true, true) => Interface::VertexBuffer8,
            (true, false) => Interface::IndexBuffer8,
            (false, true) => Interface::VertexBuffer9,
            (false, false) => Interface::IndexBuffer9,
        };
        self.child(
            device,
            buffer.id(),
            interface,
            Object::Buffer(buffer.exposed()),
        )
    }
    pub fn buffer(&self, id: ObjectId) -> Result<&Buffer> {
        match &self.entry(id)?.object {
            Object::Buffer(b) => Ok(b),
            _ => Err(Error::INVALID_CALL),
        }
    }
    pub fn export_texture(&mut self, device: ObjectId, texture: Texture) -> Result<ObjectId> {
        let d = self.device(device)?;
        if texture.life().owner != d.id() {
            return Err(Error::INVALID_CALL);
        }
        let interface = match (d.version() == Version::D3d8, texture.kind) {
            (true, TextureKind::Texture2D) => Interface::Texture8,
            (false, TextureKind::Texture2D) => Interface::Texture9,
            (true, TextureKind::Cube) => Interface::CubeTexture8,
            (false, TextureKind::Cube) => Interface::CubeTexture9,
            (true, TextureKind::Volume) => Interface::VolumeTexture8,
            (false, TextureKind::Volume) => Interface::VolumeTexture9,
        };
        self.child(
            device,
            texture.life().id,
            interface,
            Object::Texture(texture.reference(true)),
        )
    }
    pub fn texture(&self, id: ObjectId) -> Result<&Texture> {
        match &self.entry(id)?.object {
            Object::Texture(t) => Ok(t),
            _ => Err(Error::INVALID_CALL),
        }
    }
    fn color_texture_for_lod(&self, id: ObjectId) -> Result<Option<&Texture>> {
        match &self.entry(id)?.object {
            Object::Texture(t) => Ok(Some(t)),
            Object::Mono(_) if id.interface == Interface::Texture9 => Ok(None),
            _ => Err(Error::INVALID_CALL),
        }
    }
    pub fn texture_lod(&self, id: ObjectId) -> Result<u32> {
        Ok(self.color_texture_for_lod(id)?.map_or(0, Texture::lod))
    }
    pub fn set_texture_lod(&self, id: ObjectId, level: u32) -> Result<u32> {
        Ok(self
            .color_texture_for_lod(id)?
            .map_or(0, |t| t.set_lod(level)))
    }
    pub fn texture_level(&mut self, id: ObjectId, level: usize, face: usize) -> Result<ObjectId> {
        if let Object::Mono(m) = &self.entry(id)?.object {
            if id.interface != Interface::Texture9 || level != 0 || face != 0 {
                return Err(Error::INVALID_CALL);
            }
            return self.child(
                id,
                id.instance,
                Interface::Surface9,
                Object::Mono(m.clone()),
            );
        }
        let t = self.texture(id)?;
        if t.kind == TextureKind::Volume {
            if face != 0 || level >= t.level_count() {
                return Err(Error::INVALID_CALL);
            }
            let interface = if id.interface == Interface::VolumeTexture8 {
                Interface::Volume8
            } else {
                Interface::Volume9
            };
            return self.add(
                ObjectId {
                    interface,
                    device: id.device,
                    instance: id.instance,
                    subresource: level as u64,
                },
                Some(id),
                Object::Volume(level),
            );
        }
        let surface = t.surface(level, face)?;
        self.surface_child(id, surface)
    }
    pub fn volume(&self, id: ObjectId) -> Result<(&Texture, usize)> {
        let e = self.entry(id)?;
        match e.object {
            Object::Volume(level) => {
                Ok((self.texture(e.parent.ok_or(Error::INVALID_CALL)?)?, level))
            }
            _ => Err(Error::INVALID_CALL),
        }
    }
    pub fn export_mono(&mut self, device: ObjectId, mono: mono::MonoSurface) -> Result<ObjectId> {
        if self.device(device)?.id() != mono.backing.owner_id() {
            return Err(Error::INVALID_CALL);
        }
        let interface = if mono.is_texture() {
            Interface::Texture9
        } else {
            Interface::Surface9
        };
        self.child(device, mono.backing.id(), interface, Object::Mono(mono))
    }
    pub fn mono(&self, id: ObjectId) -> Result<&mono::MonoSurface> {
        match &self.entry(id)?.object {
            Object::Mono(s) => Ok(s),
            _ => Err(Error::INVALID_CALL),
        }
    }
}
