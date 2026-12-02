use super::{Error, ImmediateContext, Result, replace, stage_index};
use crate::{
    direct3d11::{FeatureLevel, SamplerDesc, SamplerState, ShaderResourceView, texture::ViewState},
    graphics::{
        AddressMode, Image,
        modern::{TextureDimension, TextureView},
    },
    shaders::ShaderStage,
};
use std::rc::Rc;

const SHADER_RESOURCE_SLOTS: usize = 128;
pub(super) const SAMPLER_SLOTS: usize = 16;

#[derive(Clone, Default)]
pub(super) struct ResourceBindings {
    pub(super) textures: [Vec<Option<Rc<ViewState>>>; 2],
    pub(super) samplers: [[Option<Rc<SamplerDesc>>; SAMPLER_SLOTS]; 2],
}

impl ResourceBindings {
    pub(super) fn unbind_overlapping(&mut self, target: &Image) -> bool {
        self.unbind_if(|view| view.covers(target))
    }

    pub(super) fn unbind_if(&mut self, overlaps: impl Fn(&ViewState) -> bool) -> bool {
        let mut changed = false;
        for view in self.textures.iter_mut().flatten() {
            if view.as_ref().is_some_and(|view| overlaps(view)) {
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
        self.0.dxgi_device().check_live()?;
        let downlevel = self.check_sampling_stage(stage)?;
        let slot = slot as usize;
        if slot >= SHADER_RESOURCE_SLOTS || view.is_some_and(|view| !self.0.same_object(&view.0)) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let state = self.context_state();
        let mut bindings = state.bindings.borrow_mut();
        let view = view
            .filter(|view| !bindings.texture_output_overlaps(&view.1))
            .map(|view| view.1.clone());
        let slots = &mut bindings.resources.textures[stage_index(stage)];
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
        if replace(&mut slots[slot], view, Rc::ptr_eq) {
            bindings.prepared = None;
        }
        Ok(())
    }

    pub fn shader_resource(&self, stage: ShaderStage, slot: u32) -> Option<ShaderResourceView> {
        let bindings = self.context_state().bindings.borrow();
        let view = bindings.resources.textures[stage_index(stage)]
            .get(slot as usize)?
            .clone()?;
        Some(ShaderResourceView(self.0.clone(), view))
    }

    pub fn set_sampler(
        &self,
        stage: ShaderStage,
        slot: u32,
        sampler: Option<&SamplerState>,
    ) -> Result<()> {
        self.0.dxgi_device().check_live()?;
        self.check_sampling_stage(stage)?;
        if slot as usize >= SAMPLER_SLOTS
            || sampler.is_some_and(|sampler| !self.0.same_object(&sampler.0))
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.context_state().update(|bindings| {
            replace(
                &mut bindings.resources.samplers[stage_index(stage)][slot as usize],
                sampler.map(|sampler| sampler.1.clone()),
                Rc::ptr_eq,
            )
        });
        Ok(())
    }

    pub fn sampler(&self, stage: ShaderStage, slot: u32) -> Option<SamplerState> {
        let bindings = self.context_state().bindings.borrow();
        let sampler = bindings.resources.samplers[stage_index(stage)]
            .get(slot as usize)?
            .clone()?;
        Some(SamplerState(self.0.clone(), sampler))
    }

    fn check_sampling_stage(&self, stage: ShaderStage) -> Result<bool> {
        let downlevel = self
            .0
            .feature_level()
            .is_some_and(|level| level <= FeatureLevel::Level9_3);
        if downlevel && stage == ShaderStage::Vertex {
            return Err(Error::UNSUPPORTED);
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
        aspect: Default::default(),
        dimension: TextureDimension::D2,
        depth_or_array_layers: 1,
        levels: Rc::from([Image::new(width, 4, PixelFormat::Argb8888).unwrap()]),
        srgb: false,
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
