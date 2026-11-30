use std::rc::Rc;

use super::super::{Error, Handle, Pool, Result, Session, Usage, resources::exact_copy};
use crate::graphics::{Command, Graphics, PixelFormat, Rect};

impl Session {
    fn text_descriptors(&self, owner: Handle, buffer: Handle) -> Result<&[u8]> {
        let resource = self.resource(buffer, owner)?;
        if resource.pool != Pool::Default || !resource.usage.has(Usage::TEXT_API) {
            return Err(Error::INVALID_CALL);
        }
        self.buffer(buffer, owner)?.text_descriptors()
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn compose_rects(
        &self,
        graphics: &mut Graphics,
        owner: Handle,
        source: Handle,
        target: Handle,
        source_rects: Handle,
        destination_rects: Handle,
        count: u32,
        operation: u32,
        offset: (i32, i32),
    ) -> Result<()> {
        let rop = match operation {
            1 => 0xcc,
            2 => 0xee,
            3 => 0x88,
            4 => 0x22,
            _ => return Err(Error::INVALID_CALL),
        };
        let source_resource = self.resource(source, owner)?;
        let target_pool = self.resource(target, owner)?.pool;
        if source_resource.pool != Pool::Default
            || !source_resource.usage.has(Usage::TEXT_API)
            || !matches!(target_pool, Pool::Default | Pool::SystemMem)
            || count > u16::MAX as u32
        {
            return Err(Error::INVALID_CALL);
        }
        let source = self.image(source, owner)?;
        let target = self.image(target, owner)?;
        if !source.surface || !target.surface || Rc::ptr_eq(source.level(0)?, target.level(0)?) {
            return Err(Error::INVALID_CALL);
        }
        let src = source.level(0)?.borrow();
        let mut dst = target.level(0)?.borrow_mut();
        if src.locked()
            || dst.locked()
            || !dst.texture_level
            || src.desc.format != PixelFormat::A1
            || dst.desc.format != PixelFormat::A1
        {
            return Err(Error::INVALID_CALL);
        }
        let sources = self.text_descriptors(owner, source_rects)?;
        let destinations = self
            .text_descriptors(owner, destination_rects)?
            .get(..count as usize * 8)
            .ok_or(Error::INVALID_CALL)?;
        let mut copies = Vec::with_capacity(count as usize);
        for destination in destinations.chunks_exact(8) {
            let at = usize::from(word(destination, 0)) * 8;
            let glyph = sources.get(at..at + 8).ok_or(Error::INVALID_CALL)?;
            let sx = i32::from(word(glyph, 0));
            let sy = i32::from(word(glyph, 2));
            let width = i32::from(word(glyph, 4));
            let height = i32::from(word(glyph, 6));
            if !src
                .desc
                .rect()
                .contains(Rect::new(sx, sy, sx + width, sy + height))
            {
                return Err(Error::INVALID_CALL);
            }
            let x = i64::from(offset.0) + i64::from(word(destination, 4) as i16);
            let y = i64::from(offset.1) + i64::from(word(destination, 6) as i16);
            let right = (x + i64::from(width)).min(i64::from(dst.desc.width));
            let bottom = (y + i64::from(height)).min(i64::from(dst.desc.height));
            let left = x.max(0);
            let top = y.max(0);
            if right > left && bottom > top {
                copies.push((
                    Rect::new(
                        sx + (left - x) as i32,
                        sy + (top - y) as i32,
                        sx + (right - x) as i32,
                        sy + (bottom - y) as i32,
                    ),
                    Rect::new(left as i32, top as i32, right as i32, bottom as i32),
                ));
            }
        }
        if copies.is_empty() {
            return Ok(());
        }
        let texture = src.gpu.as_ref().ok_or(Error::INVALID_CALL)?;
        if let Some(output) = &dst.gpu {
            for (source_rect, target_rect) in copies {
                let mut blit =
                    exact_copy(texture.clone(), output.clone(), source_rect, target_rect);
                blit.rop = rop;
                graphics.record(Command::Blit(blit));
            }
        } else {
            let input = graphics.pixels(texture).ok_or_else(|| Error::Readback {
                texture: texture.clone(),
            })?;
            for (source_rect, target_rect) in copies {
                let output = dst.cpu_storage()?;
                for y in 0..target_rect.height() {
                    for x in 0..target_rect.width() {
                        let tx = target_rect.left as u32 + x;
                        let ty = target_rect.top as u32 + y;
                        let src =
                            input.bit(source_rect.left as u32 + x, source_rect.top as u32 + y);
                        let dst = output.bit(tx, ty);
                        output.set_bit(
                            tx,
                            ty,
                            match operation {
                                1 => src,
                                2 => src | dst,
                                3 => src & dst,
                                _ => !src & dst,
                            },
                        );
                    }
                }
                dst.mark_dirty(target_rect);
            }
        }
        Ok(())
    }
}

fn word(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}
