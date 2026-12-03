#[derive(Clone, Copy)]
pub(super) struct View<F> {
    pub(super) format: F,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) layers: usize,
    pub(super) texel_bytes: u32,
}

pub(super) fn pack<F: Copy + Eq>(
    views: &[Option<View<F>>; crate::shaders::dxbc::UAV_SLOTS],
    layer_limit: usize,
    merges: u32,
) -> Option<(u64, Vec<u64>)> {
    let slots: Vec<_> = views
        .iter()
        .enumerate()
        .filter_map(|(slot, view)| view.map(|view| (slot, view)))
        .collect();
    if slots.len() <= 8 {
        let packed = std::array::from_fn(|index| slots.get(index).map(|(_, view)| *view));
        let (bytes, groups) = exact(&packed, layer_limit, merges)?;
        return Some((
            bytes,
            groups
                .into_iter()
                .map(|group| {
                    slots
                        .iter()
                        .enumerate()
                        .fold(0, |result, (index, (slot, _))| {
                            result | (u64::from(group & (1 << index) != 0) << slot)
                        })
                })
                .collect(),
        ));
    }
    greedy(&slots, layer_limit, merges)
}

fn greedy<F: Copy + Eq>(
    views: &[(usize, View<F>)],
    layer_limit: usize,
    merges: u32,
) -> Option<(u64, Vec<u64>)> {
    let mut groups: Vec<_> = views
        .iter()
        .map(|(slot, view)| (1u64 << slot, *view))
        .collect();
    for _ in 0..merges {
        let mut best = None;
        for (start, (_, first)) in groups.iter().enumerate() {
            for (end, (_, second)) in groups.iter().enumerate().skip(start + 1) {
                if first.format != second.format || first.layers + second.layers > layer_limit {
                    continue;
                }
                let shape = View {
                    width: first.width.max(second.width),
                    height: first.height.max(second.height),
                    layers: first.layers + second.layers,
                    ..*first
                };
                let cost = bytes(shape)
                    - (if groups[start].0.count_ones() > 1 {
                        bytes(*first)
                    } else {
                        0
                    })
                    - (if groups[end].0.count_ones() > 1 {
                        bytes(*second)
                    } else {
                        0
                    });
                if best
                    .as_ref()
                    .is_none_or(|(minimum, _, _, _)| cost < *minimum)
                {
                    best = Some((cost, start, end, shape));
                }
            }
        }
        let (_, start, end, shape) = best?;
        let (mask, _) = groups.remove(end);
        groups[start] = (groups[start].0 | mask, shape);
    }
    let (bytes, masks) = groups
        .into_iter()
        .filter(|(mask, _)| mask.count_ones() > 1)
        .fold((0, Vec::new()), |(amount, mut result), (mask, view)| {
            result.push(mask);
            (amount + bytes(view), result)
        });
    Some((bytes, masks))
}

fn bytes<F>(view: View<F>) -> u64 {
    u64::from(view.width)
        * u64::from(view.height)
        * view.layers as u64
        * u64::from(view.texel_bytes)
}

fn exact<F: Copy + Eq>(
    views: &[Option<View<F>>; 8],
    layer_limit: usize,
    merges: u32,
) -> Option<(u64, Vec<u8>)> {
    let available = views.iter().enumerate().fold(0u8, |mask, (slot, view)| {
        mask | (u8::from(view.is_some()) << slot)
    });
    if available.count_ones() <= merges {
        return None;
    }
    let mut costs = [None; 256];
    let mut group = available;
    while group != 0 {
        let members = group.count_ones();
        if members > 1 && members <= merges + 1 {
            costs[group as usize] = footprint(views, group, layer_limit);
        }
        group = (group - 1) & available;
    }
    let mut best = None;
    search(&costs, available, merges, 0, &mut Vec::new(), &mut best);
    best
}

fn footprint<F: Copy + Eq>(
    views: &[Option<View<F>>; 8],
    group: u8,
    layer_limit: usize,
) -> Option<u64> {
    let mut members = views
        .iter()
        .enumerate()
        .filter(|&(slot, _)| group & (1 << slot) != 0)
        .map(|(_, view)| view.unwrap());
    let mut largest = members.next().unwrap();
    for view in members {
        if view.format != largest.format {
            return None;
        }
        largest.width = largest.width.max(view.width);
        largest.height = largest.height.max(view.height);
        largest.layers += view.layers;
    }
    (largest.layers <= layer_limit).then(|| {
        u64::from(largest.width)
            * u64::from(largest.height)
            * largest.layers as u64
            * u64::from(largest.texel_bytes)
    })
}

