use super::{
    ContextMethod, Error, Host, Interface, Object, Process, Result,
    memory::{self, Arguments},
};
use crate::{
    direct3d11::{
        Texture2D, TextureBox, TextureData, VolumeData,
        revision1::{CopyIntent, DiscardKey},
    },
    graphics::{PixelFormat, Rect, Renderer},
};

impl Process {
    pub(super) fn transfer(
        &self,
        host: &impl Host,
        renderer: &mut impl Renderer,
        context: &Object,
        method: ContextMethod,
        args: Arguments<'_>,
    ) -> Result<u64> {
        self.transfer_impl(host, renderer, context, method, args, false)
    }

    pub(super) fn transfer1(
        &self,
        host: &impl Host,
        renderer: &mut impl Renderer,
        context: &Object,
        method: ContextMethod,
        args: Arguments<'_>,
    ) -> Result<u64> {
        self.transfer_impl(host, renderer, context, method, args, true)
    }

    fn transfer_impl(
        &self,
        host: &impl Host,
        renderer: &mut impl Renderer,
        context: &Object,
        method: ContextMethod,
        args: Arguments<'_>,
        revision1: bool,
    ) -> Result<u64> {
        macro_rules! submit {
            ($immediate:ident, $deferred:ident $(, $arg:expr)* $(,)?) => {
                match context {
                    Object::Immediate(ctx) => ctx.$immediate(renderer $(, $arg)*),
                    Object::Deferred(ctx) => ctx.borrow_mut().$deferred($($arg),*),
                    _ => unreachable!(),
                }
            };
        }
        macro_rules! submit_transfer {
            ($intent:expr, $key:expr, $immediate:ident, $deferred:ident $(, $arg:expr)* $(,)?) => {
                match context {
                    Object::Immediate(ctx) => ctx.$immediate(renderer $(, $arg)*),
                    Object::Deferred(ctx) => {
                        let mut ctx = ctx.borrow_mut();
                        if $intent == CopyIntent::Preserve {
                            ctx.$deferred($($arg),*)
                        } else {
                            ctx.record_copy_intent($intent, $key, |ctx| ctx.$deferred($($arg),*))
                        }
                    }
                    _ => unreachable!(),
                }
            };
        }
        match method {
            ContextMethod::CopyResource => {
                args.count(2)?;
                let dest = self.get(host, args[0], Interface::Resource)?;
                let src = self.get(host, args[1], Interface::Resource)?;
                match (dest, src) {
                    (Object::Buffer(dst), Object::Buffer(src)) => {
                        submit!(copy_buffer_with_renderer, copy_buffer, &dst, &src)?
                    }
                    (Object::Texture2D(dst), Object::Texture2D(src)) => {
                        submit!(copy_texture_2d, copy_texture_2d, &dst, &src)?
                    }
                    (Object::Texture3D(dst), Object::Texture3D(src)) => {
                        submit!(copy_texture_3d, copy_texture_3d, &dst, &src)?
                    }
                    _ => return Err(super::NOT_IMPLEMENTED),
                }
            }
            ContextMethod::CopySubresourceRegion => {
                let intent = transfer_arguments(args, 8, revision1)?;
                let dest = self.get(host, args[0], Interface::Resource)?;
                let src = self.get(host, args[5], Interface::Resource)?;
                let region = region(host, args[7])?;
                match (dest, src) {
                    (Object::Buffer(dst), Object::Buffer(src)) => {
                        if [args.u32(1), args.u32(3), args.u32(4), args.u32(6)] != [0; 4] {
                            return Err(Error::INVALID_ARGUMENT);
                        }
                        let bytes = buffer_range(region, src.desc().byte_width)?;
                        if bytes.is_empty() {
                            return Ok(0);
                        }
                        submit_transfer!(
                            intent,
                            DiscardKey::buffer(&dst),
                            copy_buffer_region_impl,
                            copy_buffer_region_impl,
                            &dst,
                            args.u32(2),
                            &src,
                            bytes,
                            revision1,
                        )?;
                    }
                    (Object::Texture2D(dst), Object::Texture2D(src)) => {
                        if args.u32(4) != 0 || dst.is_one_dimensional() && args.u32(3) != 0 {
                            return Err(Error::INVALID_ARGUMENT);
                        }
                        let [dst_mip, dst_layer] = subresource(&dst, args.u32(1))?;
                        let [src_mip, src_layer] = subresource(&src, args.u32(6))?;
                        let rect = region.map(rect_2d).transpose()?;
                        let dst = (&dst, dst_mip, dst_layer, [args.u32(2), args.u32(3)]);
                        let src = (&src, src_mip, src_layer, rect);
                        submit_transfer!(
                            intent,
                            DiscardKey::texture(dst.0),
                            copy_texture_region_at_layer_impl,
                            copy_texture_region_at_layer_impl,
                            dst,
                            src,
                            revision1,
                        )?;
                    }
                    (Object::Texture3D(dst), Object::Texture3D(src)) => {
                        let dest = (&dst, args.u32(1), [args.u32(2), args.u32(3), args.u32(4)]);
                        let source = (&src, args.u32(6), region);
                        submit_transfer!(
                            intent,
                            DiscardKey::volume(dest.0),
                            copy_texture_region_3d_impl,
                            copy_texture_region_3d_impl,
                            dest,
                            source,
                            revision1
                        )?;
                    }
                    _ => return Err(super::NOT_IMPLEMENTED),
                }
            }
            ContextMethod::ResolveSubresource => {
                args.count(5)?;
                let (Object::Texture2D(dst), Object::Texture2D(src)) = (
                    self.get(host, args[0], Interface::Texture2D)?,
                    self.get(host, args[2], Interface::Texture2D)?,
                ) else {
                    return Err(Error::INVALID_ARGUMENT);
                };
                let format = super::textures::format(args.u32(4))?;
                let [dst_mip, dst_layer] = subresource(&dst, args.u32(1))?;
                let [src_mip, src_layer] = subresource(&src, args.u32(3))?;
                submit!(
                    resolve_texture_2d_format,
                    resolve_texture_2d_format,
                    (&dst, dst_mip, dst_layer),
                    (&src, src_mip, src_layer),
                    format
                )?;
            }
            ContextMethod::GenerateMips => {
                args.count(1)?;
                let Object::TextureSrv(view) =
                    self.get(host, args[0], Interface::ShaderResourceView)?
                else {
                    return Err(Error::INVALID_ARGUMENT);
                };
                submit!(generate_mips, generate_mips, &view)?;
            }
            ContextMethod::UpdateSubresource => {
                let intent = transfer_arguments(args, 6, revision1)?;
                let dest = self.get(host, args[0], Interface::Resource)?;
                let region = region(host, args[2])?;
                let index = args.u32(1);
                let row_pitch = args.u32(4);
                let slice_pitch = args.u32(5);
                match dest {
                    Object::Buffer(buffer) => {
                        if index != 0 {
                            return Err(Error::INVALID_ARGUMENT);
                        }
                        let range = buffer_range(region, buffer.desc().byte_width)?;
                        if range.is_empty() {
                            return Ok(0);
                        }
                        let data = memory::read_vec(host, args[3], range.len())?;
                        if region.is_none() {
                            submit_transfer!(
                                intent,
                                DiscardKey::buffer(&buffer),
                                update_buffer_with_renderer,
                                update_buffer,
                                &buffer,
                                &data
                            )?;
                        } else {
                            submit_transfer!(
                                intent,
                                DiscardKey::buffer(&buffer),
                                update_buffer_region_impl,
                                update_buffer_region_impl,
                                &buffer,
                                range.start,
                                &data,
                                revision1,
                            )?;
                        }
                    }
                    Object::Texture2D(texture) => {
                        let [mip, layer] = subresource(&texture, index)?;
                        let (width, height) = texture.dimensions();
                        let bounds = Rect {
                            left: 0,
                            top: 0,
                            right: (width >> mip).max(1),
                            bottom: (height >> mip).max(1),
                        };
                        let region = region.map(rect_2d).transpose()?.unwrap_or(bounds);
                        let Some([width, height]) = region_extent(region, bounds)? else {
                            return Ok(0);
                        };
                        let row_pitch = if texture.is_one_dimensional() {
                            texture
                                .format()
                                .row_bytes(width)
                                .ok_or(Error::INVALID_ARGUMENT)?
                        } else {
                            row_pitch
                        };
                        let bytes = memory::read_vec(
                            host,
                            args[3],
                            transfer_span(texture.format(), [width, height, 1], row_pitch, 0)?,
                        )?;
                        submit_transfer!(
                            intent,
                            DiscardKey::texture(&texture),
                            update_texture_2d_at_layer,
                            update_texture_2d_at_layer,
                            &texture,
                            mip,
                            layer,
                            Some(region),
                            TextureData {
                                bytes: &bytes,
                                row_pitch
                            }
                        )?;
                    }
                    Object::Texture3D(texture) => {
                        let desc = texture.desc();
                        if index >= desc.mip_levels {
                            return Err(Error::INVALID_ARGUMENT);
                        }
                        let [width, height, depth] = [desc.width, desc.height, desc.depth]
                            .map(|extent| (extent >> index).max(1));
                        let bounds = Rect {
                            left: 0,
                            top: 0,
                            right: width,
                            bottom: height,
                        };
                        let region = region.unwrap_or(TextureBox {
                            rect: bounds,
                            front: 0,
                            back: depth,
                        });
                        let Some([width, height]) = region_extent(region.rect, bounds)? else {
                            return Ok(0);
                        };
                        if region.front >= region.back {
                            return Ok(0);
                        }
                        if region.back > depth {
                            return Err(Error::INVALID_ARGUMENT);
                        }
                        let bytes = memory::read_vec(
                            host,
                            args[3],
                            transfer_span(
                                desc.format,
                                [width, height, region.back - region.front],
                                row_pitch,
                                slice_pitch,
                            )?,
                        )?;
                        submit_transfer!(
                            intent,
                            DiscardKey::volume(&texture),
                            update_texture_3d,
                            update_texture_3d,
                            &texture,
                            index,
                            Some(region),
                            VolumeData {
                                bytes: &bytes,
                                row_pitch,
                                slice_pitch
                            }
                        )?;
                    }
                    _ => return Err(super::NOT_IMPLEMENTED),
                }
            }
            ContextMethod::ClearDepthStencilView => {
                args.count(4)?;
                let Object::DepthStencil(view) =
                    self.get(host, args[0], Interface::DepthStencilView)?
                else {
                    return Err(Error::INVALID_ARGUMENT);
                };
                let flags = args.u32(1);
                if flags & !3 != 0 {
                    return Err(Error::INVALID_ARGUMENT);
                }
                submit!(
                    clear_depth_stencil_view,
                    clear_depth_stencil_view,
                    &view,
                    (flags & 1 != 0).then(|| f32::from_bits(args.u32(2))),
                    (flags & 2 != 0).then(|| args.u32(3) as u8),
                )?;
            }
            _ => unreachable!(),
        }
        Ok(0)
    }
}

