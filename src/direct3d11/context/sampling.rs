use super::{Error, ImmediateContext, Result, replace};
use crate::{
    direct3d11::{
        BufferShaderResourceView, FeatureLevel, SamplerDesc, SamplerState, ShaderResourceView,
        compute::ShaderResource, resources::BufferStorage, texture::ViewState,
    },
    graphics::{
        AddressMode, Image,
        modern::{SamplerBinding, TextureDimension, TextureView},
    },
    shaders::{ShaderStage, dxbc::ResourceStage},
};
use std::rc::Rc;

const SHADER_RESOURCE_SLOTS: usize = 128;
pub(super) const SAMPLER_SLOTS: usize = 16;

pub(super) const DRAW_RESOURCE_STAGES: usize = 5;

pub(super) fn resource_index(stage: ResourceStage) -> Result<usize> {
    match stage {
        ResourceStage::Vertex => Ok(0),
        ResourceStage::Pixel => Ok(1),
        ResourceStage::Geometry => Ok(2),
        ResourceStage::Hull => Ok(3),
        ResourceStage::Domain => Ok(4),
        ResourceStage::Compute => Err(Error::INVALID_ARGUMENT),
    }
}

#[derive(Clone, Default)]
pub(super) struct ResourceBindings {
    pub(super) views: [Vec<Option<ShaderResource>>; DRAW_RESOURCE_STAGES],
    pub(super) samplers: [[Option<Rc<SamplerBinding>>; SAMPLER_SLOTS]; DRAW_RESOURCE_STAGES],
}

impl ResourceBindings {
    pub(super) fn unbind_offered(&mut self) {
        self.unbind_matching(ShaderResource::is_offered);
    }

    pub(super) fn unbind_if(&mut self, overlaps: impl Fn(&ViewState) -> bool) -> bool {
        self.unbind_matching(
            |resource| matches!(resource, ShaderResource::Texture(view) if overlaps(view)),
        )
    }

    pub(super) fn unbind_buffer(&mut self, storage: &Rc<BufferStorage>) -> bool {
        self.unbind_matching(|resource| matches!(resource, ShaderResource::Buffer(view) if view.storage.same_backing(storage)))
    }

    pub(super) fn uses_texture(&self, image: &Image) -> bool {
        self.views
            .iter()
            .flatten()
            .flatten()
            .any(|resource| matches!(resource, ShaderResource::Texture(view) if view.covers(image)))
    }

    pub(super) fn uses_buffer(&self, storage: &Rc<BufferStorage>) -> bool {
        self.views.iter().flatten().flatten().any(
            |resource| matches!(resource, ShaderResource::Buffer(view) if view.storage.same_backing(storage)),
        )
    }

    fn unbind_matching(&mut self, overlaps: impl Fn(&ShaderResource) -> bool) -> bool {
        let mut changed = false;
        for view in self.views.iter_mut().flatten() {
            if view.as_ref().is_some_and(&overlaps) {
                *view = None;
                changed = true;
            }
        }
        changed
    }
}

impl ImmediateContext {
    pub fn set_shader_resource(
        &self,
        stage: ShaderStage,
        slot: u32,
        view: Option<&ShaderResourceView>,
    ) -> Result<()> {
        self.set_stage_shader_resource(stage.into(), slot, view)
    }

