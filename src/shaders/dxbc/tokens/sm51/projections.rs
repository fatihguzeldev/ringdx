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
    token: u32,
    layout: u32,
    fixed: u32,
}

impl Usage {
    pub(super) fn is_buffer(&self, id: u32) -> bool {
        self.declarations
            .get(&(File::Srv, id))
            .is_some_and(|d| arrays::is_buffer(d.token))
    }

    pub(super) fn declare(&mut self, packet: &[u32], at: usize) -> Result<(), ShaderError> {
        let Some(&token) = packet.get(1) else {
            return Ok(());
        };
        let Some(file) = File::operand(token) else {
            return Ok(());
        };
        if packet.len() < 6 || self.declarations.len() >= MAX_INSTRUCTIONS {
            return Err(ShaderError::invalid(at, "SM5.1 descriptor declaration"));
        }
        self.declarations.insert(
            (file, packet[2]),
            Declaration {
                low: packet[3],
                high: packet[4],
                space: packet[packet.len() - 1],
                token: packet[0],
                layout: packet[5],
                fixed: 0,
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
        let declaration = self
            .declarations
            .get_mut(&(file, id))
            .ok_or_else(|| ShaderError::invalid(at, "SM5.1 undeclared resource"))?;
        // Check the original ID before adjacent fixed declarations can
        // share a wider physical range.
        if !(declaration.low..=declaration.high).contains(&index) {
            return Err(ShaderError::invalid(
                at,
                "DXBC register outside declared range",
            ));
        }
        // One more than the bank size already requires packing. This
        // bounds only occupancy accounting. The linker still checks
        // every instruction, including the rest of a saturated range.
        if declaration.fixed <= file.limit() as u32 && self.references.insert((file, id, index)) {
            declaration.fixed += 1;
        }
        // Separate declarations may share a packed range. Bound the scan
        // by the shader budget, independently of the resulting layout.
        if self.references.len() > MAX_INSTRUCTIONS {
            return Err(ShaderError::unsupported(at, "SM5.1 descriptor references"));
        }
        Ok(())
    }

    // Only the overflow retry pays for ordering separate declarations by
    // register. A gap or a change of table, space or exact layout ends a run.
    fn pack_adjacent(&self, dynamic: &mut Dynamic, link: &StageLink<'_>, excess: u32) -> u32 {
        let mut spans = Vec::new();
        for (&(file, id), d) in &self.declarations {
            if file != File::Srv
                || d.fixed == 0
                || d.high.checked_sub(d.low) != Some(d.fixed - 1)
                || d.high == u32::MAX
                || dynamic.ids.contains(&(file, id))
                || dynamic.native_srvs.contains(&id)
                || !(arrays::is_buffer(d.token) || textures::shape(d.token).is_some())
            {
                continue;
            }
            if let BindingRange::Root {
                visibility,
                table_end: Some(end),
            } = (link.lookup)(file, d.space, d.low)
                && d.high <= end
            {
                let layout = (visibility, end, d.token, d.layout);
                spans.push((d.space, d.low, d.high, layout, id));
            }
        }
        spans.sort_unstable();
        let mut runs: Vec<_> = spans
            .chunk_by(|a, b| a.0 == b.0 && a.2 + 1 == b.1 && a.3 == b.3)
            .filter_map(|run| {
                let width = run[run.len() - 1].2 - run[0].1 + 1;
                (run.len() > 1 && width > 2).then_some((width, run))
            })
            .collect();
        runs.sort_unstable_by_key(|&(width, _)| width);
        let mut saved = 0;
        for (width, run) in runs.into_iter().rev() {
            let bounds = (run[0].1, run[run.len() - 1].2);
            let status = run
                .iter()
                .any(|&(.., id)| dynamic.status_buffers.contains(&id));
            for &(.., id) in run {
                dynamic.joined_srvs.insert(id, bounds);
                dynamic.ids.insert((File::Srv, id));
                dynamic.finite_srvs.insert(id);
                if status {
                    dynamic.status_buffers.insert(id);
                }
            }
            saved += width - 2;
            if saved >= excess {
                break;
            }
        }
        saved
    }

    pub(super) fn widths(&self, dynamic: &mut Dynamic, link: &StageLink<'_>) -> [u32; 4] {
        let mut reserved = [0u32; 4];
        let mut tails = [0u32; 4];
        let mut occupied = link.shared.occupied;
        let mut sampler_arrays = Vec::new();
        let mut finite = Vec::new();
        for (
            &(file, id),
            &Declaration {
                low,
                high,
                space,
                token,
                fixed,
                ..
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
            let packable = file == File::Srv
                && matches!(binding, BindingRange::Root { table_end: Some(limit), .. } if end <= limit)
                && !dynamic.native_srvs.contains(&id)
                && (arrays::is_buffer(token) || textures::shape(token).is_some());
            if !dynamic.ids.contains(&(file, id)) {
                // A shader can exhaust the bank with fixed indices alone.
                // Rank by referenced slots saved, not the declared extent.
                if dynamic.pack_srvs && fixed > 2 && packable {
                    finite.push((fixed, id));
                }
                reserved[i] = reserved[i].saturating_add(fixed.max(1));
            } else if matches!(binding, BindingRange::Root { .. })
                && dynamic.pack_srv(token, id, low, end)
            {
                reserved[i] = reserved[i].saturating_add(2);
            } else if file == File::Sampler
                && !dynamic.native_samplers.contains(&id)
                && let BindingRange::Root {
                    table_end: Some(limit),
                    ..
                } = binding
                && end <= limit
                && end >= low
                && (end == u32::MAX
                    || (SamplerUse::SLOTS as u32..SamplerUse::LINKED_SLOTS as u32)
                        .contains(&(end - low)))
            {
                sampler_arrays.push((
                    id,
                    if end == u32::MAX {
                        None
                    } else {
                        Some(end - low + 1)
                    },
                ));
            } else if end == u32::MAX {
                dynamic.open_srvs |= file == File::Srv
                    && (textures::shape(token).is_some() || dynamic.status_buffers.contains(&id))
                    && !dynamic.native_srvs.contains(&id);
                tails[i] += 1;
            } else {
                let width = end.saturating_sub(low) + 1;
                if width > 2 && packable {
                    finite.push((width, id));
                }
                reserved[i] = reserved[i].saturating_add(width);
            }
        }
        let srv = File::Srv as usize;
        let sampler = File::Sampler as usize;
        // Finite arrays can fill the bank before a wide sampler gets its
        // metadata slot. On the wide layout, pack the fewest eligible ranges
        // needed to fit. Each packed range costs two SRVs.
        let mut needed = reserved[srv].saturating_add(tails[srv] + sampler_arrays.len() as u32);
        // Keep independently bound views whenever packing the original
        // ranges alone suffices. Never charge a joined span a second time.
        if dynamic.pack_srvs
            && needed > File::Srv.limit() as u32
            && finite.iter().map(|&(width, _)| width - 2).sum::<u32>()
                < needed - File::Srv.limit() as u32
        {
            let saved = self.pack_adjacent(dynamic, link, needed - File::Srv.limit() as u32);
            reserved[srv] -= saved;
            needed -= saved;
        }
        if needed > File::Srv.limit() as u32 {
            finite.sort_unstable();
            for (width, id) in finite.into_iter().rev() {
                if dynamic.joined_srvs.contains_key(&id) {
                    continue;
                }
                dynamic.finite_srvs.insert(id);
                if dynamic.pack_srvs {
                    dynamic.ids.insert((File::Srv, id));
                    reserved[srv] -= width - 2;
                }
                needed -= width - 2;
                if needed <= File::Srv.limit() as u32 {
                    break;
                }
            }
        }
        // Two open ranges retain the compact 128 x 16 fallback. A finite
        // wide sampler would multiply every projected texture by up to 2048
        // cases, so reserve its metadata before dividing the texture bank.
        for (id, count) in sampler_arrays {
            if (tails[srv] == 0
                || dynamic.open_srvs && (count.is_some() || link.shared.index_open_samplers))
                && reserved[srv].saturating_add(tails[srv]) < File::Srv.limit() as u32
            {
                dynamic.packed_samplers.insert(id);
                reserved[srv] += 1;
                reserved[sampler] = reserved[sampler].saturating_add(1);
            } else if let Some(count) = count {
                reserved[sampler] = reserved[sampler].saturating_add(count);
            } else {
                tails[sampler] += 1;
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

#[test]
fn scalar_srvs_keep_declared_id_bounds_root_tables_and_strides() {
    for (count, split_table, split_stride) in
        [(128, false, false), (129, true, false), (129, false, true)]
    {
        let mut words = vec![0x0005_0051, 0];
        for r in 17..17 + count {
            let stride = if split_stride && r > 81 { 4 } else { 8 };
            words.extend([0x0700_00a2, 0x0030_7000, r, r, r, stride, 5]);
        }
        words.extend([0x0200_0068, 1, 0x0400_009b, 1, 1, 1]);
        let first_index = words.len() + 5;
        for r in 17..17 + count {
            words.extend([0x0600_0079, 0x0010_0012, 0, 0x0020_7e46, r, r]);
        }
        words.push(0x0100_003e);
        words[1] = words.len() as u32;
        let lower = |words: &[u32]| {
            lower_linked(
                words,
                0,
                &mut StageLink {
                    shared: &mut RegisterLink::layered(),
                    lookup: &|_, _, r| BindingRange::Root {
                        visibility: 0,
                        table_end: Some(if split_table && r <= 81 { 81 } else { 145 }),
                    },
                },
            )
        };
        let (_, regs) = lower(&words).unwrap();
        if count == 128 {
            assert!(regs.buffers.is_empty());
        } else {
            assert_eq!(regs.buffers.len(), 1);
            assert_eq!(regs.buffers[0].count, 65);
            assert_eq!(regs.location(File::Srv, 2), (82, 5));
        }
        words[first_index] = 18; // t18 exists, but belongs to another ID.
        assert!(lower(&words).is_err());
    }
}

#[test]
fn adjacent_fixed_spans_share_slots_without_filling_unreferenced_gaps() {
    for (count, width, step) in [
        (65, 2, 2),
        (65, 3, 3),
        (65, 2, 3),
        (2305, 1, 1),  // More declarations than the original bank budget.
        (10383, 1, 1), // More IDs than the packed-reference budget.
    ] {
        let mut words = vec![0x0005_0051, 0];
        for id in 0..count {
            let low = 17 + id * step;
            words.extend([0x0600_00a1, 0x0030_7000, id, low, low + step - 1, 5]);
        }
        words.extend([0x0200_0068, 1, 0x0400_009b, 1, 1, 1]);
        for id in 0..count {
            for r in 0..width {
                words.extend([
                    0x0600_0079,
                    0x0010_0012,
                    0,
                    0x0020_7e46,
                    id,
                    17 + id * step + r,
                ]);
            }
        }
        words.push(0x0100_003e);
        words[1] = words.len() as u32;
        let lower = |words: &[u32], shared: &mut RegisterLink| {
            lower_linked(
                words,
                0,
                &mut StageLink {
                    shared,
                    lookup: &|_, _, _| BindingRange::Root {
                        visibility: 0,
                        table_end: Some(16 + count * step),
                    },
                },
            )
        };
        let mut link = RegisterLink::default();
        assert!(lower(&words, &mut link).is_err());
        let result = lower(&words, &mut link.wider().unwrap());
        if width < step {
            assert!(result.is_err());
        } else {
            let (_, regs) = result.unwrap();
            assert_eq!(regs.buffers.len(), 1);
            assert_eq!(regs.buffers[0].count, width * count);
            let last = words.len() - 2;
            words[last] = 17;
            assert!(lower(&words, &mut RegisterLink::layered()).is_err());
        }
    }
}

#[test]
fn large_fixed_ranges_still_validate_every_operand_after_the_bank_fills() {
    let previous_limit = 256 + SamplerUse::LINKED_SLOTS as u32;
    for (ranges, count) in [(1, previous_limit + 1), (18, 129)] {
        let last = 17 + count - 1;
        let mut words = vec![0x0005_0051, 0];
        for id in 0..ranges {
            // Distinct spaces and declarations, all sharing the same bounds.
            words.extend([0x0600_00a1, 0x0030_7000, id, 17, last, id]);
        }
        words.extend([0x0200_0068, 1, 0x0400_009b, 1, 1, 1]);
        for id in 0..ranges {
            for index in 17..=last {
                // bufinfo r0.x, t[id][index]
                words.extend([0x0600_0079, 0x0010_0012, 0, 0x0020_7e46, id, index]);
            }
        }
        let final_index = words.len() - 1;
        words.push(0x0100_003e);
        words[1] = words.len() as u32;
        let lower = |words: &[u32]| {
            lower_linked(
                words,
                0,
                &mut StageLink {
                    shared: &mut RegisterLink::layered(),
                    lookup: &|_, _, _| BindingRange::Root {
                        visibility: 0,
                        table_end: Some(last),
                    },
                },
            )
        };
        let (_, regs) = lower(&words).unwrap();
        for id in 0..ranges {
            assert_eq!(regs.buffer_array(id * 2).unwrap().count, count);
        }
        words[final_index] = last + 1;
        assert!(lower(&words).is_err());
    }
}
