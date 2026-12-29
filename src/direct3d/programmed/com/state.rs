use super::*;
use crate::graphics::Renderer;

impl Objects {
    pub fn export_shader(&mut self, device: ObjectId, shader: Shader) -> Result<ObjectId> {
        if self.device(device)?.id() != shader.owner {
            return Err(Error::INVALID_CALL);
        }
        let interface = match shader.stage() {
            ShaderStage::Vertex => Interface::VertexShader9,
            ShaderStage::Pixel => Interface::PixelShader9,
        };
        self.child(device, shader.id(), interface, Object::Shader(shader))
    }
    pub fn shader(&self, id: ObjectId) -> Result<&Shader> {
        match &self.entry(id)?.object {
            Object::Shader(s) => Ok(s),
            _ => Err(Error::INVALID_CALL),
        }
    }
    pub fn export_declaration(&mut self, device: ObjectId, decl: Declaration) -> Result<ObjectId> {
        if self.device(device)?.id() != decl.owner
            || self.device(device)?.version() == Version::D3d8
        {
            return Err(Error::INVALID_CALL);
        }
        self.child(
            device,
            decl.id(),
            Interface::VertexDeclaration9,
            Object::Declaration(decl),
        )
    }
    pub fn declaration(&self, id: ObjectId) -> Result<&Declaration> {
        match &self.entry(id)?.object {
            Object::Declaration(d) => Ok(d),
            _ => Err(Error::INVALID_CALL),
        }
    }
    pub fn create_state_block(
        &mut self,
        device: ObjectId,
        kind: StateBlockKind,
    ) -> Result<ObjectId> {
        if self.device(device)?.version() == Version::D3d8 {
            return Err(Error::INVALID_CALL);
        }
        let block = self.device_mut(device)?.create_state_block(kind)?;
        self.child(
            device,
            new_id()?,
            Interface::StateBlock9,
            Object::Block(block),
        )
    }
    pub fn end_state_block(&mut self, device: ObjectId) -> Result<ObjectId> {
        if self.device(device)?.version() == Version::D3d8 {
            return Err(Error::INVALID_CALL);
        }
        let block = self.device_mut(device)?.end_state_block()?;
        self.child(
            device,
            new_id()?,
            Interface::StateBlock9,
            Object::Block(block),
        )
    }
    pub fn state_block(&mut self, id: ObjectId, capture: bool) -> Result<()> {
        let dev = self.entry(id)?.parent.ok_or(Error::INVALID_CALL)?;
        let [Some(entry), Some(owner)] = self.entries.get_disjoint_mut([&id, &dev]) else {
            return Err(Error::INVALID_CALL);
        };
        match (&mut entry.object, &mut owner.object) {
            (Object::Block(b), Object::Device(d)) if capture => d.capture_state_block(b),
            (Object::Block(b), Object::Device(d)) => d.apply_state_block(b),
            _ => Err(Error::INVALID_CALL),
        }
    }
    /// IDirect3DDevice9::CreateQuery accepts a null output for a support
    /// probe. Only successful creations publish a logical COM reference.
    pub fn create_query_into(
        &mut self,
        device: ObjectId,
        r: &impl Renderer,
        kind: QueryType,
        output: Option<&mut ObjectId>,
    ) -> Result<()> {
        if let Some(out) = output {
            *out = self.create_query(device, r, kind)?;
            return Ok(());
        }
        let d = self.device(device)?;
        d.live()?;
        if d.query_supported(r, kind) {
            Ok(())
        } else {
            Err(Error::NOT_AVAILABLE)
        }
    }

    pub fn create_query(
        &mut self,
        device: ObjectId,
        r: &impl Renderer,
        kind: QueryType,
    ) -> Result<ObjectId> {
        let d = self.device(device)?;
        let q = if kind == QueryType::Event {
            Object::Event(d.create_event_query()?)
        } else {
            Object::Timer(d.create_timer_query(r, kind)?)
        };
        self.child(device, new_id()?, Interface::Query9, q)
    }
    pub fn issue(&mut self, id: ObjectId, r: &mut impl Renderer, issue: QueryIssue) -> Result<()> {
        let owner = self.entry(id)?.parent.ok_or(Error::INVALID_CALL)?;
        let [Some(q), Some(owner)] = self.entries.get_disjoint_mut([&id, &owner]) else {
            return Err(Error::INVALID_CALL);
        };
        let Object::Device(d) = &owner.object else {
            return Err(Error::INVALID_CALL);
        };
        match &mut q.object {
            Object::Event(q) if issue == QueryIssue::End => d.issue_event(r, q),
            Object::Timer(q) => d.issue_timer(r, q, issue),
            _ => Err(Error::INVALID_CALL),
        }
    }
    pub fn query_type(&self, id: ObjectId) -> Result<QueryType> {
        match &self.entry(id)?.object {
            Object::Event(_) => Ok(QueryType::Event),
            Object::Timer(q) => Ok(q.kind()),
            _ => Err(Error::INVALID_CALL),
        }
    }
    pub fn query_data(
        &mut self,
        id: ObjectId,
        renderer: &mut impl Renderer,
        out: Option<&mut [u8]>,
        flags: u32,
    ) -> Result<bool> {
        if flags & !1 != 0 {
            return Err(Error::INVALID_CALL);
        }

        let owner = self.entry(id)?.parent.ok_or(Error::INVALID_CALL)?;
        let [Some(q), Some(owner)] = self.entries.get_disjoint_mut([&id, &owner]) else {
            return Err(Error::INVALID_CALL);
        };
        let Object::Device(d) = &owner.object else {
            return Err(Error::INVALID_CALL);
        };
        let ready = match &mut q.object {
            Object::Event(q) => d.event_data(q, out),
            Object::Timer(q) => d.timer_data(q, out),
            _ => Err(Error::INVALID_CALL),
        }?;
        if !ready && flags == 1 {
            renderer.submit_pending()?;
        }
        Ok(ready)
    }
}

