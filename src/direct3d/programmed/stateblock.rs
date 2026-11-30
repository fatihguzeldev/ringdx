use super::{device::Bindings, *};
use crate::{direct3d::StateBlockKind, graphics::Graphics};
use std::{collections::BTreeSet, sync::Arc};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(super) enum Member {
    Render(u32),
    Stage(u32, u32),
    Sampler(usize),
    Texture(usize),
    Transform(u32),
    ClipPlane(u32),
    Material,
    CurrentPalette,
    Light(u32),
    LightEnable(u32),
    Layout,
    Shader(bool),
    Stream(usize),
    Frequency(usize),
    Indices,
    Viewport,
    Scissor,
    Constants(bool),
    Register(bool, u8, usize),
}

#[derive(Clone)]
pub(super) struct StateBlock {
    pub(super) values: Bindings,
    // None represents D3DSBT_ALL. An empty set represents a recorded block with no setters.
    members: Option<BTreeSet<Member>>,
}

fn sampler(slot: u32) -> usize {
    if slot >= 257 {
        (slot - 257) as usize + 16
    } else {
        slot as usize
    }
}

pub(super) fn members_written(request: &Request) -> Option<(Handle, Vec<Member>)> {
    use Member as M;
    use Request as Q;
    let (device, key) = match request {
        Q::SetRenderState { device, state, .. } => (*device, M::Render(*state)),
        Q::SetTextureStageState {
            device,
            stage,
            state,
            ..
        } => (*device, M::Stage(*stage, *state)),
        Q::SetTexture { device, slot, .. } => (*device, M::Texture(sampler(*slot))),
        Q::SetSamplerState { device, slot, .. } => (*device, M::Sampler(sampler(*slot))),
        Q::SetStreamSource { device, slot, .. } => (*device, M::Stream(*slot as usize)),
        Q::SetIndices { device, .. } => (*device, M::Indices),
        Q::SetShader { device, stage } => (*device, M::Shader(stage.vertex)),
        Q::SetDeclaration { device, .. } | Q::SetFvf { device, .. } => (*device, M::Layout),
        Q::SetClipPlane { device, index, .. } => (*device, M::ClipPlane(*index)),
        Q::SetCurrentTexturePalette { device, .. } => (*device, M::CurrentPalette),
        Q::SetMaterial { device, .. } => (*device, M::Material),
        Q::SetLight { device, index, .. } => (*device, M::Light(*index)),
        Q::LightEnable { device, index, .. } => (*device, M::LightEnable(*index)),
        Q::SetViewport { device, .. } => (*device, M::Viewport),
        Q::SetScissor { device, .. } => (*device, M::Scissor),
        Q::SetTransform { device, state, .. } => (*device, M::Transform(*state)),
        Q::D3d9 {
            request: D3d9Request::SetStreamSourceFreq { device, stream, .. },
        } => (*device, M::Frequency(*stream as usize)),
        Q::D3d8 {
            request: D3d8Request::SetVertexShader { device, .. },
        } => return Some((*device, vec![M::Layout, M::Shader(true)])),
        Q::D3d8 {
            request: D3d8Request::SetPixelShader { device, .. },
        } => (*device, M::Shader(false)),
        Q::SetConstants {
            device,
            vertex,
            start,
            values,
        } => {
            let (bank, len) = match values {
                ConstantValues::Float(v) => (0, v.len()),
                ConstantValues::Integer(v) => (1, v.len()),
                ConstantValues::Boolean(v) => (2, v.len()),
            };
            return Some((
                *device,
                (0..len.min(256))
                    .map(|i| M::Register(*vertex, bank, (*start as usize).saturating_add(i)))
                    .collect(),
            ));
        }
        _ => return None,
    };
    Some((device, vec![key]))
}

