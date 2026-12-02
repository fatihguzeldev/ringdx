use crate::graphics::{
    Rect,
    modern::{Draw, RASTER_REGION_SLOTS, Viewport},
};

pub(super) const BINDING: u32 = 8;

fn rectangle(viewport: Viewport, scissor: Option<Rect>, bounds: Rect) -> Rect {
    let scissor = scissor.unwrap_or(bounds);
    Rect {
        left: bounds.left.max(scissor.left).max(viewport.x.floor() as u32),
        top: bounds.top.max(scissor.top).max(viewport.y.floor() as u32),
        right: bounds
            .right
            .min(scissor.right)
            .min((viewport.x + viewport.width).floor() as u32),
        bottom: bounds
            .bottom
            .min(scissor.bottom)
            .min((viewport.y + viewport.height).floor() as u32),
    }
}

fn active(draw: &Draw<'_>, bounds: Rect, index: u32) -> Option<(Viewport, Rect)> {
    let (viewport, scissor) = draw.raster_regions.select(index)?;
    if viewport.width == 0.0 || viewport.height == 0.0 {
        return None;
    }
    let rect = rectangle(viewport, scissor, bounds);
    (rect.left < rect.right && rect.top < rect.bottom).then_some((viewport, rect))
}

pub(in crate::webgpu) fn regions_bounds(draw: &Draw<'_>, bounds: Rect) -> Rect {
    (0..draw.raster_regions.viewport_count() as u32)
        .filter_map(|index| active(draw, bounds, index).map(|(_, rect)| rect))
        .reduce(|a, b| Rect {
            left: a.left.min(b.left),
            top: a.top.min(b.top),
            right: a.right.max(b.right),
            bottom: a.bottom.max(b.bottom),
        })
        .unwrap_or(Rect {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        })
}

pub(super) fn words(draw: &Draw<'_>, bounds: Rect) -> [[u32; 12]; RASTER_REGION_SLOTS] {
    std::array::from_fn(|index| {
        active(draw, bounds, index as u32).map_or([0; 12], |(viewport, rect)| {
            [
                viewport.x.to_bits(),
                viewport.y.to_bits(),
                viewport.width.to_bits(),
                viewport.height.to_bits(),
                viewport.near.to_bits(),
                viewport.far.to_bits(),
                0,
                0,
                rect.left,
                rect.top,
                rect.right,
                rect.bottom,
            ]
        })
    })
}
