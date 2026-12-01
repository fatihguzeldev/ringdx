use super::*;

fn words<const N: usize>(bytes: &[u8]) -> Result<[u32; N]> {
    if bytes.len() < 4 * N {
        return Err(Direct3dError::INVALID_PARAMETERS);
    }
    Ok(std::array::from_fn(|i| {
        u32::from_le_bytes(bytes[4 * i..4 * i + 4].try_into().unwrap())
    }))
}
fn store<const N: usize>(bytes: &mut [u8], words: [u32; N]) -> Result<()> {
    let bytes = bytes
        .get_mut(..N * 4)
        .ok_or(Direct3dError::INVALID_PARAMETERS)?;
    for (out, word) in bytes.chunks_exact_mut(4).zip(words) {
        out.copy_from_slice(&word.to_le_bytes());
    }
    Ok(())
}

impl DeviceView<'_, Immediate7> {
    /// D3DVIEWPORT7 has six words and no leading size field.
    pub fn set_viewport_native(&mut self, bytes: &[u8]) -> Result<()> {
        let [x, y, width, height, min_z, max_z] = words(bytes)?;
        self.device.set_viewport(Viewport {
            x,
            y,
            width,
            height,
            min_depth: f32::from_bits(min_z),
            max_depth: f32::from_bits(max_z),
            projection: ViewportProjection::Standard,
        })
    }
    pub fn get_viewport_native(&self, bytes: &mut [u8]) -> Result<()> {
        let v = self.device.viewport();
        store(
            bytes,
            [
                v.x,
                v.y,
                v.width,
                v.height,
                v.min_depth.to_bits(),
                v.max_depth.to_bits(),
            ],
        )
    }
    pub fn set_material_native(&mut self, bytes: &[u8]) -> Result<()> {
        let data = words::<17>(bytes)?.map(f32::from_bits);
        self.device.set_material(Material {
            diffuse: data[..4].try_into().unwrap(),
            ambient: data[4..8].try_into().unwrap(),
            specular: data[8..12].try_into().unwrap(),
            emissive: data[12..16].try_into().unwrap(),
            power: data[16],
        })
    }
    pub fn get_material_native(&self, bytes: &mut [u8]) -> Result<()> {
        let m = self.device.material();
        let mut data = [0f32; 17];
        data[..4].copy_from_slice(&m.diffuse);
        data[4..8].copy_from_slice(&m.ambient);
        data[8..12].copy_from_slice(&m.specular);
        data[12..16].copy_from_slice(&m.emissive);
        data[16] = m.power;
        store(bytes, data.map(f32::to_bits))
    }
    pub fn set_light_native(&mut self, index: u32, bytes: &[u8]) -> Result<()> {
        let raw = words::<26>(bytes)?;
        let kind = match raw[0] {
            1 => LightType::Point,
            2 => LightType::Spot,
            3 => LightType::Directional,
            _ => return Err(Direct3dError::INVALID_PARAMETERS),
        };
        let v = raw.map(f32::from_bits);
        self.device.set_light(
            index,
            Light {
                kind,
                diffuse: v[1..5].try_into().unwrap(),
                specular: v[5..9].try_into().unwrap(),
                ambient: v[9..13].try_into().unwrap(),
                position: v[13..16].try_into().unwrap(),
                direction: v[16..19].try_into().unwrap(),
                range: v[19],
                falloff: v[20],
                attenuation: v[21..24].try_into().unwrap(),
                theta: v[24],
                phi: v[25],
            },
        )
    }
    pub fn get_light_native(&self, index: u32, bytes: &mut [u8]) -> Result<()> {
        let l = self.device.light(index)?;
        let mut v = [0f32; 26];
        v[1..5].copy_from_slice(&l.diffuse);
        v[5..9].copy_from_slice(&l.specular);
        v[9..13].copy_from_slice(&l.ambient);
        v[13..16].copy_from_slice(&l.position);
        v[16..19].copy_from_slice(&l.direction);
        v[19] = l.range;
        v[20] = l.falloff;
        v[21..24].copy_from_slice(&l.attenuation);
        v[24] = l.theta;
        v[25] = l.phi;
        let mut raw = v.map(f32::to_bits);
        raw[0] = match l.kind {
            LightType::Point => 1,
            LightType::Spot => 2,
            LightType::Directional => 3,
            LightType::ParallelPoint => return Err(Direct3dError::INVALID_PARAMETERS),
        };
        store(bytes, raw)
    }
}
