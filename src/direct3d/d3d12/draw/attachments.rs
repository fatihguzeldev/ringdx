use super::*;
use crate::graphics::{Image, modern::DepthReadOnly};

#[derive(Clone, Copy)]
pub(crate) struct AttachmentRange {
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
        let mut attachment = Attachment {
            first,
            read_only: range.read_only,
            layers: None,
        };
        if range.count > 1 {
            let mut rest = Vec::with_capacity((range.count - 1) as usize);
            let mut images = Vec::with_capacity(range.count as usize);
            images.push(attachment.first.color.image.clone());
            for n in 1..range.count {
                let t = layer(range.first + n)?;
                images.push(t.color.image.clone());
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

pub(crate) struct Attachment {
    first: Texture,
    layers: Option<Box<Layers>>,
    pub(crate) read_only: DepthReadOnly,
}

impl Attachment {
    pub(crate) fn extent(&self) -> [u32; 2] {
        self.first.extent()
    }

    pub(crate) fn textures(&self) -> impl Iterator<Item = &Texture> {
        std::iter::once(&self.first).chain(self.layers.iter().flat_map(|layers| &layers.rest))
    }

    pub(super) fn sample_pattern(&self) -> modern::SamplePattern {
        self.first.sample_pattern()
    }

    pub(super) fn layers(&self) -> Option<&[Image]> {
        self.layers.as_ref().map(|l| l.images.as_slice())
    }

    pub(super) fn image(&self) -> &Image {
        &self.first.color.image
    }

    pub(super) fn validate_depth<'a>(
        &'a self,
        states: &mut GroupStates<'a>,
        output: Option<&OutputState>,
    ) -> Result<()> {
        let mask = self.read_only.bits();
        if let Some(o) = output {
            let r = &o.raster;
            if mask & 1 != 0 && r.depth_write
                || mask & 2 != 0
                    && [r.stencil, r.ccw_stencil]
                        .into_iter()
                        .flatten()
                        .any(|s| s.writes())
            {
                return Err(Error::INVALID_ARGUMENT);
            }
        }
        let read = mask & 1 != 0 && (mask & 2 != 0 || !self.image().format().has_stencil());
        for t in self.textures() {
            states.access(
                &t.color.tracking,
                if read { S::DEPTH_READ } else { S::DEPTH_WRITE },
            )?;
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

    pub(crate) fn set_attachments(&mut self, colors: Vec<Attachment>, depth: Option<Attachment>) {
        self.record((|| {
            if self.kind() != QueueType::Direct || colors.len() > modern::COLOR_TARGET_SLOTS {
                return Err(Error::INVALID_ARGUMENT);
            }
            let mut shape = None;
            let mut ids = std::collections::HashSet::new();
            for (slot, view) in colors.iter().chain(&depth).enumerate() {
                let required = if slot == colors.len() { 2 } else { 1 };
                let t = &view.first;
                let dims = (
                    t.extent(),
                    t.sample_count(),
                    t.sample_pattern(),
                    view.layers().map_or(1, <[Image]>::len),
                );
                if t.flags() & required == 0
                    || !self.device().same_device(t.dxgi_device())
                    || shape.replace(dims).is_some_and(|prev| prev != dims)
                {
                    return Err(Error::INVALID_ARGUMENT);
                }
                if colors.len() > 1 && slot < colors.len() {
                    let duplicated = if view.layers.is_none() {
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
            Ok(Command::Graphics(Binding::Attachments(colors, depth)))
        })());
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
