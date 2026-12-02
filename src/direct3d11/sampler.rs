use super::{Device, Error, FeatureLevel, Result, state_cache::StateCache};
use crate::graphics::{AddressMode, modern::SamplerBinding};
use std::rc::Rc;

pub use crate::graphics::modern::SamplerDesc;

type Key = [u32; 11];
pub(super) type SamplerCache = StateCache<Key, SamplerBinding>;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SamplerOptions {
    pub max_anisotropy: Option<u32>,
    pub lod_bias: f32,
    pub mirror_once: [bool; 3],
}

#[derive(Clone)]
pub struct SamplerState(pub(super) Device, pub(super) Rc<SamplerBinding>);

impl SamplerState {
    pub fn desc(&self) -> SamplerDesc {
        self.1.desc()
    }

    pub fn max_anisotropy(&self) -> Option<u8> {
        self.1.max_anisotropy()
    }

    pub fn lod_bias(&self) -> f32 {
        self.1.lod_bias()
    }

    pub fn mirror_once(&self) -> [bool; 3] {
        self.1.mirror_once()
    }

    pub fn device(&self) -> Device {
        self.0.clone()
    }

    pub fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.1, &other.1)
    }
}

impl Device {
    pub fn create_sampler_state(&self, desc: SamplerDesc) -> Result<SamplerState> {
        self.create_sampler_state_with_options(desc, SamplerOptions::default())
    }

    pub fn create_anisotropic_sampler_state(
        &self,
        desc: SamplerDesc,
        max_anisotropy: u32,
    ) -> Result<SamplerState> {
        self.create_sampler_state_with_options(
            desc,
            SamplerOptions {
                max_anisotropy: Some(max_anisotropy),
                ..Default::default()
            },
        )
    }

    pub fn create_biased_sampler_state(
        &self,
        desc: SamplerDesc,
        lod_bias: f32,
    ) -> Result<SamplerState> {
        self.create_sampler_state_with_options(
            desc,
            SamplerOptions {
                lod_bias,
                ..Default::default()
            },
        )
    }

    pub fn create_sampler_state_with_options(
        &self,
        desc: SamplerDesc,
        options: SamplerOptions,
    ) -> Result<SamplerState> {
        self.dxgi_device().check_live()?;
        let binding = match options.max_anisotropy {
            Some(max) => SamplerBinding::anisotropic(desc, max).ok_or(Error::INVALID_ARGUMENT)?,
            None => desc.into(),
        }
        .with_lod_bias(options.lod_bias)
        .ok_or(Error::INVALID_ARGUMENT)?
        .with_mirror_once(options.mirror_once);
        let desc = binding.desc();
        if !desc.lod_min.is_finite()
            || !desc.lod_max.is_finite()
            || desc.lod_min > desc.lod_max
            || self.feature_level().is_some_and(|level| {
                (level <= FeatureLevel::Level9_3
                    && (desc.lod_min.fract() != 0.0 || desc.lod_max != f32::MAX))
                    || (level == FeatureLevel::Level9_1
                        && binding.max_anisotropy().is_some_and(|max| max > 2))
            })
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        if [desc.u, desc.v, desc.w].contains(&AddressMode::Border)
            || (self.feature_level() == Some(FeatureLevel::Level9_1)
                && options.mirror_once.contains(&true))
        {
            return Err(Error::UNSUPPORTED);
        }
        let lod_bits = |lod: f32| if lod == 0.0 { 0 } else { lod.to_bits() };
        let key = [
            desc.min as u32,
            desc.mag as u32,
            desc.mip as u32,
            desc.u as u32,
            desc.v as u32,
            desc.w as u32,
            lod_bits(desc.lod_min),
            lod_bits(desc.lod_max),
            u32::from(binding.max_anisotropy().unwrap_or_default()),
            binding.lod_bias().to_bits(),
            options
                .mirror_once
                .into_iter()
                .enumerate()
                .fold(0, |mask, (axis, enabled)| {
                    mask | (u32::from(enabled) << axis)
                }),
        ];
        let binding = self.context_state().samplers.intern(key, binding)?;
        Ok(SamplerState(self.clone(), binding))
    }
}
