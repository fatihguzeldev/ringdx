use super::{
    Buffer, Color, Command, CommandList, Error, QueueType, Rc, Rect, ResourceState as S, Result,
    Texture,
};
use crate::{
    direct3d::d3d12::state::GroupStates,
    graphics::{
        BlitCompletion, BufferImageCopy, Image, Renderer,
        modern::{BufferMemory, ColorFamily, Predicate, TextureMutation},
    },
};

pub(in crate::direct3d::d3d12) enum Copy {
    Linear {
        buffer: Buffer,
        texture: Rc<Color>,
        layout: BufferImageCopy,
        length: u32,
    },
    Region {
        src: Rc<Color>,
        source_image: Image,
        dst: Rc<Color>,
        region: Rect,
        origin: [u32; 2],
    },
}

impl CommandList {
    pub fn copy_texture_region(
        &mut self,
        dst: &Texture,
        origin: [u32; 2],
        src: &Texture,
        region: Rect,
    ) {
        self.record((|| {
            let [x, y] = origin;
            let [width, height] = dst.extent();
            if self.kind() == QueueType::Bundle
                || !self.device().same_device(src.dxgi_device())
                || !self.device().same_device(dst.dxgi_device())
                || src.color.image.id() == dst.color.image.id()
                || src.format() != dst.format()
                    && (src.format().is_depth()
                        || dst.format().is_depth()
                        || !ColorFamily::copy_compatible(src.format(), dst.format()))
                || src.sample_count() > 1 && src.sample_pattern() != dst.sample_pattern()
                || src.sample_count() != dst.sample_count()
                || (src.sample_count() != 1 || src.format().is_depth())
                    && (origin != [0, 0]
                        || region != src.color.image.bounds()
                        || src.extent() != dst.extent())
                || region.left >= region.right
                || region.top >= region.bottom
                || region.right > src.extent()[0]
                || region.bottom > src.extent()[1]
                || x.checked_add(region.right - region.left)
                    .is_none_or(|n| n > width)
                || y.checked_add(region.bottom - region.top)
                    .is_none_or(|n| n > height)
            {
                return Err(Error::INVALID_ARGUMENT);
            }
            if src.format().block_bytes() == 0 {
                return Err(Error::UNSUPPORTED);
            }
            let to = Rect {
                left: x,
                top: y,
                right: x + (region.right - region.left),
                bottom: y + (region.bottom - region.top),
            };
            if src.color.image.region_layout(region).is_err()
                || dst.color.image.region_layout(to).is_err()
            {
                return Err(Error::INVALID_ARGUMENT);
            }
            Ok(Command::TextureCopy(Copy::Region {
                src: src.color.clone(),
                // A single-sample copy uses a byte-compatible source view.
                // Multisample storage must pack each native sample in its own format.
                source_image: if src.sample_count() == 1 {
                    src.color.view_image(dst.format())?
                } else {
                    src.color.image.clone()
                },
                dst: dst.color.clone(),
                region,
                origin,
            }))
        })())
    }

    pub fn copy_buffer_texture(
        &mut self,
        buffer: &Buffer,
        texture: &Texture,
        mut layout: BufferImageCopy,
    ) {
        self.record((|| {
            if self.kind() == QueueType::Bundle
                || !self.device().same_device(buffer.device())
                || !self.device().same_device(texture.dxgi_device())
            {
                return Err(Error::INVALID_ARGUMENT);
            }
            let length = layout
                .byte_len(&texture.color.image)
                .ok_or(Error::INVALID_ARGUMENT)?;
            layout.offset = buffer.offset(layout.offset, length)?;
            Ok(Command::TextureCopy(Copy::Linear {
                buffer: buffer.clone(),
                texture: texture.color.clone(),
                layout,
                length,
            }))
        })())
    }
}

impl Copy {
    pub(in crate::direct3d::d3d12) fn preflight<'a>(
        &'a self,
        states: &mut GroupStates<'a>,
        positions: Option<&crate::graphics::modern::SamplePositions>,
        predicated: bool,
    ) -> Result<()> {
        match self {
            Self::Linear {
                buffer,
                texture,
                layout,
                length,
            } => {
                let (b, t) = if layout.to_image {
                    (S::COPY_SOURCE, S::COPY_DEST)
                } else {
                    (S::COPY_DEST, S::COPY_SOURCE)
                };
                states.access_buffer_range(buffer, b, layout.offset..layout.offset + length)?;
                states.access(&texture.tracking, t)
            }
            Self::Region { src, dst, .. } => {
                states.access(&src.tracking, S::COPY_SOURCE)?;
                states.access(&dst.tracking, S::COPY_DEST)?;
                if src.depth_positions.is_some() {
                    states.check_depth(src, positions)?;
                    states.set_depth(dst, positions, predicated)?;
                }
                Ok(())
            }
        }
    }
    pub(in crate::direct3d::d3d12) fn encode(
        &self,
        renderer: &mut impl Renderer,
        predicate: Option<&Predicate>,
        deliver: &mut impl FnMut(BlitCompletion),
    ) -> Result<()> {
        match self {
            Self::Linear {
                buffer,
                texture,
                layout,
                length,
            } => {
                let image = &texture.image;
                if let Some(test) = predicate {
                    // Preserve the original destination and row padding while the
                    // predicate is still GPU-owned.
                    let scratch = BufferMemory::zeroed(*length);
                    let mut copy = *layout;
                    copy.offset = 0;
                    copy.to_image = false;
                    if !layout.to_image {
                        renderer.copy_modern_buffer(
                            buffer.memory(),
                            layout.offset,
                            &scratch,
                            0,
                            *length,
                        )?;
                    }
                    renderer.copy_buffer_image(&scratch, image, copy)?;
                    if layout.to_image {
                        renderer.copy_modern_buffer_predicated(
                            buffer.memory(),
                            layout.offset,
                            &scratch,
                            0,
                            *length,
                            test,
                        )?;
                        copy.to_image = true;
                        renderer.copy_buffer_image(&scratch, image, copy)?;
                    } else {
                        renderer.copy_modern_buffer_predicated(
                            &scratch,
                            0,
                            buffer.memory(),
                            layout.offset,
                            *length,
                            test,
                        )?;
                    }
                } else {
                    renderer.copy_buffer_image(buffer.memory(), image, *layout)?;
                }
                if !layout.to_image {
                    buffer.publish_mapped(
                        renderer,
                        layout.offset..layout.offset + length,
                        deliver,
                    )?;
                }
            }
            Self::Region {
                source_image,
                dst,
                region,
                origin,
                ..
            } => {
                if let Some(test) = predicate {
                    renderer.mutate_texture_predicated(
                        TextureMutation::Copy {
                            source: source_image,
                            dest: &dst.image,
                            region: *region,
                            origin: *origin,
                        },
                        test,
                    )?;
                } else {
                    renderer.copy_rect(source_image, *region, &dst.image, origin[0], origin[1])?;
                }
            }
        }
        Ok(())
    }
}
