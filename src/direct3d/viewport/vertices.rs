use crate::direct3d::{Device, Direct3dError as E, Result, ViewportObject, transform};

/// Borrowed fields of D3DTRANSFORMDATA after guest pointers have been resolved.
pub struct TransformData<'a> {
    pub size: u32,
    pub input: &'a [u8],
    pub input_stride: usize,
    pub output: &'a mut [u8],
    pub output_stride: usize,
    pub homogeneous: Option<&'a mut [u8]>,
    pub clip_intersection: u32,
    pub clip_union: u32,
    pub extent: [i32; 4],
}

fn fits(bytes: usize, count: usize, stride: usize, width: usize) -> bool {
    count == 0
        || (count - 1)
            .checked_mul(stride)
            .and_then(|start| start.checked_add(width))
            .is_some_and(|end| end <= bytes)
}

impl Device {
    /// Return the native offscreen bit mask. Each D3DHVERTEX is packed into
    /// sixteen bytes independently of the input and output vertex strides.
    pub fn transform_vertices_native(
        &self,
        object: &ViewportObject,
        count: usize,
        flags: u32,
        data: &mut TransformData<'_>,
    ) -> Result<u32> {
        self.legacy()?;
        if object.data.borrow().owner != Some(self.id) {
            return Err(E::INVALID_VIEWPORT);
        }
        let clipped = match flags {
            1 => true,
            2 => false,
            _ => return Err(E::INVALID_PARAMETERS),
        };
        if !matches!(data.size, 52 | 80)
            || !fits(data.input.len(), count, data.input_stride, 32)
            || !fits(data.output.len(), count, data.output_stride, 32)
            || clipped
                && !fits(
                    data.homogeneous.as_deref().map_or(0, <[u8]>::len),
                    count,
                    16,
                    16,
                )
        {
            return Err(E::INVALID_PARAMETERS);
        }
        if count > u16::MAX as usize {
            return Err(E::TOO_MANY_VERTICES);
        }
        let view = object.configured()?;
        view.validate()?;
        let matrix = transform::multiply(
            transform::multiply(self.state.world[0], self.state.view),
            self.state.projection,
        );
        let mut intersection = if clipped { u32::MAX } else { 0 };
        let mut union = 0;
        let mut extent = data.extent;
        let mut vertices = Vec::new();
        vertices
            .try_reserve_exact(count)
            .map_err(|_| E::OUT_OF_MEMORY)?;
        for n in 0..count {
            let input = &data.input[n * data.input_stride..];
            let mut p = [1.; 4];
            for (slot, bytes) in p[..3].iter_mut().zip(input.chunks_exact(4)) {
                *slot = f32::from_le_bytes(bytes.try_into().unwrap());
            }
            let h = transform::transform(p, matrix);
            if !h.into_iter().all(f32::is_finite) {
                return Err(E::INVALID_VERTEX);
            }
            let [x, y, z, w] = h;
            let [sx, sy] = view.project_xy(x, y, w);
            let outside = if clipped {
                let planes = [
                    sx < view.x as f32 * w,
                    sx > (view.x + view.width) as f32 * w,
                    sy < view.y as f32 * w,
                    sy > (view.y + view.height) as f32 * w,
                    z < 0.,
                    z > w,
                ];
                planes
                    .into_iter()
                    .enumerate()
                    .fold(0, |mask, (i, outside)| mask | u32::from(outside) << i)
            } else {
                0
            };
            union |= outside;
            intersection &= outside;
            let screen = if outside == 0 {
                let v = [sx / w, sy / w, z / w, w.recip()];
                if !v.into_iter().all(f32::is_finite) {
                    return Err(E::INVALID_VERTEX);
                }
                extent[0] = extent[0].min(v[0].floor() as i32);
                extent[1] = extent[1].min(v[1].floor() as i32);
                extent[2] = extent[2].max(v[0].ceil() as i32);
                extent[3] = extent[3].max(v[1].ceil() as i32);
                v
            } else {
                // XYZ are supplied separately by D3DHVERTEX for clipping. Keep
                // the TL record's RHW available to a later clipped execute buffer.
                [x, y, z, if w == 0. { 0. } else { w.recip() }]
            };
            vertices.push((screen, h, outside));
        }
        for (n, (screen, h, mask)) in vertices.into_iter().enumerate() {
            let output = &mut data.output[n * data.output_stride..];
            for (dst, x) in output.chunks_exact_mut(4).zip(screen) {
                dst.copy_from_slice(&x.to_le_bytes());
            }
            if mask == 0 {
                let input = &data.input[n * data.input_stride..];
                output[16..32].copy_from_slice(&input[16..32]);
            }
            if clipped {
                let homogeneous = &mut data.homogeneous.as_deref_mut().unwrap()[n * 16..];
                homogeneous[..4].copy_from_slice(&mask.to_le_bytes());
                for (dst, x) in homogeneous[4..16].chunks_exact_mut(4).zip(h) {
                    dst.copy_from_slice(&x.to_le_bytes());
                }
            }
        }
        data.extent = extent;
        data.clip_union = union;
        data.clip_intersection = (intersection & 0xfff) << 12;
        Ok(intersection)
    }
}