impl Member {
    fn copy(self, from: &Bindings, to: &mut Bindings, version: Version) -> Result<()> {
        use Member::*;
        match self {
            Render(state) => to.set_render_state(version, state, from.render_state(state)?)?,
            Stage(slot, state) => to.set_stage(
                slot,
                state,
                from.stage_state(slot, state, version)?,
                version,
            )?,
            ClipPlane(i) => to.clip_planes[i as usize] = from.clip_planes[i as usize],
            Transform(s) if (16..=23).contains(&s) => {
                to.stages.set_matrix(s, from.stages.get_matrix(s), false)?
            }
            Transform(s) => {
                let m = from.transforms.get(s)?;
                to.transforms.set(s, m, false)?;
                to.lighting.transform(s, m);
            }
            CurrentPalette => to.current_palette = from.current_palette,
            Material => to.lighting.set_material(from.lighting.material)?,
            Light(i) => to.lighting.set_light(i, from.lighting.light(i)?.0)?,
            LightEnable(i) => to.lighting.enable(i, from.lighting.light(i)?.1)?,
            Viewport => to.viewport = from.viewport,
            Scissor => to.scissor = from.scissor,
            Shader(true) => {
                to.vertex_shader = from.vertex_shader;
                to.d3d8_vertex_token = from.d3d8_vertex_token;
            }
            Shader(false) => {
                to.pixel_shader = from.pixel_shader;
                to.d3d8_pixel_token = from.d3d8_pixel_token;
            }
            Layout => {
                to.declaration = from.declaration;
                to.fvf = from.fvf;
                if version == Version::D3d8 {
                    to.vertex_shader = from.vertex_shader;
                    to.d3d8_vertex_token = from.d3d8_vertex_token;
                }
            }
            Stream(slot) => to.streams[slot] = from.streams[slot],
            Frequency(slot) => to.stream_frequency[slot] = from.stream_frequency[slot],
            Indices => {
                to.indices = from.indices;
                to.d3d8_base_vertex = from.d3d8_base_vertex;
            }
            Texture(slot) => to.textures[slot] = from.textures[slot],
            Sampler(slot) => to.samplers[slot] = from.samplers[slot],
            Constants(true) => to.vertex_constants = Arc::clone(&from.vertex_constants),
            Constants(false) => to.pixel_constants = Arc::clone(&from.pixel_constants),
            Register(vertex, bank, slot) => {
                let (source, target) = if vertex {
                    (&from.vertex_constants, &mut to.vertex_constants)
                } else {
                    (&from.pixel_constants, &mut to.pixel_constants)
                };
                let target = Arc::make_mut(target);
                match bank {
                    0 => target.floats[slot] = source.floats[slot],
                    1 => target.integers[slot] = source.integers[slot],
                    _ => target.booleans[slot] = source.booleans[slot],
                }
            }
        }
        Ok(())
    }
}

impl StateBlock {
    fn new(values: &Bindings, scope: StateBlockKind, version: Version) -> Self {
        use Member::*;
        let mut block = Self {
            values: values.snapshot(),
            members: None,
        };
        if scope == StateBlockKind::All {
            return block;
        }
        let vertex = scope == StateBlockKind::Vertex;
        let renders: &[u32] = if vertex {
            &[
                22, 28, 29, 34, 35, 36, 37, 38, 48, 137, 139, 140, 141, 142, 143, 145, 146, 147,
                148,
            ]
        } else {
            &[
                7, 8, 14, 15, 19, 20, 23, 24, 25, 26, 27, 29, 36, 37, 38, 52, 53, 54, 55, 56, 57,
                58, 59, 60, 142, 145, 146, 147, 148, 168, 171, 174, 194,
            ]
        };
        let mut keys: BTreeSet<_> = renders
            .iter()
            .copied()
            .filter(|s| !matches!(*s, 174 | 194) || version != Version::D3d8)
            .map(Render)
            .collect();
        keys.extend([Shader(vertex), Constants(vertex)]);
        if !vertex && version != Version::D3d8 {
            keys.extend((190..=193).chain(206..=209).map(Render));
        }
        if vertex {
            keys.extend((154..=160).chain([136, 152, 163, 166]).map(Render));
        }
        if vertex {
            if version == Version::D3d8 {
                keys.insert(Render(164));
            }
            keys.insert(Layout);
            keys.extend((0..values.streams.len()).map(Frequency));
            for index in values.lighting.indices() {
                keys.extend([Light(index), LightEnable(index)]);
            }
        }
        // D3D9 captures texture bindings in ALL; PIXELSTATE and VERTEXSTATE only capture sampler state.
        for stage in 0..8 {
            for state in [
                1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 22, 23, 24, 26, 27, 28, 32,
            ] {
                if (!vertex || matches!(state, 11 | 24))
                    && (state != 32 || version != Version::D3d8)
                {
                    keys.insert(Stage(stage, state));
                }
            }
        }
        if !vertex {
            keys.extend((0..if version == Version::D3d8 { 8 } else { 20 }).map(Sampler));
        }

        block.members = Some(keys);
        block.prune_handles(version);
        block
    }

    fn prune_handles(&mut self, version: Version) {
        let Some(mask) = &self.members else { return };
        use Member::*;
        let b = &mut self.values;
        for (slot, v) in b.streams.iter_mut().enumerate() {
            if !mask.contains(&Stream(slot)) {
                *v = None
            }
        }
        for (slot, v) in b.textures.iter_mut().enumerate() {
            if !mask.contains(&Texture(slot)) {
                *v = None
            }
        }
        if !mask.contains(&Indices) {
            b.indices = None;
        }
        if !mask.contains(&Layout) {
            b.declaration = None;
            b.fvf = None;
        }
        if !(mask.contains(&Shader(true)) || version == Version::D3d8 && mask.contains(&Layout)) {
            b.vertex_shader = None;
            b.d3d8_vertex_token = None;
        }
        if !mask.contains(&Shader(false)) {
            b.pixel_shader = None;
            b.d3d8_pixel_token = None;
        }
    }
}

