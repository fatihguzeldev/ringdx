//! Reserved images can be remapped or alias another image. Stage their
//! pattern tags by physical page, independently of the virtual mapping.
use super::{DepthHistory, Error, Result, SamplePositions};
use crate::graphics::{
    modern::{BufferMemory, multisample::DepthRegions},
    tiled::TileImage,
};
use std::{collections::BTreeMap, ops::Range};

#[derive(Default)]
pub(super) struct Pending(BTreeMap<u64, (BufferMemory, DepthRegions)>);

impl Pending {
    pub(super) fn check(
        &self,
        image: &TileImage,
        pattern: Option<SamplePositions>,
    ) -> Result<DepthHistory> {
        let mut unwritten = false;
        image.visit_reserved_pages(|page, bytes| {
            let stored = page.depth_regions().borrow();
            let regions = self.0.get(&page.id()).map_or(&*stored, |(_, r)| r);
            let mut covered = 0;
            let first = regions.partition_point(|(span, _)| span.end <= bytes.start);
            for (span, previous) in &regions[first..] {
                if span.start >= bytes.end {
                    break;
                }
                let overlap = span.end.min(bytes.end) - span.start.max(bytes.start);
                if *previous != pattern {
                    return Err(Error::INVALID_ARGUMENT);
                }
                covered += overlap;
            }
            unwritten |= covered < bytes.end - bytes.start;
            Ok::<_, Error>(())
        })?;
        Ok(if unwritten {
            DepthHistory::Unwritten
        } else {
            DepthHistory::Written(pattern)
        })
    }

    pub(super) fn set(
        &mut self,
        image: &TileImage,
        history: DepthHistory,
        predicated: bool,
    ) -> Result<()> {
        image.visit_reserved_pages(|page, bytes| {
            let (_, regions) = self
                .0
                .entry(page.id())
                .or_insert_with(|| (page.clone(), page.depth_regions().borrow().clone()));
            update(regions, bytes, history, predicated)
        })
    }

    pub(super) fn publish(self) {
        for (page, regions) in self.0.into_values() {
            *page.depth_regions().borrow_mut() = regions;
        }
    }
}

// Packed mip tails share a physical tile. Overwriting one level must
// preserve its neighbours, including after the page changes owner.
fn update(
    regions: &mut DepthRegions,
    bytes: Range<u32>,
    history: DepthHistory,
    predicated: bool,
) -> Result<()> {
    let lo = regions.partition_point(|(span, _)| span.end <= bytes.start);
    let hi = regions.partition_point(|(span, _)| span.start < bytes.end);
    let touched = &regions[lo..hi];
    if predicated
        && touched
            .iter()
            .any(|(_, p)| DepthHistory::Written(*p) != history)
    {
        return Err(Error::UNSUPPORTED);
    }
    let left = touched
        .first()
        .filter(|(s, _)| s.start < bytes.start)
        .map(|(s, p)| (s.start..bytes.start, *p));
    let right = touched
        .last()
        .filter(|(s, _)| s.end > bytes.end)
        .map(|(s, p)| (bytes.end..s.end, *p));
    let replacement = match history {
        DepthHistory::Unwritten => None,
        DepthHistory::Written(pattern) => Some((bytes, pattern)),
    };
    regions.splice(lo..hi, left.into_iter().chain(replacement).chain(right));
    Ok(())
}

#[test]
fn packed_mips_keep_independent_tags() {
    use DepthHistory::*;
    let mut spans = vec![(0..65536, None)];
    let custom = SamplePositions::new(1, 1, &[[-2, 1]]);
    update(&mut spans, 1024..2048, Written(custom), false).unwrap();
    assert_eq!(
        spans,
        [(0..1024, None), (1024..2048, custom), (2048..65536, None)]
    );
    assert_eq!(
        update(&mut spans, 1024..4096, Written(None), true),
        Err(Error::UNSUPPORTED)
    );
    update(&mut spans, 1024..2048, Unwritten, false).unwrap();
    assert_eq!(spans, [(0..1024, None), (2048..65536, None)]);
    update(&mut spans, 0..65536, Written(None), false).unwrap();
    assert_eq!(spans, [(0..65536, None)]);
}