/// Resolved fields of D3DLIGHTDATA. The caller owns the position and texture
/// fields of each D3DTLVERTEX. LightElements writes only the two colors.
pub struct LightData<'a> {
    pub size: u32,
    pub input: &'a [u8],
    pub input_stride: usize,
    pub output: &'a mut [u8],
    pub output_stride: usize,
}

impl Device {
    pub fn light_elements_native(
        &self,
        object: &ViewportObject,
        count: usize,
        data: &mut LightData<'_>,
    ) -> Result<()> {
        use crate::direct3d::{ExecuteRuntime, draw::transform_for, vertex::InputVertex};
        if self.execute_runtime != ExecuteRuntime::DirectX2 {
            return Err(E::UNSUPPORTED);
        }
        if object.data.borrow().owner != Some(self.id) {
            return Err(E::INVALID_VIEWPORT);
        }
        if count > u16::MAX as usize {
            return Err(E::TOO_MANY_VERTICES);
        }
        if !matches!(data.size, 20 | 40)
            || data.input_stride < 24
            || data.output_stride < 32
            || !fits(data.input.len(), count, data.input_stride, 24)
            || !fits(data.output.len(), count, data.output_stride, 32)
        {
            return Err(E::INVALID_PARAMETERS);
        }
        let lights = self.lights_for(&self.state, Some(object));
        let target = self.target.render_image()?;
        let mut transform = transform_for(&self.state, object.configured()?, &lights, &target);
        transform.lighting = true;
        let mut colors = Vec::new();
        colors
            .try_reserve_exact(count)
            .map_err(|_| E::OUT_OF_MEMORY)?;
        for n in 0..count {
            let data = &data.input[n * data.input_stride..];
            let [x, y, z, nx, ny, nz] =
                std::array::from_fn(|i| f32::from_le_bytes(data[4 * i..][..4].try_into().unwrap()));
            if ![x, y, z, nx, ny, nz].into_iter().all(f32::is_finite) {
                return Err(E::INVALID_VERTEX);
            }
            let mut input = InputVertex::new(false, 3);
            input.position = [x, y, z, 1.];
            input.normal = Some([nx, ny, nz]);
            let vertex = transform.process(input)?.vertex;
            let [r, g, b, _] = vertex.specular;
            colors.push([vertex.diffuse, [r, g, b, vertex.fog]].map(transform::pack_argb));
        }
        for (n, color) in colors.into_iter().enumerate() {
            let offset = n * data.output_stride + 16;
            data.output[offset..offset + 8]
                .copy_from_slice(color.map(u32::to_le_bytes).as_flattened());
        }
        Ok(())
    }
}
