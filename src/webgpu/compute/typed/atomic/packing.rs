#[derive(Clone, Copy)]
pub(super) struct Item {
    pub(super) bytes: u64,
    pub(super) alignment: u64,
}

struct Orders {
    end: Vec<u64>,
    last: Vec<usize>,
}

impl Orders {
    fn new(items: &[Item], start: u64, limit: u64) -> Self {
        let count = 1 << items.len();
        let mut end = vec![u64::MAX; count];
        let mut last = vec![0; count];
        end[0] = start;
        for mask in 1..count {
            for (index, item) in items.iter().enumerate() {
                let bit = 1 << index;
                if mask & bit == 0 {
                    continue;
                }
                let Some(candidate) = end[mask ^ bit]
                    .checked_next_multiple_of(item.alignment)
                    .and_then(|start| start.checked_add(item.bytes))
                else {
                    continue;
                };
                if candidate <= limit && candidate < end[mask] {
                    end[mask] = candidate;
                    last[mask] = index;
                }
            }
        }
        Self { end, last }
    }

    fn place(&self, mut mask: usize, group: usize, items: &[Item], output: &mut [(usize, u64)]) {
        while mask != 0 {
            let index = self.last[mask];
            mask ^= 1 << index;
            output[index] = (
                group,
                self.end[mask].next_multiple_of(items[index].alignment),
            );
        }
    }
}

// Only spill-sized views can move. Multi-page views reserve contiguous pages
// before this search, and their unused bytes can still hold small views.
pub(super) fn exact(items: &[Item], occupied: &[u64], limit: u64) -> Option<Vec<(usize, u64)>> {
    if items.len() > 8 {
        return best_fit(items, occupied, limit);
    }
    let count = 1 << items.len();
    let full = count - 1;
    let mut costs = vec![(usize::MAX, u64::MAX); count];
    costs[0] = (0, 0);
    let empty = Orders::new(items, 0, limit);
    let mut history = Vec::new();

    for (group, start) in occupied
        .iter()
        .copied()
        .chain(std::iter::repeat_n(0, items.len()))
        .enumerate()
    {
        let fresh = group >= occupied.len();
        let existing = (!fresh
            && items
                .iter()
                .any(|item| start.next_multiple_of(item.alignment) + item.bytes <= limit))
        .then(|| Orders::new(items, start, limit));
        let orders = if fresh {
            &empty
        } else if let Some(orders) = &existing {
            orders
        } else {
            continue;
        };
        let mut next = costs.clone();
        let mut chosen = vec![0u8; count];
        for (placed, &(added, size)) in costs.iter().enumerate() {
            if added == usize::MAX {
                continue;
            }
            let unplaced = full ^ placed;
            let mut subset = unplaced;
            while subset != 0 {
                let end = orders.end[subset];
                if end != u64::MAX {
                    let candidate = (added + usize::from(fresh), size + (end - start));
                    if candidate < next[placed | subset] {
                        next[placed | subset] = candidate;
                        chosen[placed | subset] = subset as u8;
                    }
                }
                subset = (subset - 1) & unplaced;
            }
        }
        history.push((group, chosen));
        costs = next;
    }

    let (added, _) = costs[full];
    if added == usize::MAX {
        return None;
    }
    let mut next_fresh = occupied.len() + added;
    let mut output = vec![(0, 0); items.len()];
    let mut remaining = full;
    for (group, chosen) in history.into_iter().rev() {
        let mask = usize::from(chosen[remaining]);
        if mask == 0 {
            continue;
        }
        if group >= occupied.len() {
            next_fresh -= 1;
            empty.place(mask, next_fresh, items, &mut output);
        } else {
            Orders::new(items, occupied[group], limit).place(mask, group, items, &mut output);
        }
        remaining ^= mask;
    }
    Some(output)
}

fn best_fit(items: &[Item], occupied: &[u64], limit: u64) -> Option<Vec<(usize, u64)>> {
    let mut order: Vec<_> = (0..items.len()).collect();
    order.sort_unstable_by_key(|&index| std::cmp::Reverse(items[index].bytes));
    let mut used = occupied.to_vec();
    let mut placements = vec![(0, 0); items.len()];
    for index in order {
        let item = items[index];
        if item.bytes > limit {
            return None;
        }
        let existing = used
            .iter()
            .enumerate()
            .filter_map(|(group, extent)| {
                let aligned = extent.checked_next_multiple_of(item.alignment)?;
                let end = aligned.checked_add(item.bytes)?;
                (end <= limit).then_some((limit - end, group, aligned))
            })
            .min();
        let (group, offset) = existing.map_or_else(
            || {
                let group = used.len();
                used.push(0);
                (group, 0)
            },
            |(_, group, offset)| (group, offset),
        );
        used[group] = offset + item.bytes;
        placements[index] = (group, offset);
    }
    Some(placements)
}