impl Session {
    fn keep_bindings(&mut self, values: &Bindings) -> Result<()> {
        let mut retained = Vec::new();
        for h in values.references() {
            if let Err(e) = self.retain_internal(h) {
                for h in retained {
                    self.release_internal(h)
                }
                return Err(e);
            }
            retained.push(h);
        }
        Ok(())
    }

    pub(super) fn create_state_block(
        &mut self,
        device: Handle,
        scope: StateBlockKind,
    ) -> Result<Handle> {
        if self.recordings.contains_key(&device) {
            return Err(Error::INVALID_CALL);
        }
        let d = self.device(device)?;
        let block = StateBlock::new(&d.bindings, scope, d.version);
        self.keep_bindings(&block.values)?;
        self.add_resource(
            device,
            Pool::Managed,
            Usage::default(),
            ResourceKind::StateBlock(Box::new(block)),
            false,
        )
    }

    pub(super) fn recapture_state(&mut self, device: Handle, handle: Handle) -> Result<()> {
        if self.recordings.contains_key(&device) {
            return Err(Error::INVALID_CALL);
        }
        let ResourceKind::StateBlock(old) = &self.resource(handle, device)?.kind else {
            return Err(Error::INVALID_CALL);
        };
        let d = self.device(device)?;
        let mut block = StateBlock {
            members: old.members.clone(),
            values: d.bindings.snapshot(),
        };
        block.prune_handles(d.version);
        self.keep_bindings(&block.values)?;
        let ResourceKind::StateBlock(old) = &mut self.resources.get_mut(handle.0).unwrap().kind
        else {
            unreachable!()
        };
        let old = std::mem::replace(old, Box::new(block));
        for h in old.values.references() {
            self.release_internal(h)
        }
        Ok(())
    }

    pub(super) fn apply_state(&mut self, device: Handle, handle: Handle) -> Result<()> {
        if self.recordings.contains_key(&device) {
            return Err(Error::INVALID_CALL);
        }
        let ResourceKind::StateBlock(block) = &self.resource(handle, device)?.kind else {
            return Err(Error::INVALID_CALL);
        };
        let d = self.device(device)?;
        let mut replacement = if let Some(mask) = &block.members {
            let mut merged = d.bindings.snapshot();
            for &key in mask {
                key.copy(&block.values, &mut merged, d.version)?;
            }
            merged
        } else {
            block.values.clone()
        };
        if [replacement.d3d8_vertex_token, replacement.d3d8_pixel_token]
            .into_iter()
            .flatten()
            .any(|token| !d.shader_tokens.contains_key(&token))
        {
            return Err(Error::INVALID_CALL);
        }
        self.keep_bindings(&replacement)?;
        let current = &mut self.device_mut(device)?.bindings;
        replacement.targets = std::mem::take(&mut current.targets);
        replacement.depth = current.depth.take();
        let old = std::mem::replace(current, replacement);
        for h in old.references() {
            self.release_internal(h)
        }
        Ok(())
    }

    pub(super) fn begin_state_block(&mut self, device: Handle) -> Result<()> {
        if self.recordings.contains_key(&device) {
            return Err(Error::INVALID_CALL);
        }
        let d = self.device(device)?;
        let mut block = StateBlock {
            values: d.bindings.snapshot(),
            members: Some(BTreeSet::new()),
        };
        block.prune_handles(d.version);
        self.recordings.insert(device, block);
        Ok(())
    }

    pub(super) fn record_state(
        &mut self,
        graphics: &mut Graphics,
        device: Handle,
        members: Vec<Member>,
        request: Request,
    ) -> Result<Response> {
        let mut block = self.recordings.remove(&device).unwrap();
        let live = &mut self.device_mut(device)?.bindings;
        block.values.targets = live.targets;
        block.values.depth = live.depth;
        std::mem::swap(live, &mut block.values);
        let result = self.call(graphics, request);
        std::mem::swap(&mut self.device_mut(device)?.bindings, &mut block.values);
        block.values.targets.fill(None);
        block.values.depth = None;
        if result.is_ok() {
            block.members.as_mut().unwrap().extend(members);
        }
        self.recordings.insert(device, block);
        result
    }

    pub(super) fn end_state_block(&mut self, device: Handle) -> Result<Handle> {
        let block = self.recordings.remove(&device).ok_or(Error::INVALID_CALL)?;
        self.add_resource(
            device,
            Pool::Managed,
            Usage::default(),
            ResourceKind::StateBlock(Box::new(block)),
            false,
        )
    }
}
