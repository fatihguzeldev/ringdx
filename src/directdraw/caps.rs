use super::{
    DirectDraw, Error,
    descriptor::{put, word},
};

fn caps_size(bytes: &[u8]) -> Result<usize, Error> {
    if bytes.len() >= 4 {
        let size = word(bytes, 0) as usize;
        if matches!(size, 172 | 316 | 364 | 380) && size <= bytes.len() {
            return Ok(size);
        }
    }
    Err(Error::InvalidParams)
}
impl DirectDraw {
    /// Marshal the requested DDCAPS_DX1/3/5/6/7 prefix for each supplied profile.
    pub fn get_caps(
        &self,
        driver: Option<&mut [u8]>,
        emulation: Option<&mut [u8]>,
    ) -> Result<(), Error> {
        if driver.is_none() && emulation.is_none() {
            return Err(Error::InvalidParams);
        }
        for bytes in [driver.as_deref(), emulation.as_deref()]
            .into_iter()
            .flatten()
        {
            caps_size(bytes)?;
        }
        for (hardware, output) in [(true, driver), (false, emulation)] {
            let Some(output) = output else {
                continue;
            };
            let size = caps_size(output)?;
            let out = &mut output[..size];
            out.fill(0);
            put(out, 0, size as u32);
            const BLT: u32 = 0x40;
            const FILL: u32 = 0x04000000;
            const COPY: u32 = BLT | FILL | 0x20000000; // CANCLIP
            let flags = if hardware {
                COPY | 1 | 0x20000
            } else {
                COPY | 0x200 | 0x400 | 0x8000 | 0x00400000 | 0x40000000 | 0x80000000
            };
            let keys = if hardware { 0 } else { 0x603 };
            let fx = if hardware {
                0
            } else {
                0x40 | 0x80 | 0x400 | 0x1000 | 0x4000 | 0x10000
            };
            let caps = 0x4
                | 0x8
                | 0x10
                | 0x20
                | 0x40
                | 0x200
                | 0x1000
                | 0x2000
                | 0x20000
                | 0x400000
                | if hardware { 0x4000 | 0x10000000 } else { 0x800 };
            put(out, 4, flags);
            if hardware {
                put(out, 8, 0x00800000 | 0x00200000 | 0x00400000); // managed textures, flip intervals and NOVSYNC
                put(out, 56, 0x400 | 0x200);
                let (total, free) = self.available_video_memory();
                put(out, 60, total.min(u32::MAX.into()) as u32);
                put(out, 64, free.min(u32::MAX.into()) as u32);
            }
            put(out, 12, keys);
            put(out, 16, fx);
            if !hardware {
                put(out, 24, 1 | 4 | 0x100 | 0x200);
            }
            put(out, 132, caps);
            if size == 380 {
                put(out, 364, caps);
            }
            let mut rops = [0u32; 8];
            for table in 0..256usize {
                // The host may supply a constant pattern, but arbitrary pattern
                // surfaces are not available for the advertised ROPs.
                if (hardware && matches!(table, 0 | 0xcc | 0xff))
                    || (!hardware && table >> 4 == table & 15)
                {
                    rops[table / 32] |= 1 << (table % 32);
                }
            }
            for (i, rop) in rops.into_iter().enumerate() {
                put(out, 100 + i * 4, rop);
            }
            if size >= 316 && !hardware {
                for base in [172, 216, 260] {
                    put(out, base, flags);
                    put(out, base + 4, keys);
                    put(out, base + 8, fx);
                    for (i, rop) in rops.into_iter().enumerate() {
                        put(out, base + 12 + i * 4, rop);
                    }
                }
            }
        }
        Ok(())
    }
    /// No FOURCC format can be created by the current native pixel profile.
    pub fn get_fourcc_codes(
        &self,
        count: &mut u32,
        _codes: Option<&mut [u32]>,
    ) -> Result<(), Error> {
        *count = 0;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::directdraw::Version;
    #[test]
    fn caps_prefixes_validate_both_destinations_and_keep_guards() {
        let dd = DirectDraw::new(Version::V1);
        for size in [172, 316, 364, 380] {
            let mut hal = vec![0xa5; size + 8];
            put(&mut hal, 0, size as u32);
            let mut hel = hal.clone();
            dd.get_caps(Some(&mut hal), Some(&mut hel)).unwrap();
            assert_eq!(&hel[size..], &[0xa5; 8]);
            assert_eq!(&hal[size..], &[0xa5; 8]);
            assert_eq!(word(&hal, 76), 0);
            assert_ne!(word(&hal, 4) & 1, 0);
            assert_eq!(word(&hel, 4) & 1, 0);
            assert_ne!(word(&hel, 100 + 4 * (0x66 / 32)) & (1 << (0x66 % 32)), 0);
            assert_eq!(word(&hal, 100 + 4 * (0x66 / 32)) & (1 << (0x66 % 32)), 0);
            let before = hal.clone();
            put(&mut hel, 0, 2);
            assert_eq!(
                dd.get_caps(Some(&mut hal), Some(&mut hel)),
                Err(Error::InvalidParams)
            );
            assert_eq!(hal, before);
        }
        let mut count = 2;
        let mut codes = [17, 18];
        dd.get_fourcc_codes(&mut count, Some(&mut codes)).unwrap();
        assert_eq!((count, codes), (0, [17, 18]));
    }
}