// Keep the lowest remaining slot separate or use it as the owner. Every
// disjoint grouping is visited once, and singleton slots need no shadow.
fn search(
    costs: &[Option<u64>; 256],
    remaining: u8,
    merges: u32,
    bytes: u64,
    groups: &mut Vec<u8>,
    best: &mut Option<(u64, Vec<u8>)>,
) {
    if best.as_ref().is_some_and(|(minimum, _)| bytes >= *minimum) {
        return;
    }
    if merges == 0 {
        *best = Some((bytes, groups.clone()));
        return;
    }
    if remaining.count_ones() <= merges {
        return;
    }
    let first = 1 << remaining.trailing_zeros();
    let rest = remaining ^ first;
    search(costs, rest, merges, bytes, groups, best);
    let mut members = rest;
    while members != 0 {
        let group = first | members;
        let saved = members.count_ones();
        if saved <= merges
            && let Some(cost) = costs[group as usize]
        {
            groups.push(group);
            search(
                costs,
                remaining ^ group,
                merges - saved,
                bytes + cost,
                groups,
                best,
            );
            groups.pop();
        }
        members = (members - 1) & rest;
    }
}

pub(super) type Origins = [[u32; 3]; crate::shaders::dxbc::UAV_SLOTS];

pub(super) fn pack_spatial<F: Copy + Eq>(
    views: &[Option<View<F>>; crate::shaders::dxbc::UAV_SLOTS],
    limits: [u32; 3],
    merges: u32,
) -> Option<(u64, Vec<u64>, Origins)> {
    struct Group<F> {
        format: F,
        extent: [u32; 3],
        mask: u64,
        texel_bytes: u32,
    }

    fn footprint(extent: [u32; 3], texel_bytes: u32) -> u64 {
        extent.into_iter().map(u64::from).product::<u64>() * u64::from(texel_bytes)
    }

    let mut groups: Vec<_> = views
        .iter()
        .enumerate()
        .filter_map(|(index, view)| {
            view.map(|view| Group {
                format: view.format,
                extent: [view.width, view.height, view.layers as u32],
                mask: 1 << index,
                texel_bytes: view.texel_bytes,
            })
        })
        .collect();
    let mut origins: Origins = [[0; 3]; crate::shaders::dxbc::UAV_SLOTS];
    for _ in 0..merges {
        let mut best = None;
        for (start, first) in groups.iter().enumerate() {
            for (end, second) in groups.iter().enumerate().skip(start + 1) {
                if first.format != second.format {
                    continue;
                }
                let shared = [first, second]
                    .into_iter()
                    .filter(|group| group.mask.count_ones() > 1)
                    .map(|group| footprint(group.extent, group.texel_bytes))
                    .sum::<u64>();
                for axis in [2, 0, 1] {
                    let mut extent =
                        std::array::from_fn(|dim| first.extent[dim].max(second.extent[dim]));
                    extent[axis] = first.extent[axis] + second.extent[axis];
                    if extent.iter().zip(limits).any(|(&size, limit)| size > limit) {
                        continue;
                    }
                    let bytes = footprint(extent, first.texel_bytes) - shared;
                    if best
                        .as_ref()
                        .is_none_or(|(minimum, _, _, _, _)| bytes < *minimum)
                    {
                        best = Some((bytes, start, end, axis, extent));
                    }
                }
            }
        }
        let (_, start, end, axis, extent) = best?;
        let mut shifted = groups.remove(end).mask;
        let first = &mut groups[start];
        first.mask |= shifted;
        while shifted != 0 {
            let slot = shifted.trailing_zeros() as usize;
            shifted &= shifted - 1;
            origins[slot][axis] += first.extent[axis];
        }
        first.extent = extent;
    }
    let (bytes, masks) = groups
        .into_iter()
        .filter(|group| group.mask.count_ones() > 1)
        .fold((0, Vec::new()), |(bytes, mut masks), group| {
            masks.push(group.mask);
            (bytes + footprint(group.extent, group.texel_bytes), masks)
        });
    Some((bytes, masks, origins))
}
