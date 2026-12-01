use super::*;
use crate::directdraw::{
    PointerWidth,
    descriptor::{FORMAT, HEIGHT, Layout, PITCH, WIDTH, put, word, write_format},
};
use crate::graphics::PixelFormat;

const REFRESH: u32 = 0x40000;

impl DisplayMode {
    fn write(
        self,
        layout: Layout,
        data: &mut [u8],
        show_refresh: bool,
        standard: bool,
    ) -> Result<(), Error> {
        let format = match self.bits {
            8 => PixelFormat::Index8,
            16 => PixelFormat::Rgb565,
            32 => PixelFormat::Xrgb8888,
            _ => return Err(Error::InvalidMode),
        };
        let pitch = self
            .width
            .checked_mul(format.bytes_per_pixel())
            .and_then(|p| p.checked_next_multiple_of(4))
            .ok_or(Error::InvalidMode)?;
        let data = &mut data[..layout.size];
        data.fill(0);
        put(data, 0, layout.size as u32);
        let mut flags = WIDTH | HEIGHT | PITCH | FORMAT | REFRESH;
        if standard {
            flags |= 1;
            put(data, layout.pixel + 32, 0x40000000);
        }
        put(data, 4, flags);
        put(data, 8, self.height);
        put(data, 12, self.width);
        put(data, 16, pitch);
        if show_refresh {
            put(data, 24, self.refresh);
        }
        write_format(data, layout.pixel, format);
        Ok(())
    }
}
impl DirectDraw {
    pub fn write_display_mode(&self, p: PointerWidth, out: &mut [u8]) -> Result<(), Error> {
        let layout = Layout::new(self.version(), p);
        layout.checked(out)?;
        self.display_mode().write(layout, out, true, false)
    }
    pub fn enum_display_modes(
        &self,
        p: PointerWidth,
        flags: u32,
        request: Option<&[u8]>,
        mut visit: impl FnMut(&[u8]) -> bool,
    ) -> Result<(), Error> {
        if flags & !3 != 0 || self.version() == Version::V1 && flags & 1 != 0 {
            return Err(Error::InvalidParams);
        }
        let layout = Layout::new(self.version(), p);
        let filter = request.map(|r| layout.checked(r)).transpose()?;
        let mut last = None;
        let refresh = flags & 1 != 0;
        for &m in self.display_modes() {
            if let Some(r) = filter {
                let f = word(r, 4);
                if f & WIDTH != 0 && word(r, 12) != m.width
                    || f & HEIGHT != 0 && word(r, 8) != m.height
                    || f & FORMAT != 0 && word(r, layout.pixel + 12) != m.bits
                    || f & REFRESH != 0 && word(r, 24) != m.refresh
                {
                    continue;
                }
            }
            let shape = (m.width, m.height, m.bits);
            if !refresh && last == Some(shape) {
                continue;
            }
            last = Some(shape);
            // The logical catalog has a single linear 320x200x8 mode. Expose
            // its Mode 13 capability when requested without inventing a Mode X duplicate.
            let standard = flags & 2 != 0 && shape == (320, 200, 8);
            let mut data = [0; 136];
            m.write(layout, &mut data, refresh, standard)?;
            if !visit(&data[..layout.size]) {
                break;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn failed_mode_reservation_preserves_both_backings_and_pending_charges() {
        use crate::directdraw::{CooperativeLevel, SurfaceDesc};
        let old = DisplayMode::new(2, 2, 32, 60);
        let new = DisplayMode::new(4, 2, 32, 60);
        let d = DirectDraw::with_modes(Version::V2, old, vec![old, new], 96).unwrap();
        d.set_cooperative_level(CooperativeLevel::Exclusive { window: 1 })
            .unwrap();
        let front = d
            .create_surface(SurfaceDesc::flip_chain(2, 2, PixelFormat::Xrgb8888, 1))
            .unwrap();
        let back = front.back_buffer(0).unwrap();
        let a = front.backing_image().unwrap();
        let b = back.backing_image().unwrap();
        let unrelated = d
            .create_surface(SurfaceDesc::offscreen(1, 1, PixelFormat::Xrgb8888))
            .unwrap();
        let pending = unrelated.backing_image().unwrap();
        drop(unrelated);
        a.try_write(|v| v[0] = 42).unwrap();
        b.try_write(|v| v[0] = 85).unwrap();
        assert_eq!(
            d.set_display_mode(4, 2, 32, 60),
            Err(Error::OutOfVideoMemory)
        );
        assert_eq!(d.display_mode(), old);
        assert_eq!(front.backing_image().unwrap().id(), a.id());
        assert_eq!(back.backing_image().unwrap().id(), b.id());
        assert_eq!(front.flip(None).unwrap().try_read(|v| v[0]).unwrap(), 85);
        assert_eq!(
            back.backing_image().unwrap().try_read(|v| v[0]).unwrap(),
            42
        );
        assert_eq!(d.available_video_memory(), (96, 60));
        drop(pending);
        d.set_display_mode(4, 2, 32, 60).unwrap();
        assert_eq!(d.display_mode(), new);
        assert!(front.is_lost() && back.is_lost());
        assert_eq!(d.available_video_memory(), (96, 64));
        drop((a, b));
        assert_eq!(d.available_video_memory(), (96, 96));
    }
    #[test]
    fn mode_filters_refresh_defaults_and_callback_sizes_follow_the_invoked_view() {
        let base = DisplayMode::new(640, 480, 16, 75);
        let low = DisplayMode::new(640, 480, 16, 60);
        let other = DisplayMode::new(320, 200, 8, 60);
        let dd = DirectDraw::with_modes(Version::V7, base, vec![low, other, base], 4096).unwrap();
        dd.set_cooperative_level(CooperativeLevel::Exclusive { window: 1 })
            .unwrap();
        for (v, p) in [
            (Version::V2, PointerWidth::Bits32),
            (Version::V4, PointerWidth::Bits64),
        ] {
            let d = dd.query_interface(v);
            let l = Layout::new(v, p);
            let mut filter = vec![0; l.size + 4];
            put(&mut filter, 0, l.size as u32);
            put(&mut filter, 4, WIDTH | FORMAT);
            put(&mut filter, 12, 640);
            put(&mut filter, l.pixel + 12, 16);
            let mut rates = vec![];
            d.enum_display_modes(p, 1, Some(&filter), |out| {
                assert_eq!(out.len(), l.size);
                assert_eq!(word(out, 16), 1280);
                rates.push(word(out, 24));
                true
            })
            .unwrap();
            assert_eq!(rates, [60, 75]);
            rates.clear();
            d.enum_display_modes(p, 0, Some(&filter), |out| {
                rates.push(word(out, 24));
                true
            })
            .unwrap();
            assert_eq!(rates, [0]);
            d.set_display_mode_flags(320, 200, 8, 0, 1).unwrap();
            assert_eq!(
                d.set_display_mode_flags(640, 480, 16, 60, 1),
                Err(Error::InvalidMode)
            );
            assert_eq!(
                d.set_display_mode_flags(640, 480, 16, 60, 2),
                Err(Error::InvalidParams)
            );
            assert_eq!(d.display_mode(), other);
            d.set_display_mode_flags(640, 480, 16, 0, 0).unwrap();
            filter[l.size..].fill(0xbe);
            d.write_display_mode(p, &mut filter).unwrap();
            assert_eq!(word(&filter, 24), 75);
            assert_eq!(&filter[l.size..], &[0xbe; 4]);
        }
    }
}
