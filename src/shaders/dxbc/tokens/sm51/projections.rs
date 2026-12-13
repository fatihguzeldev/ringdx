//! If neither the shader nor its root table declares a length, reserve the
//! remainder of the physical register bank. The root owner checks the live
//! descriptor extent against that reservation at each submission.
use super::*;

#[derive(Default)]
pub(super) struct Usage {
    declarations: BTreeMap<(File, u32), Declaration>,
    references: BTreeSet<(File, u32, u32)>,
}

struct Declaration {
    low: u32,
    high: u32,
    space: u32,
    buffer: bool,
}

impl Usage {
    pub(super) fn declare(&mut self, packet: &[u32], at: usize) -> Result<(), ShaderError> {
        let Some(&token) = packet.get(1) else {
            return Ok(());
        };
        let Some(file) = File::operand(token) else {
            return Ok(());
        };
        if packet.len() < 6 || self.declarations.len() >= 256 + SamplerUse::LINKED_SLOTS {
            return Err(ShaderError::invalid(at, "SM5.1 descriptor declaration"));
        }
        self.declarations.insert(
            (file, packet[2]),
            Declaration {
                low: packet[3],
                high: packet[4],
                space: packet[packet.len() - 1],
                buffer: matches!(packet[0] & 2047, 161 | 162),
            },
        );
        Ok(())
    }

    pub(super) fn reference(
        &mut self,
        file: File,
        id: u32,
        index: u32,
        at: usize,
    ) -> Result<(), ShaderError> {
        self.references.insert((file, id, index));
        if self.references.len() > 256 + SamplerUse::LINKED_SLOTS {
            return Err(ShaderError::unsupported(at, "SM5.1 descriptor references"));
        }
        Ok(())
    }

    pub(super) fn widths(
        &self,
        dynamic: &Dynamic,
        link: &StageLink<'_>,
        compute: bool,
    ) -> [u32; 4] {
        let mut reserved = [0u32; 4];
        let mut tails = [0u32; 4];
        let mut occupied = link.shared.occupied;
        for (
            &(file, id),
            &Declaration {
                low,
                high,
                space,
                buffer,
            },
        ) in &self.declarations
        {
            let i = file as usize;
            let binding = (link.lookup)(file, space, low);
            let end = match (high, &binding) {
                (
                    u32::MAX,
                    BindingRange::Root {
                        table_end: Some(end),
                        ..
                    },
                ) => *end,
                _ => high,
            };
            if file == File::Uav && low <= end {
                // ALL-visible registers can already be occupied by another
                // stage and still count only once against the shared bank.
                for (&(_, _, visibility), &slot) in link
                    .shared
                    .uavs
                    .range((space, low, 0)..=(space, end, u32::MAX))
                {
                    if visibility == binding.visibility() {
                        occupied &= !(1 << slot);
                    }
                }
            }
            if !dynamic.ids.contains(&(file, id)) {
                let refs = self
                    .references
                    .range((file, id, 0)..=(file, id, u32::MAX))
                    .count();
                reserved[i] = reserved[i].saturating_add(refs.max(1) as u32);
            } else if compute
                && buffer
                && matches!(binding, BindingRange::Root { .. })
                && dynamic.pack_buffer(id, low, end)
            {
                reserved[i] = reserved[i].saturating_add(2);
            } else if end == u32::MAX {
                tails[i] += 1;
            } else {
                reserved[i] = reserved[i].saturating_add(end.saturating_sub(low) + 1);
            }
        }
        let uav = File::Uav as usize;
        reserved[uav] = reserved[uav].saturating_add(occupied.count_ones());
        let mut widths = [0; 4];
        for file in [File::Cbv, File::Srv, File::Sampler, File::Uav] {
            let i = file as usize;
            let mut available = (file.limit() as u32).saturating_sub(reserved[i]);
            // An unconstrained sampler crossed with an independent texture
            // selector must fit the bounded switch expansion as a pair.
            if file == File::Sampler && dynamic.ids.iter().any(|&(f, _)| f == File::Srv) {
                available = available.min(SamplerUse::SLOTS as u32);
            }
            widths[i] = available.checked_div(tails[i]).unwrap_or(0);
        }
        widths
    }
}
