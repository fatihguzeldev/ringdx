//! ClearTextureSubresources selects copy destinations independently of
//! attachment flags. The texture backing determines how the bytes are stored.
use super::*;
use crate::{
    direct3d::d3d12::{Texture, texture::Color},
    graphics::{
        BufferImageCopy, Clear, Image, PixelFormat, Rect,
        modern::{BufferMemory, SamplePositions, TextureAspect, TextureMutation},
    },
};
use std::rc::Rc;

pub(crate) struct TextureClear {
    pub texture: Texture,
    pub index: u32,
    pub value: [u32; 4],
    pub format: u32,
    pub region: Option<[u32; 6]>,
}

enum Write {
    Pattern(Pattern),
    Multisample(Image, [f32; 4]),
    Integer(Image, [u32; 4]),
    Depth(Option<f32>, Option<u8>),
}

pub(in crate::direct3d::d3d12) struct TextureFill {
    target: Rc<Color>,
    aspect: TextureAspect,
    area: Rect,
    write: Write,
}

impl CommandList {
    pub(crate) fn clear_texture_subresources(&mut self, clears: Vec<TextureClear>) -> Result<()> {
        if !matches!(self.kind(), QueueType::Direct | QueueType::Compute) || self.pass.is_some() {
            return Err(Error::INVALID_ARGUMENT);
        }
        for clear in clears {
            let TextureClear {
                texture,
                index,
                value,
                format,
                region,
            } = clear;
            let all = index == u32::MAX;
            if !self.device().same_device(texture.dxgi_device())
                || all && region.is_some() && texture.layout().mips != 1
            {
                return Err(Error::INVALID_ARGUMENT);
            }
            let format = if format == 0 {
                texture.dxgi_format()
            } else {
                format
            };
            let pixel = texture.view_format(format)?;
            let range = if all {
                0..texture.subresource_count() * (1 + u32::from(pixel.has_stencil()))
            } else {
                index..index + 1
            };
            for plane in range {
                let (i, aspect) = texture.plane_index(plane)?;
                let [w, h, d] = texture.layout().extent(i);
                let [left, top, front, right, bottom, back] = region.unwrap_or([0, 0, 0, w, h, d]);
                if left >= right
                    || top >= bottom
                    || front >= back
                    || right > w
                    || bottom > h
                    || back > d
                {
                    return Err(Error::INVALID_ARGUMENT);
                }
                let area = Rect {
                    left,
                    top,
                    right,
                    bottom,
                };
                for z in front..back {
                    let target = texture.slice(i, z)?.color;
                    let write = match aspect {
                        TextureAspect::Depth => {
                            Write::Depth(Some(f32::from_bits(value[0]).clamp(0., 1.)), None)
                        }
                        TextureAspect::Stencil => Write::Depth(None, Some(value[1] as u8)),
                        TextureAspect::Color if texture.sample_count() > 1 => {
                            let view = target.view_image(pixel)?;
                            if let PixelFormat::Typed(f) = pixel
                                && f.is_integer()
                            {
                                let layout = f.buffer_view().ok_or(Error::UNSUPPORTED)?;
                                Write::Integer(view, layout.integer_clear_channels(value))
                            } else {
                                Write::Multisample(view, value.map(f32::from_bits))
                            }
                        }
                        TextureAspect::Color => {
                            let pattern = if matches!(pixel, PixelFormat::Compressed(_)) {
                                Pattern::raw(value, pixel.block_bytes())?
                            } else {
                                Pattern::typed(format, value)?
                            };
                            if pattern.width != pixel.block_bytes() {
                                return Err(Error::INVALID_ARGUMENT);
                            }
                            target
                                .image
                                .region_layout(area)
                                .map_err(|_| Error::INVALID_ARGUMENT)?;
                            Write::Pattern(pattern)
                        }
                    };
                    self.record(Ok(Command::TextureFill(TextureFill {
                        target,
                        aspect,
                        area,
                        write,
                    })));
                }
            }
        }
        Ok(())
    }
}

