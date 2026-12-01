use super::{Device, Direct3dError, Result, Viewport, transform};
use crate::directdraw::{self, Surface};
use crate::graphics::{Clear, Image, PixelFormat, Rect, RenderError, Renderer};

pub(super) enum ClearDepth {
    Value(f32),
    Field(Surface),
}

impl Device {
    pub fn clear(
        &self,
        renderer: &mut impl Renderer,
        rects: &[Rect],
        color: Option<u32>,
        z: Option<f32>,
        stencil: Option<u8>,
    ) -> Result<()> {
        let v = self.viewport();
        self.clear_view(renderer, v, rects, color, z.map(ClearDepth::Value), stencil)
    }
    pub(super) fn clear_view(
        &self,
        renderer: &mut impl Renderer,
        v: Viewport,
        rects: &[Rect],
        color: Option<u32>,
        z: Option<ClearDepth>,
        stencil: Option<u8>,
    ) -> Result<()> {
        let target = self.target.render_image()?;
        let depth = self.target.depth_image()?;
        if matches!(&z, Some(ClearDepth::Value(n)) if !(0.0..=1.0).contains(n)) {
            return Err(Direct3dError::INVALID_PARAMETERS);
        }
        if z.is_some() && depth.is_none() {
            return Err(Direct3dError::DEPTH_MISSING);
        }
        if stencil.is_some()
            && depth
                .as_ref()
                .is_none_or(|d| d.format() != PixelFormat::Z24S8)
        {
            return Err(Direct3dError::STENCIL_MISSING);
        }
        let bound = Rect {
            left: v.x,
            top: v.y,
            right: (v.x + v.width).min(target.width()),
            bottom: (v.y + v.height).min(target.height()),
        };
        let mut visible = Vec::new();
        let input = if rects.is_empty() {
            std::slice::from_ref(&bound)
        } else {
            rects
        };
        for r in input {
            let part = Rect {
                left: r.left.max(bound.left),
                top: r.top.max(bound.top),
                right: r.right.min(bound.right),
                bottom: r.bottom.min(bound.bottom),
            };
            if part.left < part.right && part.top < part.bottom {
                visible.push(part)
            }
        }
        if !visible.is_empty() {
            let z = match z {
                Some(ClearDepth::Field(field)) => {
                    restore_depth_field(renderer, &field, depth.as_ref().unwrap(), &visible)?;
                    None
                }
                Some(ClearDepth::Value(value)) => Some(value),
                None => None,
            };
            if color.is_none() && stencil.is_none() && z.is_none() {
                return Ok(());
            }
            renderer.clear(Clear {
                target: &target,
                depth: depth.as_ref(),
                rects: &visible,
                color: color.map(transform::argb),
                z,
                stencil,
            })?;
        }
        Ok(())
    }
}

fn restore_depth_field(
    renderer: &mut impl Renderer,
    field: &Surface,
    dest: &Image,
    rects: &[Rect],
) -> Result<()> {
    let src = field.backing_image()?;
    if src.leased() {
        return Err(directdraw::Error::SurfaceBusy.into());
    }
    if rects
        .iter()
        .any(|r| r.right > src.width() || r.bottom > src.height())
    {
        return Err(Direct3dError::INVALID_PARAMETERS);
    }
    if src.id() == dest.id() {
        return Ok(());
    }
    match renderer.copy_depth_field(&src, dest, rects) {
        Ok(()) => return Ok(()),
        Err(RenderError::Unsupported) => {}
        Err(e) => return Err(e.into()),
    }
    let from = src.format().bytes_per_pixel() as usize;
    let to = dest.format().bytes_per_pixel() as usize;
    src.try_read(|source| {
        dest.try_write(|destination| {
            for r in rects {
                for y in r.top..r.bottom {
                    let origin = y as usize * src.pitch() as usize;
                    let start = y as usize * dest.pitch() as usize;
                    let row =
                        &source[origin + r.left as usize * from..origin + r.right as usize * from];
                    let result = &mut destination
                        [start + r.left as usize * to..start + r.right as usize * to];
                    if from == 2 && to == 2 {
                        result.copy_from_slice(row);
                        continue;
                    }
                    for (s, d) in row.chunks_exact(from).zip(result.chunks_exact_mut(to)) {
                        match (from, to) {
                            (4, 4) => d[1..].copy_from_slice(&s[1..]),
                            (2, 4) => {
                                let z = u64::from(u16::from_le_bytes(s.try_into().unwrap()));
                                let z = ((z * 0xff_ffff + 0x7fff) / 0xffff) as u32;
                                d[1..].copy_from_slice(&z.to_le_bytes()[..3]);
                            }
                            (4, 2) => {
                                let z = u64::from(u32::from_le_bytes(s.try_into().unwrap()) >> 8);
                                let z = ((z * 0xffff + 0x7f_ffff) / 0xff_ffff) as u16;
                                d.copy_from_slice(&z.to_le_bytes());
                            }
                            _ => unreachable!(),
                        }
                    }
                }
            }
        })
    })
    .map_err(|_| Direct3dError::from(RenderError::WouldBlock))?
    .map_err(|_| Direct3dError::from(RenderError::WouldBlock))
}