fn transfer_arguments(args: Arguments<'_>, count: usize, revision1: bool) -> Result<CopyIntent> {
    args.count(count + usize::from(revision1))?;
    match if revision1 { args.u32(count) } else { 0 } {
        0 => Ok(CopyIntent::Preserve),
        1 => Ok(CopyIntent::NoOverwrite),
        2 => Ok(CopyIntent::Discard),
        _ => Err(Error::INVALID_ARGUMENT),
    }
}

fn subresource(texture: &Texture2D, index: u32) -> Result<[u32; 2]> {
    let levels = texture.desc().mip_levels;
    let layer = index / levels;
    if layer >= texture.array_size() {
        return Err(Error::INVALID_ARGUMENT);
    }
    Ok([index % levels, layer])
}

fn region(host: &impl Host, address: u64) -> Result<Option<TextureBox>> {
    if address == 0 {
        return Ok(None);
    }
    let bytes = memory::read::<24>(host, address)?;
    let word = |offset| memory::at_u32(&bytes, offset);
    Ok(Some(TextureBox {
        rect: Rect {
            left: word(0),
            top: word(4),
            right: word(12),
            bottom: word(16),
        },
        front: word(8),
        back: word(20),
    }))
}

fn rect_2d(region: TextureBox) -> Result<Rect> {
    if region.front != 0 || region.back != 1 {
        return Err(Error::INVALID_ARGUMENT);
    }
    Ok(region.rect)
}

