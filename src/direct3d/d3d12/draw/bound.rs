//! Bound clears select attachments when the stream executes. In a bundle
//! these are the invoking list's attachments, including active pass slots.
use super::*;
use crate::graphics::{
    Clear, Image, Rect, TypedFormat,
    modern::{Predicate, TextureMutation},
};

pub(crate) enum Bound {
    Color {
        slot: usize,
        value: [u32; 4],
        regions: Vec<[u32; 6]>,
    },
    Depth {
        flags: u32,
        depth: f32,
        stencil: u8,
        regions: Vec<[u32; 6]>,
    },
}

impl CommandList {
    pub(crate) fn clear_bound(&mut self, clears: Vec<Bound>) -> Result<()> {
        if !self.graphics() {
            return Err(Error::INVALID_ARGUMENT);
        }
        for clear in clears {
            self.record(Ok(Command::Bound(clear)));
        }
        Ok(())
    }
}

impl Bound {
    fn attachment<'a>(&self, graphics: &Graphics<'a>) -> Result<&'a Attachment> {
        match self {
            Self::Color { slot, .. } => graphics.targets.get(*slot),
            Self::Depth { .. } => graphics.depth,
        }
        .ok_or(Error::INVALID_ARGUMENT)
    }

    fn regions(&self) -> &[[u32; 6]] {
        match self {
            Self::Color { regions, .. } | Self::Depth { regions, .. } => regions,
        }
    }

    fn planes<'a>(
        &'a self,
        attachment: &'a Attachment,
    ) -> impl Iterator<Item = (usize, Option<Rect>)> + 'a {
        let [width, height] = attachment.extent();
        let layers = attachment.layers().map_or(1, |v| v.len()) as u32;
        let full = [0, 0, 0, width, height, layers];
        let regions = self.regions();
        regions
            .iter()
            .copied()
            .chain(regions.is_empty().then_some(full))
            .flat_map(move |[left, top, front, right, bottom, back]| {
                let rect = Rect {
                    left,
                    top,
                    right: right.min(width),
                    bottom: bottom.min(height),
                };
                let valid = rect.left < rect.right && rect.top < rect.bottom;
                let area = (rect != attachment.image().bounds()).then_some(rect);
                (front..if valid { back.min(layers) } else { 0 })
                    .map(move |slice| (slice as usize, area))
            })
    }

    pub(in crate::direct3d::d3d12) fn validate<'a>(
        &self,
        graphics: &Graphics<'a>,
        states: &mut GroupStates<'a>,
        renderer: &impl Renderer,
        predicated: bool,
    ) -> Result<()> {
        let view = self.attachment(graphics)?;
        match self {
            Self::Depth { flags, .. } => {
                let flags = if view.image().format().has_stencil() {
                    *flags
                } else {
                    flags & 1
                };
                if flags & (view.read_only.bits() | view.inactive) != 0 {
                    return Err(Error::INVALID_ARGUMENT);
                }
                for (i, _) in self.planes(view) {
                    let plane = &view.texture_at(i).color;
                    if flags & 1 != 0 {
                        states.access(&plane.tracking, S::DEPTH_WRITE)?;
                        states.set_depth(plane, graphics.positions, predicated)?;
                    }
                    if flags & 2 != 0 {
                        states.access(
                            plane.stencil.as_deref().ok_or(Error::INVALID_ARGUMENT)?,
                            S::DEPTH_WRITE,
                        )?;
                    }
                }
            }
            Self::Color { .. } => {
                if let Some(buffer) = view.buffer() {
                    if !renderer.supports_pattern_clear() {
                        return Err(Error::UNSUPPORTED);
                    }
                    return buffer.validate(states);
                }
                if matches!(view.image().format(), PixelFormat::Typed(t) if t.is_integer())
                    && !renderer.supports_integer_target_clear()
                {
                    return Err(Error::UNSUPPORTED);
                }
                for (i, _) in self.planes(view) {
                    states.access(&view.texture_at(i).color.tracking, S::RENDER_TARGET)?;
                }
            }
        }
        Ok(())
    }

    pub(in crate::direct3d::d3d12) fn encode(
        &self,
        graphics: &Graphics<'_>,
        renderer: &mut impl Renderer,
        predicate: Option<&Predicate>,
    ) -> Result<()> {
        let view = self.attachment(graphics)?;
        for (i, rect) in self.planes(view) {
            let image = view
                .layers()
                .map_or_else(|| view.image(), |layers| &layers[i]);
            let rects = rect.as_slice();
            match self {
                Self::Depth {
                    flags,
                    depth,
                    stencil,
                    ..
                } => {
                    let depth = (flags & 1 != 0).then_some(*depth);
                    let stencil =
                        (flags & 2 != 0 && image.format().has_stencil()).then_some(*stencil);
                    if depth.is_none() && stencil.is_none() {
                        continue;
                    }
                    if let Some(test) = predicate {
                        renderer.mutate_texture_predicated(
                            TextureMutation::ClearDepthStencil(image, depth, stencil, rects),
                            test,
                        )?;
                    } else {
                        renderer.clear_depth_stencil_rects(image, depth, stencil, rects)?;
                    }
                }
                Self::Color { value, .. } => {
                    let color = value.map(f32::from_bits);
                    if let PixelFormat::Typed(t) = image.format()
                        && t.is_integer()
                    {
                        integer(renderer, view, image, t, *value, rects, predicate)?;
                    } else if let Some(buffer) = view.buffer() {
                        buffer.clear(renderer, color, rects, predicate)?;
                    } else if let Some(test) = predicate {
                        renderer.mutate_texture_predicated(
                            TextureMutation::ClearColor(image, color, rects),
                            test,
                        )?;
                    } else {
                        renderer.clear(Clear {
                            target: image,
                            depth: None,
                            rects,
                            color: Some(color),
                            z: None,
                            stencil: None,
                        })?;
                    }
                }
            }
        }
        Ok(())
    }
}

fn integer(
    renderer: &mut impl Renderer,
    view: &Attachment,
    image: &Image,
    t: TypedFormat,
    value: [u32; 4],
    rects: &[Rect],
    predicate: Option<&Predicate>,
) -> Result<()> {
    let layout = t.buffer_view().ok_or(Error::UNSUPPORTED)?;
    if let Some(target) = view.buffer() {
        let (pattern, count) = layout.clear_pattern(value, false);
        let output = target.output();
        let rect = rects.first().copied().unwrap_or_else(|| image.bounds());
        let at = |x| output.offset + x * t.bytes_per_pixel();
        renderer.clear_modern_buffer_pattern(
            &output.buffer,
            at(rect.left)..at(rect.right),
            &pattern[..count],
            predicate,
        )?;
    } else {
        renderer.clear_integer_target(
            image,
            layout.integer_clear_channels(value),
            rects,
            predicate,
        )?;
    }
    Ok(())
}
