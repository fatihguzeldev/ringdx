//! Discard only invalidates defined contents. Preserve backing identity and
//! versioned state for aliases, outstanding work, and untouched rectangles.
use super::{
    Command, CommandList, Error, QueueType, Rect, Resource, ResourceHandle, ResourceState as S,
    Result,
};
use crate::graphics::modern::TextureAspect;

impl ResourceHandle {
    fn count(&self) -> u32 {
        match self {
            Self::Buffer(_) => 1,
            Self::Texture(t) => t.subresource_count() * (1 + u32::from(t.format().has_stencil())),
            Self::Feedback(m) => m.description().shape.count(),
        }
    }

    fn part(&self, index: u32) -> Result<(Resource, Option<[u32; 2]>)> {
        Ok(match self {
            Self::Buffer(b) => (Resource::Buffer(b.clone()), None),
            Self::Feedback(m) => {
                let shape = m.description().shape;
                let [w, h, _] = shape.extent(index);
                (Resource::Feedback(m.clone(), index as usize), Some([w, h]))
            }
            Self::Texture(t) => {
                let (index, aspect) = t.plane_index(index)?;
                let part = t.subresource(index)?;
                let extent = (t.layout().dimension == 3).then(|| part.extent());
                let resource = if aspect == TextureAspect::Stencil {
                    Resource::Stencil(part.color)
                } else {
                    Resource::Color(part.color)
                };
                (resource, extent)
            }
        })
    }
}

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
        let mut extent = None;
        let mut whole = rects.is_empty();
        for index in first..end {
            let (part, size) = resource.part(index)?;
            if !self.device().same_device(part.device()) {
                return Err(Error::INVALID_ARGUMENT);
            }
            let flags = part.tracking().resource_flags();
            let required = match self.kind() {
                QueueType::Direct if flags & 1 != 0 => S::RENDER_TARGET,
                QueueType::Direct if flags & 2 != 0 => S::DEPTH_WRITE,
                QueueType::Direct => S::COMMON,
                QueueType::Compute if flags & 4 != 0 => S::UNORDERED_ACCESS,
                _ => return Err(Error::INVALID_ARGUMENT),
            };
            if !rects.is_empty() {
                let [w, h] = size.ok_or(Error::INVALID_ARGUMENT)?;
                if index == first {
                    extent = size;
                    if rects.iter().any(|r| {
                        r.left > r.right || r.top > r.bottom || r.right > w || r.bottom > h
                    }) {
                        return Err(Error::INVALID_ARGUMENT);
                    }
                    whole = flags & 2 != 0 && covers(rects, w, h);
                } else if size != extent {
                    return Err(Error::INVALID_ARGUMENT);
                }
            }
            self.record(Ok(Command::Discard(part, required, whole)));
        }
        Ok(())
    }
}

// Only full coverage erases the last pattern. Check one scan line per
// vertical band, merging overlapping rectangles in left-to-right order.
fn covers(rects: &mut [Rect], width: u32, height: u32) -> bool {
    rects.sort_unstable_by_key(|r| r.left);
    let mut y = 0;
    while y < height {
        let (mut x, mut bottom) = (0, height);
        for r in rects.iter() {
            if r.left > x {
                break;
            }
            if r.top <= y && y < r.bottom && r.right > x {
                x = r.right;
                bottom = bottom.min(r.bottom);
                if x == width {
                    break;
                }
            }
        }
        if x < width {
            return false;
        }
        y = bottom;
    }
    true
}