    pub fn set_stage_shader_resource(
        &self,
        stage: ResourceStage,
        slot: u32,
        view: Option<&ShaderResourceView>,
    ) -> Result<()> {
        if view.is_some_and(|view| !self.0.same_object(&view.0)) {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.set_stage_resource(
            stage,
            slot,
            view.map(|view| ShaderResource::Texture(view.1.clone())),
        )
    }

    pub fn set_stage_buffer_resource(
        &self,
        stage: ResourceStage,
        slot: u32,
        view: Option<&BufferShaderResourceView>,
    ) -> Result<()> {
        if view.is_some_and(|view| !self.0.same_object(&view.0)) {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.set_stage_resource(
            stage,
            slot,
            view.map(|view| ShaderResource::Buffer(view.1.clone())),
        )
    }

    fn set_stage_resource(
        &self,
        stage: ResourceStage,
        slot: u32,
        view: Option<ShaderResource>,
    ) -> Result<()> {
        self.0.dxgi_device().check_live()?;
        let downlevel = self.check_sampling_stage(stage)?;
        let slot = slot as usize;
        if slot >= SHADER_RESOURCE_SLOTS {
            return Err(Error::INVALID_ARGUMENT);
        }
        if view.as_ref().is_some_and(ShaderResource::is_offered) {
            return Err(Error::INVALID_CALL);
        }
        let mut bindings = self.context_state().bindings.borrow_mut();
        let view = view.filter(|view| match view {
            ShaderResource::Buffer(view) => !bindings.writes_buffer(&view.storage),
            ShaderResource::Texture(view) => !bindings.texture_output_overlaps(view),
        });
        let slots = &mut bindings.resources.views[resource_index(stage)?];
        if downlevel
            && view.is_some()
            && slots.get(slot).is_none_or(Option::is_none)
            && slots.iter().flatten().count() >= 8
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        if slot >= slots.len() {
            if view.is_none() {
                return Ok(());
            }
            slots
                .try_reserve(slot + 1 - slots.len())
                .map_err(|_| Error::OUT_OF_MEMORY)?;
            slots.resize(slot + 1, None);
        }
        if replace(&mut slots[slot], view, ShaderResource::same_view) {
            bindings.prepared = None;
        }
        Ok(())
    }

    pub fn shader_resource(&self, stage: ShaderStage, slot: u32) -> Option<ShaderResourceView> {
        self.stage_shader_resource(stage.into(), slot)
    }

    pub fn stage_shader_resource(
        &self,
        stage: ResourceStage,
        slot: u32,
    ) -> Option<ShaderResourceView> {
        let bindings = self.context_state().bindings.borrow();
        let ShaderResource::Texture(view) = bindings.resources.views[resource_index(stage).ok()?]
            .get(slot as usize)?
            .as_ref()?
        else {
            return None;
        };
        Some(ShaderResourceView(self.0.clone(), view.clone()))
    }

    pub fn stage_buffer_resource(
        &self,
        stage: ResourceStage,
        slot: u32,
    ) -> Option<BufferShaderResourceView> {
        let bindings = self.context_state().bindings.borrow();
        let ShaderResource::Buffer(view) = bindings.resources.views[resource_index(stage).ok()?]
            .get(slot as usize)?
            .as_ref()?
        else {
            return None;
        };
        Some(BufferShaderResourceView(self.0.clone(), view.clone()))
    }

    pub fn set_sampler(
        &self,
        stage: ShaderStage,
        slot: u32,
        sampler: Option<&SamplerState>,
    ) -> Result<()> {
        self.set_stage_sampler(stage.into(), slot, sampler)
    }

    pub fn set_stage_sampler(
        &self,
        stage: ResourceStage,
        slot: u32,
        sampler: Option<&SamplerState>,
    ) -> Result<()> {
        self.0.dxgi_device().check_live()?;
        self.check_sampling_stage(stage)?;
        let stage = resource_index(stage)?;
        if slot as usize >= SAMPLER_SLOTS
            || sampler.is_some_and(|sampler| !self.0.same_object(&sampler.0))
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.context_state().update(|bindings| {
            replace(
                &mut bindings.resources.samplers[stage][slot as usize],
                sampler.map(|sampler| sampler.1.clone()),
                Rc::ptr_eq,
            )
        });
        Ok(())
    }

    pub fn sampler(&self, stage: ShaderStage, slot: u32) -> Option<SamplerState> {
        self.stage_sampler(stage.into(), slot)
    }

    pub fn stage_sampler(&self, stage: ResourceStage, slot: u32) -> Option<SamplerState> {
        let bindings = self.context_state().bindings.borrow();
        let sampler = bindings.resources.samplers[resource_index(stage).ok()?]
            .get(slot as usize)?
            .clone()?;
        Some(SamplerState(self.0.clone(), sampler))
    }

    fn check_sampling_stage(&self, stage: ResourceStage) -> Result<bool> {
        let level = self.execution_feature_level();
        let downlevel = level.is_some_and(|level| level <= FeatureLevel::Level9_3);
        match stage {
            ResourceStage::Compute => return Err(Error::INVALID_ARGUMENT),
            ResourceStage::Geometry | ResourceStage::Vertex if downlevel => {
                return Err(Error::UNSUPPORTED);
            }
            ResourceStage::Hull | ResourceStage::Domain
                if level.is_some_and(|level| level < FeatureLevel::Level11_0) =>
            {
                return Err(Error::UNSUPPORTED);
            }
            _ => {}
        }
        Ok(downlevel)
    }
}

pub(super) fn has_conditional_npot_wrap(
    texture: Option<&TextureView>,
    sampler: Option<SamplerDesc>,
) -> bool {
    let Some((texture, sampler)) = texture.zip(sampler) else {
        return false;
    };
    let base = &texture.levels[0];
    texture.dimension == TextureDimension::D2
        && (!base.width().is_power_of_two() || !base.height().is_power_of_two())
        && [sampler.u, sampler.v, sampler.w].contains(&AddressMode::Wrap)
}

#[cfg(test)]
#[test]
fn downlevel_npot_sampling_only_checks_the_used_wrap_pair() {
    use crate::graphics::{PixelFormat, modern::Filter};

    let view = |width| TextureView {
        first_mip: 0,
        layer_mips: None,
        first_layer: 0,
        aspect: Default::default(),
        dimension: TextureDimension::D2,
        depth_or_array_layers: 1,
        levels: Rc::from([Image::new(width, 4, PixelFormat::Argb8888).unwrap()]),
        srgb: false,
        components: Default::default(),
        resource_min_lod: 0.,
        sample_pattern: Default::default(),
    };
    let sampler = SamplerDesc {
        min: Filter::Point,
        mag: Filter::Point,
        mip: Filter::Point,
        u: AddressMode::Mirror,
        v: AddressMode::Clamp,
        w: AddressMode::Wrap,
        lod_min: 0.,
        lod_max: f32::MAX,
    };
    assert!(has_conditional_npot_wrap(Some(&view(3)), Some(sampler)));
    assert!(!has_conditional_npot_wrap(Some(&view(2)), Some(sampler)));
    assert!(!has_conditional_npot_wrap(
        Some(&view(3)),
        Some(SamplerDesc {
            w: AddressMode::Clamp,
            ..sampler
        })
    ));
    assert!(!has_conditional_npot_wrap(Some(&view(3)), None));
    assert!(!has_conditional_npot_wrap(None, Some(sampler)));
}
