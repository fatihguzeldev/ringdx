use super::{
    Buffer, Color, Command, CommandList, Error, QueueType, Rc, Rect, ResourceState as S, Result,
    Texture,
};
use crate::{
    direct3d::d3d12::state::GroupStates,
    graphics::{
        BlitCompletion, BufferImageCopy, Image, Renderer,
        modern::{BufferMemory, ColorFamily, Predicate, TextureAspect, TextureMutation},
    },
};

pub(in crate::direct3d::d3d12) enum Copy {
    Linear {
        buffer: Buffer,
        texture: Rc<Color>,
        layout: BufferImageCopy,
        length: u32,
        aspect: TextureAspect,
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
            if src.color.image.id() == dst.color.image.id()
                && (!src.same_object(dst)
                    || region.left < to.right
                        && to.left < region.right
                        && region.top < to.bottom
                        && to.top < region.bottom)
            {
                return Err(Error::INVALID_ARGUMENT);
            }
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
        layout: BufferImageCopy,
    ) {
        self.copy_buffer_plane(buffer, texture, layout, TextureAspect::Color)
    }

    pub(crate) fn copy_buffer_plane(
        &mut self,
        buffer: &Buffer,
        texture: &Texture,
        mut layout: BufferImageCopy,
        aspect: TextureAspect,
    ) {
        self.record((|| {
            if self.kind() == QueueType::Bundle
                || !self.device().same_device(buffer.device())
                || !self.device().same_device(texture.dxgi_device())
            {
                return Err(Error::INVALID_ARGUMENT);
            }
            let length = layout
                .plane_byte_len(&texture.color.image, aspect)
                .ok_or(Error::INVALID_ARGUMENT)?;
            layout.offset = buffer.offset(layout.offset, length)?;
            Ok(Command::TextureCopy(Copy::Linear {
                buffer: buffer.clone(),
                texture: texture.color.clone(),
                layout,
                length,
                aspect,
            }))
        })())
    }
}

impl Copy {
    pub(in crate::direct3d::d3d12) fn preflight<'a>(
        &'a self,
        renderer: &impl Renderer,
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
                aspect,
            } => {
                let (b, t) = if layout.to_image {
                    (S::COPY_SOURCE, S::COPY_DEST)
                } else {
                    (S::COPY_DEST, S::COPY_SOURCE)
                };
                states.access_buffer_range(buffer, b, layout.offset..layout.offset + length)?;
                states.access(texture.tracking_for(*aspect), t)?;
                if *aspect != TextureAspect::Color && !renderer.supports_depth_plane_copy() {
                    return Err(Error::UNSUPPORTED);
                }
                if *aspect == TextureAspect::Depth {
                    if layout.to_image {
                        states.set_depth(texture, positions, predicated)?;
                    } else {
                        states.check_depth(texture, positions)?;
                    }
                }
                Ok(())
            }
            Self::Region { src, dst, .. } => {
                if src.tracking.same_subresource(&dst.tracking) {
                    return states.copy_in_place(&src.tracking);
                }
                for tracker in src.trackers() {
                    states.access(tracker, S::COPY_SOURCE)?;
                }
                for tracker in dst.trackers() {
                    states.access(tracker, S::COPY_DEST)?;
                }
                if src.depth_positions.is_some() {
                    states.check_depth(src, positions)?;
                    states.set_depth(dst, positions, predicated)?;
                }
                Ok(())
            }
        }
    }
    pub(in crate::direct3d::d3d12) fn encode<R: Renderer>(
        &self,
        renderer: &mut R,
        predicate: Option<&Predicate>,
        deliver: &mut impl FnMut(BlitCompletion),
    ) -> Result<()> {
        match self {
            Self::Linear {
                buffer,
                texture,
                layout,
                length,
                aspect,
            } => {
                let transfer = |gpu: &mut R, memory: &BufferMemory, copy| {
                    if *aspect == TextureAspect::Color {
                        gpu.copy_buffer_image(memory, &texture.image, copy)
                    } else {
                        gpu.copy_depth_plane(memory, &texture.image, copy, *aspect)
                    }
                };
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
                    transfer(renderer, &scratch, copy)?;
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
                        transfer(renderer, &scratch, copy)?;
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
                    transfer(renderer, buffer.memory(), *layout)?;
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
