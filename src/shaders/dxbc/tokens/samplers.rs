//! Track independent texture/sampler references. The ordinary register file
//! stays inline. Only linked stages with additional descriptors need more banks.
use super::{Op, Program, SamplePair, SamplerUse, ShaderError, TextureUse};
use crate::shaders::dxbc::{BindingModel, ResourceStage};

#[derive(Default)]
pub(super) struct Samplers {
    first: Bank,
    more: Vec<Bank>,
}

struct Bank {
    declared: [Option<bool>; SamplerUse::SLOTS],
    used: [u16; TextureUse::SLOTS],
    gathers: [u16; TextureUse::SLOTS],
    filters: [u16; TextureUse::SLOTS],
    lod: u16,
}

impl Default for Bank {
    fn default() -> Self {
        Self {
            declared: [None; SamplerUse::SLOTS],
            used: [0; TextureUse::SLOTS],
            gathers: [0; TextureUse::SLOTS],
            filters: [0; TextureUse::SLOTS],
            lod: 0,
        }
    }
}

impl Samplers {
    pub(super) fn declare(
        &mut self,
        model: BindingModel,
        slot: u32,
        comparison: bool,
        at: usize,
    ) -> Result<bool, ShaderError> {
        let slot = slot as usize;
        let bank = slot / SamplerUse::SLOTS;
        let entries = if bank == 0 {
            &mut self.first
        } else if model != BindingModel::Registers && slot < SamplerUse::LINKED_SLOTS {
            if self.more.len() < bank {
                self.more.resize_with(bank, Bank::default);
            }
            &mut self.more[bank - 1]
        } else {
            return Err(ShaderError::invalid(at, "DXBC sampler slot out of range"));
        };
        Ok(entries.declared[slot % SamplerUse::SLOTS]
            .replace(comparison)
            .is_some())
    }

    pub(super) fn reference(
        &mut self,
        slot: u32,
        texture: u32,
        op: Op,
        clamp: bool,
        at: usize,
    ) -> Result<(), ShaderError> {
        let missing = || ShaderError::invalid(at, "undeclared DXBC sampler");
        let slot = slot as usize;
        let bank = slot / SamplerUse::SLOTS;
        let entries = if bank == 0 {
            &mut self.first
        } else {
            self.more.get_mut(bank - 1).ok_or_else(missing)?
        };
        let index = slot % SamplerUse::SLOTS;
        if entries.declared[index].ok_or_else(missing)? != op.comparison_sample() {
            return Err(ShaderError::invalid(
                at,
                "DXBC sampling operation mismatches sampler mode",
            ));
        }
        let bit = 1 << index;
        let texture = texture as usize;
        entries.used[texture] |= bit;
        if op.gathers() {
            entries.gathers[texture] |= bit;
        } else if !op.lod_query() && !op.comparison_sample() {
            entries.filters[texture] |= bit;
        }
        if op.lod_query() || clamp {
            entries.lod |= bit;
        }
        Ok(())
    }

    pub(super) fn finish(
        &self,
        program: &mut Program,
        stage: ResourceStage,
        cubes: &[bool; TextureUse::SLOTS],
    ) {
        for (bank, entries) in std::iter::once(&self.first).chain(&self.more).enumerate() {
            let first = (bank * SamplerUse::SLOTS) as u32;
            let mut native = 0;
            let mut manual = entries.lod;
            let mut live = 0;
            for (texture, &cube) in cubes.iter().enumerate() {
                let mut used = entries.used[texture];
                live |= used;
                if cube || bank != 0 {
                    manual |= used;
                } else {
                    native |= entries.filters[texture];
                    manual |= entries.gathers[texture];
                }
                while used != 0 {
                    let slot = used.trailing_zeros();
                    let bit = 1 << slot;
                    program.sample_pairs.push(SamplePair {
                        stage,
                        texture_slot: texture as u32,
                        indexed_texture: program.indexed_textures & (1u128 << texture) != 0,
                        sampler_slot: first + slot,
                        comparison: entries.declared[slot as usize].unwrap(),
                        gather: entries.gathers[texture] & bit != 0,
                        filters: bank == 0
                            && entries.filters[texture] & bit != 0
                            && !program.indexed_sampler(first + slot),
                    });
                    used &= used - 1;
                }
            }
            while live != 0 {
                let slot = live.trailing_zeros();
                let indexed = program.indexed_sampler(first + slot);
                program.samplers.push(SamplerUse {
                    stage,
                    slot: first + slot,
                    comparison: entries.declared[slot as usize].unwrap(),
                    native: !indexed && native & (1 << slot) != 0,
                    manual: indexed || manual & (1 << slot) != 0,
                    indexed,
                });
                live &= live - 1;
            }
        }
        if !self.more.is_empty() {
            program
                .sample_pairs
                .sort_unstable_by_key(|p| (p.texture_slot, p.sampler_slot));
        }
    }
}
