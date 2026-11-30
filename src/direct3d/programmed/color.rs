use super::{Error, Handle, ResourceKind, Result, Session, d3d9ex::linear_content_ramp};
use crate::graphics::GammaRamp;
use std::sync::Arc;

#[derive(Clone, Default)]
pub(super) struct Gamma {
    entries: Option<GammaRamp>,
    linear: Option<GammaRamp>,
}

fn identity() -> [[u16; 3]; 256] {
    std::array::from_fn(|index| [index as u16 * 257; 3])
}

impl Gamma {
    pub(super) fn for_present(&self, linear: bool) -> Option<GammaRamp> {
        if linear {
            Some(self.linear.clone().unwrap_or_else(linear_content_ramp))
        } else {
            self.entries.clone()
        }
    }

    pub(super) fn entries(&self) -> Vec<[u16; 3]> {
        self.entries
            .as_ref()
            .map_or_else(|| identity().to_vec(), |v| v.to_vec())
    }

    fn set(&mut self, entries: [[u16; 3]; 256]) {
        if self.entries.as_deref() == Some(&entries) {
            return;
        }
        if entries == identity() {
            *self = Self::default();
            return;
        }
        let linear = linear_content_ramp();
        self.linear = Some(Arc::new(std::array::from_fn(|i| {
            std::array::from_fn(|c| {
                let index = (u32::from(linear[i][c]) + 128) / 257;
                entries[index as usize][c]
            })
        })));
        self.entries = Some(Arc::new(entries));
    }
}

impl Session {
    pub(super) fn set_gamma(
        &mut self,
        device: Handle,
        chain: Option<Handle>,
        flags: u32,
        entries: Vec<[u16; 3]>,
    ) -> Result<()> {
        if flags & !1 != 0 {
            return Err(Error::INVALID_CALL);
        }
        let entries = entries.try_into().map_err(|_| Error::INVALID_CALL)?;
        self.device(device)?.state.check()?;
        if let Some(handle) = chain {
            match &mut self
                .resources
                .get_mut(handle.0)
                .filter(|res| res.owner == device)
                .ok_or(Error::INVALID_CALL)?
                .kind
            {
                ResourceKind::SwapChain(chain) => {
                    chain.gamma.set(entries);
                    return Ok(());
                }
                ResourceKind::ImplicitSwapChain => {}
                _ => return Err(Error::INVALID_CALL),
            }
        }
        self.device_mut(device)?.chain.gamma.set(entries);
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Palettes(std::collections::HashMap<u16, crate::graphics::Palette>);

pub(super) fn palette_index(index: u32) -> Result<u16> {
    index.try_into().map_err(|_| Error::INVALID_CALL)
}

impl Palettes {
    pub(super) fn get(&self, index: u16) -> &crate::graphics::Palette {
        static WHITE: std::sync::OnceLock<crate::graphics::Palette> = std::sync::OnceLock::new();
        self.0
            .get(&index)
            .unwrap_or_else(|| WHITE.get_or_init(|| Arc::new([[255; 4]; 256])))
    }

    pub(super) fn set(&mut self, index: u16, entries: Vec<[u8; 4]>) -> Result<()> {
        let entries: [[u8; 4]; 256] = entries.try_into().map_err(|_| Error::INVALID_CALL)?;
        if *self.get(index).as_ref() != entries {
            self.0.insert(index, Arc::new(entries));
        }
        Ok(())
    }
}
