use super::{
    state::{Member, Value},
    *,
};
use crate::graphics::{Image, PixelFormat};
use std::{cell::RefCell, collections::HashMap, rc::Rc};
// Native PALETTEENTRY bytes are red, green, blue and alpha.
pub type TexturePalette = [[u8; 4]; 256];
const WHITE: TexturePalette = [[255; 4]; 256];
#[derive(Clone, Default)]
pub(super) struct Palettes {
    entries: HashMap<u16, Rc<TexturePalette>>,
    pub(super) active: u16,
    expanded: RefCell<HashMap<u64, (u64, Image)>>,
}
impl Palettes {
    pub(super) fn select(&mut self, slot: u16) {
        if self.active != slot {
            self.active = slot;
            self.expanded.get_mut().clear()
        }
    }
    pub(super) fn color(&self, pixel: u8) -> [u8; 4] {
        self.entries
            .get(&self.active)
            .map_or([255; 4], |p| p[pixel as usize])
    }
    pub(super) fn resolve(&self, image: &Image) -> Result<Image> {
        if image.format() != PixelFormat::Index8 {
            return Ok(image.clone());
        }
        let id = image.id();
        let version = image.revision();
        if let Some((v, resolved)) = self.expanded.borrow().get(&id)
            && *v == version
        {
            return Ok(resolved.clone());
        }
        let out = Image::new(image.width(), image.height(), PixelFormat::Argb8888)?;
        let palette = self.entries.get(&self.active).map_or(&WHITE, Rc::as_ref);
        image.try_read(|src| {
            out.try_write(|dst| {
                let w = image.width() as usize;
                for y in 0..image.height() as usize {
                    let from = y * image.pitch() as usize;
                    let to = y * out.pitch() as usize;
                    for (&pixel, p) in src[from..from + w]
                        .iter()
                        .zip(dst[to..to + w * 4].chunks_exact_mut(4))
                    {
                        let [r, g, b, a] = palette[pixel as usize];
                        p.copy_from_slice(&[b, g, r, a])
                    }
                }
            })
        })??;
        let mut expanded = self.expanded.borrow_mut();
        if expanded.len() >= 32 {
            expanded.clear()
        }
        expanded.insert(id, (version, out.clone()));
        Ok(out)
    }
}
impl Device {
    pub fn set_palette_entries(&mut self, slot: u32, entries: &TexturePalette) -> Result<()> {
        let slot = u16::try_from(slot).map_err(|_| Error::INVALID_CALL)?;
        self.state.palettes.entries.insert(slot, Rc::new(*entries));
        if self.state.palettes.active == slot {
            self.state.palettes.expanded.get_mut().clear();
            self.state.replay.clear()
        }
        Ok(())
    }
    pub fn palette_entries(&self, slot: u32) -> Result<&TexturePalette> {
        let slot = u16::try_from(slot).map_err(|_| Error::INVALID_CALL)?;
        Ok(self
            .state
            .palettes
            .entries
            .get(&slot)
            .map_or(&WHITE, Rc::as_ref))
    }
    pub fn set_current_texture_palette(&mut self, slot: u32) -> Result<()> {
        u16::try_from(slot).map_err(|_| Error::INVALID_CALL)?;
        self.assign(Member::Palette, Value::U32(slot));
        Ok(())
    }
    pub fn current_texture_palette(&self) -> u32 {
        self.state.palettes.active.into()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn revisions_and_palette_switches_preserve_prior_sample_images() {
        let p = PresentationParameters::windowed(2, 2, PixelFormat::Argb8888);
        let mut d = Factory::new(Version::D3d9).create_device(1, 1, p).unwrap();
        let img = Image::new(2, 1, PixelFormat::Index8).unwrap();
        img.try_write(|b| b[..2].copy_from_slice(&[2, 0])).unwrap();
        let mut entries = WHITE;
        entries[2] = [9, 7, 5, 3];
        d.set_palette_entries(4, &entries).unwrap();
        d.set_current_texture_palette(4).unwrap();
        let first = d.state.palettes.resolve(&img).unwrap();
        assert_eq!(first.try_read(|b| b[..4].to_vec()).unwrap(), [5, 7, 9, 3]);
        assert_eq!(d.state.palettes.resolve(&img).unwrap().id(), first.id());
        img.try_write(|b| b[0] = 0).unwrap();
        assert_eq!(
            d.state
                .palettes
                .resolve(&img)
                .unwrap()
                .try_read(|b| b[..4].to_vec())
                .unwrap(),
            [255; 4]
        );
        assert_ne!(first.try_read(|b| b[0]).unwrap(), 255);
    }
}
