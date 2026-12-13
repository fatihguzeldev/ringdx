use super::*;
use crate::graphics::{Image, Rect, modern::DepthReadOnly};

#[derive(Clone, Copy)]
pub(crate) struct AttachmentRange {
    pub(crate) format: PixelFormat,
    mip: u32,
    first: u32,
    count: u32,
    read_only: DepthReadOnly,
}

impl Texture {
    pub(crate) fn attachment_range(
        &self,
        mip: u32,
        first: u32,
        count: u32,
        flags: u32,
    ) -> Result<AttachmentRange> {
        let layout = self.layout();
        if mip >= layout.mips
            || first >= layout.depth(mip)
            || flags != 0 && !self.format().is_depth()
            || flags & 2 != 0 && !self.format().has_stencil()
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let remaining = layout.depth(mip) - first;
        let count = if count == u32::MAX { remaining } else { count };
        if count == 0 || count > remaining {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(AttachmentRange {
            format: self.format(),
            mip,
            first,
            count,
            read_only: DepthReadOnly::from_bits(flags).ok_or(Error::INVALID_ARGUMENT)?,
        })
    }

    pub(crate) fn attachment(&self, range: AttachmentRange) -> Result<Attachment> {
        let layout = self.layout();
        let layer = |n: u32| -> Result<Texture> {
            let mut t = if layout.dimension == 4 {
                self.slice(range.mip, n)?
            } else {
                self.subresource(range.mip + n * layout.mips)?
            };
            // Capture physical storage without holding the public DXGI lease.
            t.lease = None;
            Ok(t)
        };
        let first = layer(range.first)?;
        let image = first.color.view_image(range.format)?;
        let mut attachment = Attachment {
            first: Plane::Texture(first, image),
            read_only: range.read_only,
            inactive: 0,
            layers: None,
        };
        if range.count > 1 {
            let mut rest = Vec::with_capacity((range.count - 1) as usize);
            let mut images = Vec::with_capacity(range.count as usize);
            images.push(attachment.image().clone());
            for n in 1..range.count {
                let t = layer(range.first + n)?;
                images.push(t.color.view_image(range.format)?);
                rest.push(t);
            }
            attachment.layers = Some(Box::new(Layers { rest, images }));
        }
        Ok(attachment)
    }
}

struct Layers {
    rest: Vec<Texture>,
    images: Vec<Image>,
}

enum Plane {
    Texture(Texture, Image),
    Buffer(BufferRenderTarget),
}

impl From<BufferRenderTarget> for Attachment {
    fn from(value: BufferRenderTarget) -> Self {
        Self {
            first: Plane::Buffer(value),
            layers: None,
            read_only: DepthReadOnly::default(),
            inactive: 0,
        }
    }
}

pub(crate) struct Attachment {
    first: Plane,
    layers: Option<Box<Layers>>,
    pub(crate) read_only: DepthReadOnly,
    pub(super) inactive: u32,
}

impl Attachment {
    pub(crate) fn extent(&self) -> [u32; 2] {
        [self.image().width(), self.image().height()]
    }

    pub(crate) fn textures(&self) -> impl Iterator<Item = &Texture> {
        let first = match &self.first {
            Plane::Texture(t, _) => Some(t),
            Plane::Buffer(_) => None,
        };
        first
            .into_iter()
            .chain(self.layers.iter().flat_map(|layers| &layers.rest))
    }

    pub(super) fn texture_at(&self, index: usize) -> &Texture {
        if index != 0 {
            return &self.layers.as_ref().unwrap().rest[index - 1];
        }
        let Plane::Texture(t, _) = &self.first else {
            unreachable!("buffer target")
        };
        t
    }

    pub(super) fn sample_pattern(&self) -> modern::SamplePattern {
        match &self.first {
            Plane::Texture(t, _) => t.sample_pattern(),
            Plane::Buffer(_) => modern::SamplePattern::Default,
        }
    }

    pub(super) fn layers(&self) -> Option<&[Image]> {
        self.layers.as_ref().map(|l| l.images.as_slice())
    }

    pub(in crate::direct3d::d3d12) fn image(&self) -> &Image {
        match &self.first {
            Plane::Texture(_, image) => image,
            Plane::Buffer(b) => b.image(),
        }
    }

    pub(super) fn buffer(&self) -> Option<&BufferRenderTarget> {
        match &self.first {
            Plane::Texture(_, _) => None,
            Plane::Buffer(b) => Some(b),
        }
    }

    pub(super) fn validate_color<'a>(&'a self, states: &mut GroupStates<'a>) -> Result<()> {
        if let Some(b) = self.buffer() {
            return b.validate(states);
        }
        for plane in self.textures() {
            states.access(&plane.color.tracking, S::RENDER_TARGET)?;
        }
        Ok(())
    }