impl Objects {
    pub fn set_stream(
        &mut self,
        device: ObjectId,
        slot: usize,
        buffer: Option<ObjectId>,
        offset: u32,
        stride: u32,
    ) -> Result<()> {
        let buffer = buffer.map(|id| self.buffer(id).cloned()).transpose()?;
        self.device_mut(device)?
            .set_stream(slot, buffer.as_ref(), offset, stride)
    }
    pub fn get_stream(
        &mut self,
        device: ObjectId,
        slot: usize,
    ) -> Result<Option<(ObjectId, u32, u32)>> {
        let Some(b) = self.device(device)?.stream(slot)? else {
            return Ok(None);
        };
        Ok(Some((
            self.export_buffer(device, b.buffer)?,
            b.offset,
            b.stride,
        )))
    }
    pub fn set_indices(
        &mut self,
        device: ObjectId,
        buffer: Option<ObjectId>,
        base: u32,
    ) -> Result<()> {
        let buffer = buffer.map(|id| self.buffer(id).cloned()).transpose()?;
        self.device_mut(device)?.set_indices(buffer.as_ref(), base)
    }
    pub fn get_indices(&mut self, device: ObjectId) -> Result<Option<(ObjectId, u32)>> {
        let Some((b, base)) = self.device(device)?.indices() else {
            return Ok(None);
        };
        Ok(Some((self.export_buffer(device, b)?, base)))
    }
    pub fn set_texture(
        &mut self,
        device: ObjectId,
        stage: u32,
        texture: Option<ObjectId>,
    ) -> Result<()> {
        if let Some(id) = texture
            && let Object::Mono(m) = &self.entry(id)?.object
        {
            if id.interface != Interface::Texture9 {
                return Err(Error::INVALID_CALL);
            }
            let texture = m.clone();
            return self
                .device_mut(device)?
                .set_mono_texture(stage, Some(&texture));
        }
        let t = texture.map(|id| self.texture(id).cloned()).transpose()?;
        self.device_mut(device)?.set_texture(stage, t.as_ref())
    }
    pub fn get_texture(&mut self, device: ObjectId, stage: u32) -> Result<Option<ObjectId>> {
        match self.device(device)?.texture(stage)? {
            Some(TextureBinding::Color(t)) => self.export_texture(device, t).map(Some),
            Some(TextureBinding::Mono(m)) => self.export_mono(device, m).map(Some),
            None => Ok(None),
        }
    }
    pub fn set_render_target(
        &mut self,
        device: ObjectId,
        slot: usize,
        surface: Option<ObjectId>,
    ) -> Result<()> {
        let s = surface.map(|id| self.surface(id).cloned()).transpose()?;
        self.device_mut(device)?.set_render_target(slot, s.as_ref())
    }
    pub fn get_render_target(&mut self, device: ObjectId, slot: usize) -> Result<Option<ObjectId>> {
        self.device(device)?
            .render_target(slot)?
            .map(|s| self.export_surface(device, s))
            .transpose()
    }
    pub fn set_shader(
        &mut self,
        device: ObjectId,
        stage: ShaderStage,
        shader: Option<ObjectId>,
    ) -> Result<()> {
        let s = shader.map(|id| self.shader(id).cloned()).transpose()?;
        self.device_mut(device)?.set_shader(stage, s.as_ref())
    }
    pub fn get_shader(&mut self, device: ObjectId, stage: ShaderStage) -> Result<Option<ObjectId>> {
        self.device(device)?
            .shader(stage)
            .map(|s| self.export_shader(device, s))
            .transpose()
    }
}