impl TextureFill {
    pub(in crate::direct3d::d3d12) fn validate<'a>(
        &'a self,
        states: &mut GroupStates<'a>,
        renderer: &impl Renderer,
        positions: Option<&SamplePositions>,
        predicated: bool,
    ) -> Result<()> {
        if !renderer.supports_pattern_clear()
            || matches!(self.write, Write::Integer(..)) && !renderer.supports_integer_target_clear()
        {
            return Err(Error::UNSUPPORTED);
        }
        states.access(
            self.target.tracking_for(self.aspect),
            ResourceState::COPY_DEST,
        )?;
        if self.aspect == TextureAspect::Depth {
            states.set_depth(&self.target, positions, predicated)?;
        }
        Ok(())
    }

    pub(in crate::direct3d::d3d12) fn encode(
        &self,
        renderer: &mut impl Renderer,
        predicate: Option<&Predicate>,
    ) -> Result<()> {
        let image = &self.target.image;
        let rects = if self.area == image.bounds() {
            &[][..]
        } else {
            std::slice::from_ref(&self.area)
        };
        match &self.write {
            Write::Depth(depth, stencil) => {
                if let Some(test) = predicate {
                    renderer.mutate_texture_predicated(
                        TextureMutation::ClearDepthStencil(image, *depth, *stencil, rects),
                        test,
                    )?;
                } else {
                    renderer.clear_depth_stencil_rects(image, *depth, *stencil, rects)?;
                }
            }
            Write::Integer(target, value) => {
                renderer.clear_integer_target(target, *value, rects, predicate)?
            }
            Write::Multisample(target, color) => {
                if let Some(test) = predicate {
                    renderer.mutate_texture_predicated(
                        TextureMutation::ClearColor(target, *color, rects),
                        test,
                    )?;
                } else {
                    renderer.clear(Clear {
                        target,
                        depth: None,
                        rects,
                        color: Some(*color),
                        z: None,
                        stencil: None,
                    })?;
                }
            }
            Write::Pattern(pattern) => self.write_pattern(renderer, *pattern, predicate)?,
        }
        Ok(())
    }

    // Keep the row pitch a multiple of both the pattern and the copy
    // alignment. One bounded GPU allocation also covers BC and sparse images.
    fn write_pattern(
        &self,
        renderer: &mut impl Renderer,
        pattern: Pattern,
        predicate: Option<&Predicate>,
    ) -> Result<()> {
        let image = &self.target.image;
        let format = image.format();
        let row = format
            .row_bytes(self.area.right - self.area.left)
            .ok_or(Error::INVALID_ARGUMENT)?;
        let pitch = row.next_multiple_of(if pattern.width == 12 { 768 } else { 256 });
        let rows = format
            .rows(self.area.bottom - self.area.top)
            .min(((1 << 20) / pitch).max(1));
        let step = rows
            * if matches!(format, PixelFormat::Compressed(_)) {
                4
            } else {
                1
            };
        let scratch = BufferMemory::zeroed(rows * pitch);
        if predicate.is_none() {
            renderer.clear_modern_buffer_pattern(
                &scratch,
                0..scratch.size(),
                pattern.words(),
                None,
            )?;
        }
        for top in (self.area.top..self.area.bottom).step_by(step as usize) {
            let region = Rect {
                top,
                bottom: (top + step).min(self.area.bottom),
                ..self.area
            };
            let copy = BufferImageCopy {
                offset: 0,
                pitch,
                region,
                to_image: true,
            };
            if let Some(test) = predicate {
                renderer.copy_buffer_image(
                    &scratch,
                    image,
                    BufferImageCopy {
                        to_image: false,
                        ..copy
                    },
                )?;
                renderer.clear_modern_buffer_pattern(
                    &scratch,
                    0..scratch.size(),
                    pattern.words(),
                    Some(test),
                )?;
            }
            renderer.copy_buffer_image(&scratch, image, copy)?;
        }
        Ok(())
    }
}