fn buffer_range(region: Option<TextureBox>, size: u32) -> Result<std::ops::Range<u32>> {
    if let Some(region) = region {
        let rect = rect_2d(region)?;
        if rect.top != 0 || rect.bottom != 1 || rect.right > size {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(rect.left..rect.right)
    } else {
        Ok(0..size)
    }
}

fn region_extent(rect: Rect, bounds: Rect) -> Result<Option<[u32; 2]>> {
    if rect.left >= rect.right || rect.top >= rect.bottom {
        return Ok(None);
    }
    if rect.right > bounds.right || rect.bottom > bounds.bottom {
        return Err(Error::INVALID_ARGUMENT);
    }
    Ok(Some([rect.right - rect.left, rect.bottom - rect.top]))
}

fn transfer_span(
    format: PixelFormat,
    [width, height, depth]: [u32; 3],
    row: u32,
    slice: u32,
) -> Result<usize> {
    if let PixelFormat::Video(format) = format {
        if depth != 1 {
            return Err(Error::INVALID_ARGUMENT);
        }
        return format
            .data_size(width, height, row)
            .map(|bytes| bytes as usize)
            .ok_or(Error::INVALID_ARGUMENT);
    }
    let last = format.row_bytes(width).ok_or(Error::INVALID_ARGUMENT)?;
    if last > row {
        return Err(Error::INVALID_ARGUMENT);
    }
    let plane = (row as usize)
        .checked_mul((format.rows(height) - 1) as usize)
        .and_then(|bytes| bytes.checked_add(last as usize))
        .ok_or(Error::INVALID_ARGUMENT)?;
    if depth > 1 && (slice as usize) < plane {
        return Err(Error::INVALID_ARGUMENT);
    }
    (slice as usize)
        .checked_mul((depth - 1) as usize)
        .and_then(|bytes| bytes.checked_add(plane))
        .ok_or(Error::INVALID_ARGUMENT)
}
