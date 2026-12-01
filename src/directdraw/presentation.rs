use super::blit::{raw, unpack};
use super::*;

/// The three native 16-bit translation ramps, in red, green, blue order.
pub type GammaRamp = [[u16; 256]; 3];
pub(super) fn identity_gamma() -> GammaRamp {
    [std::array::from_fn(|i| i as u16 * 257); 3]
}
#[derive(Clone)]
pub struct DisplayLayer {
    pub image: Image,
    pub source: Rect,
    pub destination: Rect,
    pub palette: Option<Rc<[PaletteEntry]>>,
    #[cfg(target_arch = "wasm32")]
    pub(crate) palette_image: Option<Image>,
    pub source_key: Option<(u32, u32)>,
    pub destination_key: Option<(u32, u32)>,
}
/// Inputs for one ordered presentation. The backend can bind these images
/// directly. The CPU conversion is an explicit readback/reference path.
pub struct DisplayFrame {
    pub primary: DisplayLayer,
    pub overlays: Vec<DisplayLayer>,
    pub gamma: Rc<GammaRamp>,
    pub(crate) color_matrix: [[i32; 4]; 3],
}
#[derive(Clone, Copy)]
pub enum OverlayZ {
    Front,
    Back,
    InFrontOf(u64),
    Behind(u64),
}
pub(super) struct Overlay {
    id: u64,
    surface: Weak<surface::Record>,
    target: u64,
    src: Rect,
    dst: Rect,
    source_key: bool,
    destination_key: bool,
}
impl Surface {
    pub fn add_overlay_dirty_rect(&self, _rect: Option<Rect>) -> Result<(), Error> {
        Err(Error::Unsupported)
    }
    pub fn update_overlay_display(&self, _flags: u32) -> Result<(), Error> {
        Err(Error::Unsupported)
    }
    pub fn enum_overlay_z_orders(
        &self,
        flags: u32,
        pointers: PointerWidth,
        mut visit: impl FnMut(Surface, &[u8]) -> bool,
    ) -> Result<(), Error> {
        if flags > 1 {
            return Err(Error::InvalidParams);
        }
        let mut overlays: Vec<_> = self
            .creator()
            .inner
            .overlays
            .borrow()
            .iter()
            .filter(|overlay| overlay.target == self.id())
            .filter_map(|overlay| overlay.surface.upgrade())
            .collect();
        if flags == 1 {
            overlays.reverse();
        }
        for record in overlays {
            let view = Self::from_record(record, self.version());
            if !enumeration::with_descriptor(view, pointers, &mut visit)? {
                break;
            }
        }
        Ok(())
    }
    pub fn update_overlay(
        &self,
        primary: &Surface,
        src: Rect,
        dst: Rect,
        source_key: bool,
        destination_key: bool,
    ) -> Result<(), Error> {
        if self.descriptor().role != Role::Overlay {
            return Err(Error::NotOverlay);
        }
        if !self.same_device(primary) || primary.descriptor().role != Role::Primary {
            return Err(Error::InvalidObject);
        }
        let i = self.idle_image()?;
        primary.idle_image()?;
        if !src.inside(Rect::full(&i)) || !dst.valid() {
            return Err(Error::InvalidRect);
        }
        if source_key {
            self.color_key(true)?;
        }
        if destination_key {
            primary.color_key(false)?;
        }
        let state = Overlay {
            id: self.id(),
            surface: Rc::downgrade(&self.inner),
            target: primary.id(),
            src,
            dst,
            source_key,
            destination_key,
        };
        let dd = self.creator();
        let mut entries = dd.inner.overlays.borrow_mut();
        if let Some(old) = entries.iter_mut().find(|o| o.id == self.id()) {
            *old = state
        } else {
            entries.push(state)
        }
        Ok(())
    }
    pub fn hide_overlay(&self) -> Result<(), Error> {
        if self.descriptor().role != Role::Overlay {
            return Err(Error::NotOverlay);
        }
        self.creator()
            .inner
            .overlays
            .borrow_mut()
            .retain(|o| o.id != self.id());
        Ok(())
    }
    pub fn overlay_position(&self) -> Result<(i32, i32), Error> {
        let dd = self.creator();
        let entries = dd.inner.overlays.borrow();
        let o = entries
            .iter()
            .find(|e| e.id == self.id())
            .ok_or(Error::NotOverlay)?;
        Ok((o.dst.left, o.dst.top))
    }
    pub fn set_overlay_position(&self, x: i32, y: i32) -> Result<(), Error> {
        let dd = self.creator();
        let mut entries = dd.inner.overlays.borrow_mut();
        let o = entries
            .iter_mut()
            .find(|e| e.id == self.id())
            .ok_or(Error::NotOverlay)?;
        let w = i64::from(o.dst.right) - i64::from(o.dst.left);
        let h = i64::from(o.dst.bottom) - i64::from(o.dst.top);
        let right = (i64::from(x) + w)
            .try_into()
            .map_err(|_| Error::InvalidRect)?;
        let bottom = (i64::from(y) + h)
            .try_into()
            .map_err(|_| Error::InvalidRect)?;
        o.dst = Rect::new(x, y, right, bottom);
        Ok(())
    }
    pub fn reorder_overlay(&self, z: OverlayZ) -> Result<(), Error> {
        let dd = self.creator();
        let mut entries = dd.inner.overlays.borrow_mut();
        let old = entries
            .iter()
            .position(|o| o.id == self.id())
            .ok_or(Error::NotOverlay)?;
        let slot = match z {
            OverlayZ::Front => entries.len(),
            OverlayZ::Back => 0,
            OverlayZ::InFrontOf(id) | OverlayZ::Behind(id) => {
                let other = entries
                    .iter()
                    .position(|o| o.id == id && o.target == entries[old].target)
                    .ok_or(Error::NotFound)?;
                other + usize::from(matches!(z, OverlayZ::InFrontOf(_)))
            }
        };
        let overlay = entries.remove(old);
        entries.insert(if slot > old { slot - 1 } else { slot }, overlay);
        Ok(())
    }
    pub fn set_gamma(&self, ramp: GammaRamp) -> Result<(), Error> {
        if self.descriptor().role != Role::Primary {
            return Err(Error::InvalidCaps);
        }
        self.creator()
            .inner
            .identity_gamma
            .set(ramp == identity_gamma());
        let dd = self.creator();
        let ramp = Rc::new(ramp);
        *dd.inner.display_ramp.borrow_mut() = dd.inner.color.get().ramp(&ramp);
        *dd.inner.gamma.borrow_mut() = ramp;
        Ok(())
    }
    pub fn gamma(&self) -> Result<Rc<GammaRamp>, Error> {
        if self.descriptor().role != Role::Primary {
            return Err(Error::InvalidCaps);
        }
        Ok(self.creator().inner.gamma.borrow().clone())
    }
    #[cfg(target_arch = "wasm32")]
    pub(super) fn requires_composition(&self) -> Result<bool, Error> {
        if self.descriptor().role != Role::Primary {
            return Err(Error::InvalidCaps);
        }
        let dd = self.creator();
        Ok(dd.inner.color.get() != Default::default()
            || !dd.inner.identity_gamma.get()
            || dd
                .inner
                .overlays
                .borrow()
                .iter()
                .any(|o| o.target == self.id() && o.surface.strong_count() != 0))
    }
    pub fn display_frame(&self) -> Result<DisplayFrame, Error> {
        self.gamma()?;
        let dd = self.creator();
        let gamma = dd.inner.display_ramp.borrow().clone();
        let primary = self.idle_image()?;
        let full = Rect::full(&primary);
        let dd = self.creator();
        let mut states = dd.inner.overlays.borrow_mut();
        states.retain(|o| o.surface.strong_count() != 0);
        let mut overlays = Vec::with_capacity(states.len());
        for o in states.iter().filter(|o| o.target == self.id()) {
            let Some(inner) = o.surface.upgrade() else {
                continue;
            };
            let s = Self::from_record(inner, self.version);
            let palette = s.display_palette()?;
            overlays.push(DisplayLayer {
                image: s.idle_image()?,
                source: o.src,
                destination: o.dst,
                palette: palette.as_ref().map(Palette::snapshot),
                #[cfg(target_arch = "wasm32")]
                palette_image: palette.as_ref().map(|p| p.image().clone()),
                source_key: if o.source_key {
                    Some(s.color_key(true)?)
                } else {
                    None
                },
                destination_key: if o.destination_key {
                    Some(self.color_key(false)?)
                } else {
                    None
                },
            });
        }
        let palette = self.display_palette()?;
        Ok(DisplayFrame {
            primary: DisplayLayer {
                image: primary,
                source: full,
                destination: full,
                palette: palette.as_ref().map(Palette::snapshot),
                #[cfg(target_arch = "wasm32")]
                palette_image: palette.as_ref().map(|p| p.image().clone()),
                source_key: None,
                destination_key: None,
            },
            overlays,
            gamma,
            color_matrix: dd.inner.color_matrix.get(),
        })
    }
    fn display_palette(&self) -> Result<Option<Palette>, Error> {
        if self.descriptor().format == PixelFormat::Index8 {
            Ok(Some(self.palette()?))
        } else {
            Ok(None)
        }
    }
}
impl DisplayFrame {
    pub fn rgba8(&self) -> Result<Vec<u8>, Error> {
        let base = &self.primary.image;
        let width = base.width() as usize;
        let len = width
            .checked_mul(base.height() as usize)
            .and_then(|n| n.checked_mul(4))
            .ok_or(Error::OutOfVideoMemory)?;
        let mut out = Vec::new();
        out.try_reserve_exact(len)
            .map_err(|_| Error::OutOfVideoMemory)?;
        out.resize(len, 0);
        base.try_read(|primary| -> Result<(), Error> {
            for layer in std::iter::once(&self.primary).chain(self.overlays.iter()) {
                let Some(visible) = layer.destination.intersection(self.primary.destination) else {
                    continue;
                };
                let bpp = layer.image.format().bytes_per_pixel() as usize;
                layer
                    .image
                    .try_read(|bytes| {
                        for y in visible.top..visible.bottom {
                            for x in visible.left..visible.right {
                                let sx = project(
                                    x,
                                    layer.destination.left,
                                    layer.destination.right,
                                    layer.source.left,
                                    layer.source.right,
                                );
                                let sy = project(
                                    y,
                                    layer.destination.top,
                                    layer.destination.bottom,
                                    layer.source.top,
                                    layer.source.bottom,
                                );
                                let pixel = raw(
                                    bytes,
                                    sy as usize * layer.image.pitch() as usize + sx as usize * bpp,
                                    bpp,
                                );
                                if layer
                                    .source_key
                                    .is_some_and(|(lo, hi)| (lo..=hi).contains(&pixel))
                                {
                                    continue;
                                }
                                if let Some((lo, hi)) = layer.destination_key {
                                    let size = base.format().bytes_per_pixel() as usize;
                                    let dst = raw(
                                        primary,
                                        y as usize * base.pitch() as usize + x as usize * size,
                                        size,
                                    );
                                    if !(lo..=hi).contains(&dst) {
                                        continue;
                                    }
                                }
                                let c = unpack(
                                    pixel,
                                    layer.image.format(),
                                    layer.palette.as_deref().map(|entries| (entries, false)),
                                );
                                let at = (y as usize * width + x as usize) * 4;
                                let rgb = [
                                    ((c >> 16) & 255) as i32,
                                    ((c >> 8) & 255) as i32,
                                    (c & 255) as i32,
                                ];
                                for (channel, m) in self.color_matrix.iter().enumerate() {
                                    let value = (m[0] * rgb[0]
                                        + m[1] * rgb[1]
                                        + m[2] * rgb[2]
                                        + m[3]
                                        + 2048)
                                        >> 12;
                                    out[at + channel] =
                                        (self.gamma[channel][value.clamp(0, 255) as usize] >> 8)
                                            as u8;
                                }
                                out[at + 3] = 255;
                            }
                        }
                    })
                    .map_err(|e| image_error(&layer.image, e))?;
            }
            Ok(())
        })
        .map_err(|e| image_error(base, e))??;
        Ok(out)
    }
}
fn project(value: i32, origin: i32, end: i32, start: i32, finish: i32) -> i32 {
    let offset = (i64::from(value) - i64::from(origin)) as u64;
    let extent = (i64::from(end) - i64::from(origin)) as u64;
    start + (offset * (finish - start) as u64 / extent) as i32
}
