use super::{Device, Error, FeatureLevel, Result, state_cache::StateCache};
use crate::graphics::AddressMode;
use std::rc::Rc;

pub use crate::graphics::modern::SamplerDesc;

type Key = [u32; 8];
pub(super) type SamplerCache = StateCache<Key, SamplerDesc>;

#[derive(Clone)]
pub struct SamplerState(pub(super) Device, pub(super) Rc<SamplerDesc>);

impl SamplerState {
    pub fn desc(&self) -> SamplerDesc {
        *self.1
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
        self.dxgi_device().check_live()?;
        if !desc.lod_min.is_finite()
            || !desc.lod_max.is_finite()
            || desc.lod_min > desc.lod_max
            || self.feature_level().is_some_and(|level| {
                level <= FeatureLevel::Level9_3
                    && (desc.lod_min.fract() != 0.0 || desc.lod_max != f32::MAX)
            })
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        if [desc.u, desc.v, desc.w].contains(&AddressMode::Border) {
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
        ];
        let desc = self.context_state().samplers.intern(key, desc)?;
        Ok(SamplerState(self.clone(), desc))
    }
}
