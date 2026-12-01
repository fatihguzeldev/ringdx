use super::{Error, Pool, Result, Surface, Texture, TextureKind, VolumeBox};
use crate::graphics::{Image, Rect};
use std::{cell::Cell, rc::Rc};

#[derive(Clone, Debug, Default)]
pub(super) struct DirtyRegion(Option<Rc<Dirty>>);
#[derive(Debug)]
struct Dirty {
    rect: Cell<Option<Rect>>,
    caller_change: Cell<u64>,
}
impl DirtyRegion {
    pub(super) fn full(w: u32, h: u32) -> Self {
        Self(Some(Rc::new(Dirty {
            caller_change: Cell::new(0),
            rect: Cell::new(Some(Rect {
                left: 0,
                top: 0,
                right: w,
                bottom: h,
            })),
        })))
    }
    pub(super) fn add(&self, rect: Rect) {
        if let Some(cell) = &self.0 {
            cell.rect.set(Some(
                cell.rect.get().map_or(rect, |other| union(other, rect)),
            ));
        }
    }
    pub(super) fn clear(&self) {
        if let Some(cell) = &self.0 {
            cell.rect.set(None);
        }
    }
    fn current(&self, image: &Image) -> Option<Rect> {
        let state = self.0.as_ref()?;
        let stamp = image.caller_change();
        if state.caller_change.get() != stamp {
            state.caller_change.set(stamp);
            state.rect.set(Some(image.bounds()));
        }
        state.rect.get()
    }
}
fn union(a: Rect, b: Rect) -> Rect {
    Rect {
        left: a.left.min(b.left),
        top: a.top.min(b.top),
        right: a.right.max(b.right),
        bottom: a.bottom.max(b.bottom),
    }
}
fn checked(s: &Surface, r: Option<Rect>) -> Result<Rect> {
    let (w, h) = (s.image.width(), s.image.height());
    let r = r.unwrap_or(Rect {
        left: 0,
        top: 0,
        right: w,
        bottom: h,
    });
    if r.left >= r.right || r.top >= r.bottom || r.right > w || r.bottom > h {
        return Err(Error::INVALID_CALL);
    }
    Ok(r)
}
impl Texture {
    pub fn add_dirty_rect(&self, face: usize, r: Option<Rect>) -> Result<()> {
        if self.kind == TextureKind::Volume
            || !matches!(self.pool(), Pool::SystemMemory | Pool::Managed)
        {
            return Err(Error::INVALID_CALL);
        }
        let s = self.levels[0].get(face).ok_or(Error::INVALID_CALL)?;
        s.dirty.add(checked(s, r)?);
        Ok(())
    }
    pub fn add_dirty_box(&self, b: Option<VolumeBox>) -> Result<()> {
        if self.kind != TextureKind::Volume
            || !matches!(self.pool(), Pool::SystemMemory | Pool::Managed)
        {
            return Err(Error::INVALID_CALL);
        }
        let top = &self.levels[0];
        let r = checked(
            &top[0],
            b.as_ref().map(|b| Rect {
                left: b.left,
                top: b.top,
                right: b.right,
                bottom: b.bottom,
            }),
        )?;
        let range = b.map_or(0..top.len(), |b| b.front as usize..b.back as usize);
        for s in top
            .get(range)
            .filter(|r| !r.is_empty())
            .ok_or(Error::INVALID_CALL)?
        {
            s.dirty.add(r);
        }
        Ok(())
    }
    pub(super) fn dirty_region(&self, level: usize, slice: usize) -> Option<Rect> {
        let top = &self.levels[0];
        let scale = 1usize << level;
        let sub = &self.levels[level][slice].image;
        let range = if self.kind == TextureKind::Volume {
            let end = if slice + 1 == self.levels[level].len() {
                top.len()
            } else {
                (slice + 1) * scale
            };
            slice * scale..end
        } else {
            slice..slice + 1
        };
        let r = top[range]
            .iter()
            .filter_map(|s| s.dirty.current(&s.image))
            .reduce(union)?;
        let scale = scale as u32;
        Some(Rect {
            left: (r.left / scale).min(sub.width() - 1),
            top: (r.top / scale).min(sub.height() - 1),
            right: r.right.div_ceil(scale).min(sub.width()),
            bottom: r.bottom.div_ceil(scale).min(sub.height()),
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        direct3d::programmed::{Factory, LockFlags, PresentationParameters, Usage, Version},
        graphics::{self as g, PixelFormat},
    };
    #[derive(Default)]
    struct Copies(Vec<Rect>);
    impl g::Renderer for Copies {
        fn clear(&mut self, _: g::Clear<'_>) -> std::result::Result<(), g::RenderError> {
            unreachable!()
        }
        fn draw(&mut self, _: g::Draw<'_>) -> std::result::Result<(), g::RenderError> {
            unreachable!()
        }
        fn copy_rect(
            &mut self,
            _: &g::Image,
            r: Rect,
            _: &g::Image,
            _: u32,
            _: u32,
        ) -> std::result::Result<(), g::RenderError> {
            self.0.push(r);
            Ok(())
        }
    }
    #[test]
    fn update_uses_top_level_dirt_for_matching_mips_and_consumes_it_on_success() {
        let mut d = Factory::new(Version::D3d9)
            .create_device(
                1,
                1,
                PresentationParameters::windowed(8, 8, PixelFormat::Argb8888),
            )
            .unwrap();
        let mut texture = |pool| {
            d.create_texture(
                TextureKind::Texture2D,
                8,
                8,
                1,
                3,
                PixelFormat::Argb8888,
                Usage(0),
                pool,
            )
            .unwrap()
        };
        let (src, dst) = (texture(Pool::SystemMemory), texture(Pool::Default));
        let mut renderer = Copies::default();
        d.update_texture(&mut renderer, &src, &dst).unwrap();
        assert_eq!(renderer.0.len(), 3);
        renderer.0.clear();
        let top = src.surface(0, 0).unwrap();
        top.lock(None, LockFlags(LockFlags::NO_DIRTY_UPDATE))
            .unwrap()
            .unlock()
            .unwrap();
        d.update_texture(&mut renderer, &src, &dst).unwrap();
        assert!(renderer.0.is_empty());
        let rect = Rect {
            left: 3,
            top: 1,
            right: 6,
            bottom: 4,
        };
        top.lock(Some(rect), LockFlags(0))
            .unwrap()
            .unlock()
            .unwrap();
        d.update_texture(&mut renderer, &src, &dst).unwrap();
        assert_eq!(
            renderer.0,
            [
                rect,
                Rect {
                    left: 1,
                    top: 0,
                    right: 3,
                    bottom: 2
                },
                Rect {
                    left: 0,
                    top: 0,
                    right: 2,
                    bottom: 1
                }
            ]
        );
    }
}
