use super::{Device, Error, FeatureLevel, Result, state_cache::StateCache};
use crate::graphics::{
    Compare,
    modern::{SamplerBinding, SamplerReduction},
};
use std::rc::Rc;

pub use crate::graphics::modern::SamplerDesc;

type Key = [u32; 17];
pub(super) type SamplerCache = StateCache<Key, SamplerBinding>;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SamplerOptions {
    pub max_anisotropy: Option<u32>,
    pub lod_bias: f32,
    pub mirror_once: [bool; 3],
    pub border_color: [f32; 4],
    pub comparison: Option<Compare>,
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

    pub fn border_color(&self) -> [f32; 4] {
        self.1.border_color()
    }

    pub fn comparison(&self) -> Option<Compare> {
        self.1.comparison()
    }

    pub fn reduction(&self) -> SamplerReduction {
        self.1.reduction()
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
        self.create_sampler_state_with_reduction(desc, options, SamplerReduction::Weighted)
    }

    pub fn create_sampler_state_with_reduction(
        &self,
        desc: SamplerDesc,
        options: SamplerOptions,
        reduction: SamplerReduction,
    ) -> Result<SamplerState> {
        self.dxgi_device().check_live()?;
        if reduction != SamplerReduction::Weighted {
            if options.comparison.is_some() {
                return Err(Error::INVALID_ARGUMENT);
            }
            if !self.supports_min_max_filtering() {
                return Err(Error::UNSUPPORTED);
            }
        }
        let binding = match options.max_anisotropy {
            Some(max) => SamplerBinding::anisotropic(desc, max).ok_or(Error::INVALID_ARGUMENT)?,
            None => desc.into(),
        }
        .with_lod_bias(options.lod_bias)
        .ok_or(Error::INVALID_ARGUMENT)?
        .with_mirror_once(options.mirror_once)
        .with_border_color(options.border_color)
        .ok_or(Error::INVALID_ARGUMENT)?
        .with_comparison(options.comparison)
        .with_reduction(reduction);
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
        if self.feature_level() == Some(FeatureLevel::Level9_1)
            && options.mirror_once.contains(&true)
        {
            return Err(Error::UNSUPPORTED);
        }
        let border_color = binding.border_color();
        if self
            .feature_level()
            .is_some_and(|level| level <= FeatureLevel::Level9_2)
            && border_color.iter().any(|value| !(0. ..=1.).contains(value))
        {
            return Err(Error::INVALID_ARGUMENT);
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
            border_color[0].to_bits(),
            border_color[1].to_bits(),
            border_color[2].to_bits(),
            border_color[3].to_bits(),
            options.comparison.map_or(0, |value| value as u32 + 1),
            reduction as u32,
        ];
        let binding = self.context_state().samplers.intern(key, binding)?;
        Ok(SamplerState(self.clone(), binding))
    }
}