    pub(super) fn validate_depth<'a>(
        &'a self,
        states: &mut GroupStates<'a>,
        output: Option<&OutputState>,
        positions: Option<&modern::SamplePositions>,
        may_write: bool,
        predicated: bool,
    ) -> Result<()> {
        let mask = self.read_only.bits();
        if let Some(o) = output {
            let r = &o.raster;
            if self.inactive & 1 != 0 && r.depth_test != crate::graphics::Compare::Always
                || self.inactive & 2 != 0 && (r.stencil.is_some() || r.ccw_stencil.is_some())
                || mask & 1 != 0 && r.depth_write
                || mask & 2 != 0
                    && [r.stencil, r.ccw_stencil]
                        .into_iter()
                        .flatten()
                        .any(|s| s.writes())
            {
                return Err(Error::INVALID_ARGUMENT);
            }
        }
        let usage = |bit| {
            if mask & bit != 0 {
                S::DEPTH_READ
            } else {
                S::DEPTH_WRITE
            }
        };
        for t in self.textures() {
            if self.inactive & 1 == 0 {
                let history = states.check_depth(&t.color, positions)?;
                if may_write && history == crate::direct3d::d3d12::state::DepthHistory::Unwritten {
                    states.set_depth(&t.color, positions, predicated)?;
                }
                states.access(&t.color.tracking, usage(1))?;
            }
            if self.inactive & 2 == 0
                && let Some(stencil) = &t.color.stencil
            {
                states.access(stencil, usage(2))?;
            }
        }
        Ok(())
    }
}

impl CommandList {
    pub fn set_render_targets(&mut self, colors: &[Texture], depth: Option<&Texture>) {
        let single = |t: &Texture| t.attachment(t.attachment_range(0, 0, 1, 0)?);
        if colors.len() > modern::COLOR_TARGET_SLOTS {
            self.record(Err(Error::INVALID_ARGUMENT));
            return;
        }
        let colors = colors.iter().map(single).collect::<Result<Vec<_>>>();
        match (colors, depth.map(single).transpose()) {
            (Ok(colors), Ok(depth)) => self.set_attachments(colors, depth),
            _ => self.record(Err(Error::INVALID_ARGUMENT)),
        }
    }

    pub(crate) fn clear_attachment(
        &mut self,
        target: &Attachment,
        color: [f32; 4],
        rects: Rc<[Rect]>,
    ) {
        if let Some(view) = target.buffer() {
            self.clear_buffer_target_rects(view, color, rects);
        } else {
            let images = target
                .layers()
                .unwrap_or_else(|| std::slice::from_ref(target.image()));
            for (plane, image) in target.textures().zip(images) {
                self.clear_render_target_rects(plane, image, color, rects.clone());
            }
        }
    }

    pub(crate) fn set_attachments(&mut self, colors: Vec<Attachment>, depth: Option<Attachment>) {
        self.record(self.attachment_command(colors, depth, AttachmentScope::Explicit))
    }

    pub(super) fn attachment_command(
        &self,
        colors: Vec<Attachment>,
        depth: Option<Attachment>,
        scope: AttachmentScope,
    ) -> Result<Command> {
        if self.kind() != QueueType::Direct || colors.len() > modern::COLOR_TARGET_SLOTS {
            return Err(Error::INVALID_ARGUMENT);
        }
        let mut shape = None;
        let mut ids = std::collections::HashSet::new();
        for (slot, view) in colors.iter().chain(&depth).enumerate() {
            let required = if slot == colors.len() { 2 } else { 1 };
            let (device, flags) = match &view.first {
                Plane::Texture(t, _) => (t.dxgi_device(), t.flags()),
                Plane::Buffer(b) => (b.buffer().device(), b.buffer().flags()),
            };
            let dims = (
                view.extent(),
                view.image().sample_count(),
                view.sample_pattern(),
                view.buffer().is_some(),
                view.layers().map_or(1, <[Image]>::len),
            );
            if flags & required == 0
                || !self.device().same_device(device)
                || shape.replace(dims).is_some_and(|prev| prev != dims)
            {
                return Err(Error::INVALID_ARGUMENT);
            }
            if colors.len() > 1 && slot < colors.len() {
                let duplicated = if let Some(b) = view.buffer() {
                    colors[..slot]
                        .iter()
                        .filter_map(Attachment::buffer)
                        .any(|other| b.overlaps(other))
                } else if view.layers.is_none() {
                    colors[..slot]
                        .iter()
                        .any(|prior| prior.image().id() == view.image().id())
                } else {
                    view.textures().any(|t| !ids.insert(t.color.image.id()))
                };
                if duplicated {
                    return Err(Error::INVALID_ARGUMENT);
                }
            }
        }
        Ok(Command::Graphics(Binding::Attachments(
            colors, depth, scope,
        )))
    }
    pub fn set_blend_factor(&mut self, factor: [f32; 4]) {
        self.record(if self.graphics() {
            Ok(Command::Graphics(Binding::Blend(factor)))
        } else {
            Err(Error::INVALID_ARGUMENT)
        });
    }

    pub fn set_stencil_reference(&mut self, reference: u32) {
        self.record(if self.graphics() {
            Ok(Command::Graphics(Binding::Stencil(reference as u8)))
        } else {
            Err(Error::INVALID_ARGUMENT)
        });
    }
}
