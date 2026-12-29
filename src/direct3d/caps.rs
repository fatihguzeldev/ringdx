use super::*;

/// Windows memory order of IID_IDirect3DHALDevice.
pub const HAL_GUID: [u8; 16] = [
    0xe0, 0x3d, 0xe6, 0x84, 0xaa, 0x46, 0xcf, 0x11, 0x81, 0x6f, 0, 0, 0xc0, 0x20, 0x15, 0x6e,
];
pub const RGB_GUID: [u8; 16] = [
    0x60, 0x5c, 0x66, 0xa4, 0x73, 0x26, 0xcf, 0x11, 0xa3, 0x1a, 0, 0xaa, 0, 0xb9, 0x33, 0x56,
];
const MAX_TEXTURE_SIZE: u32 = 8192;

fn put(bytes: &mut [u8], offset: usize, values: &[u32]) {
    for (dst, value) in bytes[offset..].chunks_exact_mut(4).zip(values) {
        dst.copy_from_slice(&value.to_le_bytes());
    }
}
fn word(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

impl Direct3D {
    /// Search the active HAL profile using D3DFINDDEVICESEARCH and fill exactly
    /// the caller's revision of D3DFINDDEVICERESULT.
    pub fn find_device_matching(&self, search: &[u8], output: &mut [u8]) -> Result<()> {
        let version = self.version();
        let interface_size = match version {
            Version::V1 => 172,
            Version::V2 => 204,
            Version::V3 => 252,
            Version::V7 => return Err(Direct3dError::NO_INTERFACE),
        };
        if search.len() < 92 || word(search, 0) != 92 || output.len() < 4 {
            return Err(Direct3dError::INVALID_PARAMETERS);
        }
        let result_size = word(output, 0) as usize;
        if !matches!(result_size, 364 | 428 | 524) || output.len() < result_size {
            return Err(Direct3dError::INVALID_PARAMETERS);
        }
        let flags = word(search, 4);
        if flags & !0xffff != 0 {
            return Err(Direct3dError::INVALID_PARAMETERS);
        }
        let absent = || Direct3dError::from(directdraw::Error::NotFound);
        let (class, guid) = [(DeviceClass::Hal, HAL_GUID), (DeviceClass::Rgb, RGB_GUID)]
            .into_iter()
            .find(|(class, guid)| {
                (flags & 2 == 0 || search[16..32] == *guid)
                    && (flags & 4 == 0 || (word(search, 8) != 0) == (*class == DeviceClass::Hal))
            })
            .ok_or_else(absent)?;
        let size = (result_size - 20) / 2;
        let mut caps = [0; 252];
        put(&mut caps, 0, &[size as u32]);
        version.write_class_caps(class, &mut caps)?;
        if flags & 1 != 0 && word(search, 12) != word(&caps, 8) {
            return Err(absent());
        }
        // Each D3DFDS field selects a mask inside the requested line/triangle
        // D3DPRIMCAPS. Alpha comparison precedes blending in the flags only.
        const FIELDS: [(u32, usize); 11] = [
            (0x20, 4),
            (0x40, 8),
            (0x80, 12),
            (0x100, 24),
            (0x200, 16),
            (0x400, 20),
            (0x800, 28),
            (0x1000, 32),
            (0x2000, 36),
            (0x4000, 40),
            (0x8000, 44),
        ];
        for (selector, base) in [(8, 100), (16, 44)] {
            if flags & selector != 0
                && FIELDS.iter().any(|&(flag, field)| {
                    flags & flag != 0 && word(search, 36 + field) & !word(&caps, base + field) != 0
                })
            {
                return Err(absent());
            }
        }
        // The outer size sets the storage boundary. Windows identifies the
        // calling Direct3D interface in the embedded descriptors' size fields.
        output[4..20].copy_from_slice(&guid);
        output[20..result_size].fill(0);
        let descriptor = if class == DeviceClass::Hal {
            20
        } else {
            20 + size
        };
        output[descriptor..descriptor + size].copy_from_slice(&caps[..size]);
        put(output, 20, &[interface_size]);
        put(output, 20 + size, &[interface_size]);
        Ok(())
    }
}
fn prim_caps(bytes: &mut [u8], offset: usize, version: Version) {
    // D3DPRIMCAPS fields in SDK order. Width/height remain zero for stippling.
    put(
        bytes,
        offset,
        &[
            56,
            0x70,
            0x1_20b0,
            0xff,
            0x1fff,
            0x7ff,
            0xff,
            0x8520a,
            0xd | if version == Version::V7 { 0x1800 } else { 0 }, // Cube maps and alpha-blended keying arrived in DX7.
            0x0303_033f,
            0xcf,
            0x1f,
            0,
            0,
        ],
    );
}
impl Version {
    /// Write a D3DDEVICEDESC or the size-less D3DDEVICEDESC7 wire layout.
    /// D3D1-3 callers embed the requested structure revision in dwSize.
    pub fn write_device_caps(self, output: &mut [u8]) -> Result<usize> {
        self.write_class_caps(DeviceClass::Hal, output)
    }
    pub fn write_class_caps(self, class: DeviceClass, output: &mut [u8]) -> Result<usize> {
        let (hw_flags, guid) = match class {
            DeviceClass::Hal => (0x80000 | 0x200, HAL_GUID),
            DeviceClass::Rgb => (0, RGB_GUID),
            _ => return Err(Direct3dError::UNSUPPORTED),
        };
        let caps = self.capabilities();
        let requested = if self == Version::V7 {
            236
        } else {
            u32::from_le_bytes(
                output
                    .get(..4)
                    .ok_or(Direct3dError::INVALID_PARAMETERS)?
                    .try_into()
                    .unwrap(),
            ) as usize
        };
        if output.len() < requested
            || (self != Version::V7 && !matches!(requested, 172 | 204 | 252))
        {
            return Err(Direct3dError::INVALID_PARAMETERS);
        }
        let dst = &mut output[..requested];
        dst.fill(0);
        let dev = hw_flags | 0x400 | 0x100 | 0x40 | 1 | if self == Version::V7 { 0 } else { 0x10 };
        let stage_counts = caps.max_texture_stages | (caps.max_texture_stages << 16);
        let ops = (1..=24)
            .filter(|&op| self >= Version::V3 || !matches!(op, 17 | 22 | 23))
            .fold(0u32, |m, n| m | 1 << (n - 1));
        if self == Version::V7 {
            put(dst, 0, &[dev]);
            prim_caps(dst, 4, self);
            prim_caps(dst, 60, self);
            put(
                dst,
                116,
                &[
                    0x700,
                    0x600,
                    1,
                    1,
                    MAX_TEXTURE_SIZE,
                    MAX_TEXTURE_SIZE,
                    MAX_TEXTURE_SIZE,
                    MAX_TEXTURE_SIZE,
                    1,
                ],
            );
            put(
                dst,
                172,
                &[0xff, 8, ops, stage_counts, 8, f32::MAX.to_bits()],
            );
            dst[196..212].copy_from_slice(&guid);
            put(dst, 212, &[caps.user_clip_planes | 4 << 16, 0x3f]);
        } else {
            put(
                dst,
                0,
                &[requested as u32, 0x7ff, 2, dev, 8, 1, 1, 16, 15, 2, 8],
            );
            prim_caps(dst, 44, self);
            prim_caps(dst, 100, self);
            put(
                dst,
                156,
                &[
                    0x700,
                    0x600,
                    super::execute::MAX_EXECUTE_BYTES as u32,
                    u16::MAX.into(),
                ],
            );
            if requested >= 204 {
                put(dst, 172, &[1, 1, MAX_TEXTURE_SIZE, MAX_TEXTURE_SIZE]);
            }
            if requested >= 252 {
                put(dst, 204, &[MAX_TEXTURE_SIZE, MAX_TEXTURE_SIZE, 1]);
                put(dst, 236, &[0xff, 8, ops, stage_counts]);
            }
        }
        Ok(requested)
    }
}
impl Device {
    /// DX7 debug runtimes return D3D_OK (true) and the requested structure.
    /// Retail returns S_FALSE (false) without writing performance counters.
    pub fn get_info(&self, id: u32, output: &mut [u8]) -> Result<bool> {
        self.at_least(Version::V7)?;
        let minimum = match id {
            1 | 2 => 44,
            3 => 40,
            _ => return Err(Direct3dError::UNSUPPORTED),
        };
        if output.len() < minimum {
            return Err(Direct3dError::INVALID_PARAMETERS);
        }
        let Some(stats) = self.target.texture_stats() else {
            return Ok(false);
        };
        if self.scene {
            return Err(Direct3dError::INVALID_PARAMETERS);
        }
        // There is no separate driver texture manager. IDs 1 and 2
        // consequently return the same Direct3D-managed texture data.
        if id == 3 {
            put(output, 0, &stats.texturing());
        } else {
            put(output, 0, &stats.manager());
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::directdraw::{CooperativeLevel, DirectDraw, SurfaceDesc, Version as Dd};

    #[test]
    fn rgb_search_creation_and_caps_agree_on_the_memory_class() {
        let dd = DirectDraw::new(Dd::V7);
        dd.set_cooperative_level(CooperativeLevel::Normal { window: None })
            .unwrap();
        let factory = Direct3D::from_directdraw(&dd, Version::V3).unwrap();
        let mut classes = Vec::new();
        factory.enumerate_devices(|class, _| {
            classes.push(class);
            true
        });
        assert_eq!(classes, [DeviceClass::Rgb, DeviceClass::Hal]);
        let target = dd
            .create_surface(SurfaceDesc {
                system_memory: true,
                ..SurfaceDesc::render_target(16, 16, PixelFormat::Argb8888)
            })
            .unwrap();
        assert!(factory.create_device(DeviceClass::Hal, &target).is_err());
        let rgb = factory.create_device(DeviceClass::Rgb, &target).unwrap();
        assert_eq!(rgb.class(), DeviceClass::Rgb);
        let mut search = [0; 92];
        put(&mut search, 0, &[92, 6]); // GUID and bHardware == FALSE
        search[16..32].copy_from_slice(&RGB_GUID);
        let mut output = [0; 524];
        put(&mut output, 0, &[524]);
        factory.find_device_matching(&search, &mut output).unwrap();
        assert_eq!(&output[4..20], &RGB_GUID);
        assert_eq!(word(&output, 24), 0);
        let mut caps = [0; 252];
        put(&mut caps, 0, &[252]);
        rgb.write_device_caps(&mut caps).unwrap();
        assert_eq!(caps.as_slice(), &output[272..]);
        assert_eq!(word(&caps, 12) & 0x80000, 0);
        assert!(factory.find_device(DeviceClass::TnlHal).is_err());
    }
}
