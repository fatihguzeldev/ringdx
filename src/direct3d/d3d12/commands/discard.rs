//! Discard only invalidates defined contents. Preserve backing identity and
//! versioned state for aliases, outstanding work, and untouched rectangles.
use super::{
    Command, CommandList, Error, QueueType, Rect, ResourceHandle, ResourceState as S, Result,
};
impl CommandList {
    pub(crate) fn discard_resource(
        &mut self,
        resource: ResourceHandle,
        range: Option<(u32, u32)>,
        rects: &mut [Rect],
    ) -> Result<()> {
        let total = resource.count();
        let (first, count) = range.unwrap_or((0, total));
        let end = first
            .checked_add(count)
            .filter(|&end| count != 0 && end <= total)
            .ok_or(Error::INVALID_ARGUMENT)?;
        let (part, size) = resource.part(first)?;
        if !self.device().same_device(part.device()) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let flags = part.tracking().resource_flags();
        let required = match self.kind() {
            QueueType::Direct if flags & 1 != 0 => S::RENDER_TARGET,
            QueueType::Direct if flags & 2 != 0 => S::DEPTH_WRITE,
            // No required state bits for other direct-list resources.
            QueueType::Direct => S::COMMON,
            QueueType::Compute if flags & 4 != 0 => S::UNORDERED_ACCESS,
            _ => return Err(Error::INVALID_ARGUMENT),
        };
        let mut whole = rects.is_empty();
        if !whole {
            let [w, h] = size.ok_or(Error::INVALID_ARGUMENT)?;
            if rects
                .iter()
                .any(|r| r.left > r.right || r.top > r.bottom || r.right > w || r.bottom > h)
            {
                return Err(Error::INVALID_ARGUMENT);
            }
            for index in first + 1..end {
                if resource.part(index)?.1 != size {
                    return Err(Error::INVALID_ARGUMENT);
                }
            }
            whole = flags & 2 != 0 && covers(rects, w, h)?;
        }
        self.record(Ok(Command::Access(part, required, whole)));
        for index in first + 1..end {
            let (part, _) = resource.part(index)?;
            self.record(Ok(Command::Access(part, required, whole)));
        }
        Ok(())
    }
}

// Track the end of the covered prefix on each scanline. Sweep along the
// cheaper axis so horizontal and vertical strips both take linear work.
fn covers(rects: &mut [Rect], width: u32, height: u32) -> Result<bool> {
    if let [r] = rects {
        return Ok([r.left, r.top, r.right, r.bottom] == [0, 0, width, height]);
    }
    let widths: u64 = rects.iter().map(|r| u64::from(r.right - r.left)).sum();
    let heights: u64 = rects.iter().map(|r| u64::from(r.bottom - r.top)).sum();
    let bounds = |r: &Rect| {
        if widths < heights {
            [r.top, r.left, r.bottom, r.right]
        } else {
            [r.left, r.top, r.right, r.bottom]
        }
    };
    let (width, height) = if widths < heights {
        (height, width)
    } else {
        (width, height)
    };
    rects.sort_unstable_by_key(|r| bounds(r)[0]);
    let mut covered = Vec::new();
    covered
        .try_reserve_exact(height as usize)
        .map_err(|_| Error::OUT_OF_MEMORY)?;
    covered.resize(height as usize, 0);
    for r in rects {
        let [left, top, right, bottom] = bounds(r);
        for x in &mut covered[top as usize..bottom as usize] {
            if left <= *x {
                *x = (*x).max(right);
            }
        }
    }
    Ok(covered.iter().all(|&x| x == width))
}

#[test]
fn discard_coverage_detects_a_gap_on_either_axis() {
    for vertical in [false, true] {
        let mut strips: Vec<_> = (0..16384)
            .rev()
            .map(|i| {
                if vertical {
                    Rect {
                        left: i,
                        top: 0,
                        right: i + 1,
                        bottom: 16384,
                    }
                } else {
                    Rect {
                        left: 0,
                        top: i,
                        right: 16384,
                        bottom: i + 1,
                    }
                }
            })
            .collect();
        assert!(covers(&mut strips, 16384, 16384).unwrap());
        strips.swap_remove(700);
        assert!(!covers(&mut strips, 16384, 16384).unwrap());
    }
}
