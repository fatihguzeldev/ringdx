use super::{state::Member, *};
use crate::{
    direct3d::{self as d, transform::Transform, vertex::InputVertex},
    shaders::{VertexField, VertexLayout, VertexValue},
};
use std::rc::Rc;

struct Source {
    offset: usize,
    stride: usize,
    bytes: Rc<[u8]>,
}
fn value(field: VertexField, streams: &[Option<Source>; 16], index: u32) -> Result<[f32; 4]> {
    let s = streams[field.stream as usize]
        .as_ref()
        .ok_or(Error::INVALID_CALL)?;
    let offset = (index as usize)
        .checked_mul(s.stride)
        .and_then(|v| v.checked_add(s.offset))
        .and_then(|v| v.checked_add(field.offset.into()))
        .ok_or(Error::INVALID_CALL)?;
    Ok(field
        .format
        .unpack(s.bytes.get(offset..).ok_or(Error::INVALID_CALL)?)?)
}
pub(super) fn rgba(value: u32) -> [f32; 4] {
    [value >> 16, value >> 8, value, value >> 24].map(|v| (v & 255) as f32 / 255.)
}
impl Device {
    pub fn create_vertex_buffer(
        &mut self,
        len: usize,
        usage: Usage,
        fvf: u32,
        pool: Pool,
    ) -> Result<Buffer> {
        if fvf != 0 {
            VertexLayout::from_fvf(self.shader_policy(), fvf)?;
        }
        let b = self.create_buffer(BufferKind::Vertex, len, usage, pool)?;
        b.declare_fvf(fvf);
        Ok(b)
    }
    pub fn process_vertices(
        &self,
        first: u32,
        dest_index: u32,
        count: u32,
        dest: &Buffer,
        output: Option<&Declaration>,
        flags: u32,
    ) -> Result<()> {
        self.live()?;
        self.validate(dest.life())?;
        let src = self.state.layout.as_ref().ok_or(Error::INVALID_CALL)?;
        if self.recording.is_some()
            || dest.kind() != BufferKind::Vertex
            || dest.is_locked()
            || dest.usage().contains(Usage::TEXT_API)
            || output.is_some_and(|d| d.owner != self.owner)
        {
            return Err(Error::INVALID_CALL);
        }
        let shader = self.state.shaders[0].as_ref();
        if output.is_some() != shader.is_some_and(|s| s.inner.version().0 >= 3) {
            return Err(Error::INVALID_CALL);
        }
        let fvf;
        let layout = if let Some(d) = output {
            d.inner.as_ref()
        } else {
            fvf = VertexLayout::from_fvf(self.shader_policy(), dest.fvf())?;
            &fvf
        };
        if layout
            .attributes()
            .iter()
            .any(|f| f.stream != 0 || f.method != 0)
        {
            return Err(Error::INVALID_CALL);
        }
        if output.is_some() {
            use crate::shaders::AttributeFormat::*;
            let fields = layout.attributes();
            for (i, f) in fields.iter().enumerate() {
                let end = u32::from(f.offset) + u32::from(f.format.bytes());
                if !matches!(f.format, Float1 | Float2 | Float3 | Float4 | D3dColor)
                    || fields[..i].iter().any(|old| {
                        u32::from(old.offset) < end
                            && u32::from(f.offset)
                                < u32::from(old.offset) + u32::from(old.format.bytes())
                    })
                {
                    return Err(Error::INVALID_CALL);
                }
            }
        }
        let stride = layout.stride(0) as usize;
        let dst = (dest_index as usize)
            .checked_mul(stride)
            .ok_or(Error::INVALID_CALL)?;
        let len = (count as usize)
            .checked_mul(stride)
            .ok_or(Error::INVALID_CALL)?;
        if dst.checked_add(len).is_none_or(|n| n > dest.len())
            || first.checked_add(count).is_none()
            || flags & LockFlags::READ_ONLY != 0
        {
            return Err(Error::INVALID_CALL);
        }
        let mut streams: [Option<Source>; 16] = Default::default();
        for f in src.layout().attributes() {
            let slot = f.stream as usize;
            if self.state.frequency[slot] != 1 || f.method != 0 {
                return Err(Error::INVALID_CALL);
            }
            if streams[slot].is_none() {
                let b = self.state.streams[slot]
                    .as_ref()
                    .ok_or(Error::INVALID_CALL)?;
                streams[slot] = Some(Source {
                    offset: b.offset as usize,
                    stride: b.stride as usize,
                    bytes: b.buffer.snapshot()?,
                })
            }
            if count > 0 {
                value(*f, &streams, first + count - 1)?;
            }
        }
        let shader_inputs = shader
            .map(|s| s.inner.vertex_input_fields(src.layout()))
            .transpose()?;
        let lights: Vec<_> = self
            .state
            .enabled_lights
            .iter()
            .filter_map(|n| self.state.lights.get(n).copied())
            .collect();
        let worlds = std::array::from_fn(|i| self.transform(256 + i as u32).unwrap());
        let [x, y, width, height] = self.state.viewport;
        let [min_depth, max_depth] = self.state.z_range;
        let rs = |key| self.state.scalar(Member::Render(key));
        let transform = Transform {
            world: &worlds,
            view: self.transform(2)?,
            projection: self.transform(3)?,
            viewport: d::Viewport {
                x,
                y,
                width,
                height,
                min_depth,
                max_depth,
                projection: d::ViewportProjection::Standard,
            },
            width,
            height,
            lighting: rs(137) != 0,
            normalize_normals: rs(143) != 0,
            local_viewer: rs(142) != 0,
            color_vertex: rs(141) != 0,
            material_sources: [145, 147, 146, 148].map(rs),
            material: self.state.material,
            lights: &lights,
            ambient: rgba(rs(139)),
            fog_mode: if rs(28) != 0 { rs(140) } else { 0 },
            fog_start: f32::from_bits(rs(36)),
            fog_end: f32::from_bits(rs(37)),
            fog_density: f32::from_bits(rs(38)),
            range_fog: rs(48) != 0,
            blend_weights: rs(151) as usize,
            cache: Default::default(),
        };
        if shader.is_none() && transform.blend_weights > 3 {
            return Err(Error::NOT_AVAILABLE);
        }
        if count == 0 {
            return Ok(());
        }
        // The mapped bytes are private staging. An error on the last vertex drops it without publishing any prefix.
        let mut dest = dest.lock(dst, len, LockFlags(flags & !1))?;
        for (local, vertex) in dest.bytes_mut()?.chunks_exact_mut(stride).enumerate() {
            let index = first + local as u32;
            let mut copied = Vec::with_capacity(src.layout().attributes().len());
            let mut input = InputVertex::new(false, 3);
            for &field in src.layout().attributes() {
                let v = value(field, &streams, index)?;
                copied.push(VertexValue {
                    usage: field.usage,
                    usage_index: field.usage_index,
                    value: v,
                    lanes: ((1u16 << field.format.components()) - 1) as u8,
                });
                match (field.usage, field.usage_index) {
                    (0, 0) | (9, 0) => {
                        input.position = v;
                        input.transformed = field.usage == 9
                    }
                    (1, 0) => {
                        input.weights[..4].copy_from_slice(&v);
                        input.weight_count = field.format.components()
                    }
                    (3, 0) => input.normal = Some([v[0], v[1], v[2]]),
                    (10, 0) => input.diffuse = Some(v),
                    (10, 1) => input.specular = Some(v),
                    (5, n) if n < 8 => {
                        input.texcoords[n as usize] = v;
                        input.texcoord_sizes[n as usize] = field.format.components() as u8
                    }
                    _ => {}
                }
            }
            let mut outputs = if let Some((s, map)) = shader.zip(shader_inputs.as_ref()) {
                let mut regs = [[0.; 4]; 16];
                for (reg, field) in map.iter().enumerate() {
                    if let Some(f) = field {
                        regs[reg] = value(*f, &streams, index)?;
                    }
                }
                let mut err = None;
                let v =
                    s.inner
                        .execute_vertex(&regs, &self.state.banks[0], |slot, p| {
                            match self.sample_vertex(slot, p) {
                                Ok(c) => c,
                                Err(e) => {
                                    err = Some(e);
                                    [0.; 4]
                                }
                            }
                        })?;
                if let Some(e) = err {
                    return Err(e);
                }
                v
            } else {
                let out = transform.process(input).map_err(|_| Error::INVALID_CALL)?;
                let mut values = vec![VertexValue {
                    usage: 0,
                    usage_index: 0,
                    lanes: 15,
                    value: out.clip,
                }];
                if transform.lighting && !input.transformed {
                    for (i, c) in [out.vertex.diffuse, out.vertex.specular]
                        .into_iter()
                        .enumerate()
                    {
                        values.push(VertexValue {
                            usage: 10,
                            usage_index: i as u8,
                            lanes: 15,
                            value: c,
                        })
                    }
                }
                values
            };
            if let Some(clip) = outputs
                .iter()
                .find(|v| v.usage == 0 && v.usage_index == 0)
                .copied()
            {
                let [cx, cy, cz, w] = clip.value;
                let clipped = rs(136) != 0 && (cx.abs() > w || cy.abs() > w || cz < 0. || cz > w);
                let pos = if clipped || w == 0. {
                    clip.value
                } else {
                    [
                        x as f32 + (cx / w + 1.) * width as f32 * 0.5,
                        y as f32 + (1. - cy / w) * height as f32 * 0.5,
                        min_depth + cz / w * (max_depth - min_depth),
                        w.recip(),
                    ]
                };
                outputs.push(VertexValue {
                    usage: 9,
                    usage_index: 0,
                    lanes: 15,
                    value: pos,
                });
            }
            for f in layout.attributes() {
                let matches =
                    |v: &&VertexValue| v.usage == f.usage && v.usage_index == f.usage_index;
                let v = outputs.iter().find(matches).or_else(|| {
                    if flags & 1 == 0 {
                        copied.iter().find(matches)
                    } else {
                        None
                    }
                });
                if let Some(v) = v {
                    f.format
                        .pack(&mut vertex[f.offset as usize..], v.value, v.lanes)?
                }
            }
        }
        dest.unlock()
    }
    fn sample_vertex(&self, slot: u8, p: [f32; 4]) -> Result<[f32; 4]> {
        let i = 16 + slot as usize;
        let t = self
            .state
            .textures
            .get(i)
            .and_then(Option::as_ref)
            .ok_or(Error::INVALID_CALL)?;
        let TextureBinding::Color(t) = t else {
            return Err(Error::INVALID_CALL);
        };
        let sampler = |key| self.state.scalar(Member::Sampler(i, key));
        if t.kind != TextureKind::Texture2D
            || sampler(5) > 1
            || sampler(6) > 1
            || sampler(7) > 1
            || sampler(11) != 0
        {
            return Err(Error::NOT_AVAILABLE);
        }
        let level = if sampler(7) == 0 {
            0
        } else {
            (p[3].round().max(sampler(9) as f32) as usize).min(t.levels.len() - 1)
        };
        let image = &t.levels[level][0].image;
        let addr = |value: f32, n: u32, mode: u32| -> Result<Option<usize>> {
            let x = (value * n as f32).floor() as i64;
            let n = i64::from(n);
            Ok(Some(match mode {
                1 => x.rem_euclid(n),
                2 => {
                    let t = x.rem_euclid(2 * n);
                    if t >= n { 2 * n - 1 - t } else { t }
                }
                3 => x.clamp(0, n - 1),
                4 if x < 0 || x >= n => return Ok(None),
                4 => x,
                _ => return Err(Error::NOT_AVAILABLE),
            } as usize))
        };
        let Some(x) = addr(p[0], image.width(), sampler(1))? else {
            return Ok(rgba(sampler(4)));
        };
        let Some(y) = addr(p[1], image.height(), sampler(2))? else {
            return Ok(rgba(sampler(4)));
        };
        let off = y * image.pitch() as usize + x * image.format().bytes_per_pixel() as usize;
        if image.format() == crate::graphics::PixelFormat::Index8 {
            return Ok(self
                .state
                .palettes
                .color(image.try_read(|b| b[off])?)
                .map(|b| f32::from(b) / 255.));
        }
        let c = image
            .try_read(|b| {
                image.format().bgra(
                    &b[off..off + image.format().bytes_per_pixel() as usize],
                    &[],
                )
            })?
            .ok_or(Error::NOT_AVAILABLE)?;
        Ok([c[2], c[1], c[0], c[3]].map(|v| f32::from(v) / 255.))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn process_vertices_maps_viewport_and_preserves_unwritten_fields_and_invalid_dest() {
        let mut d = Factory::new(Version::D3d9)
            .create_device(
                1,
                1,
                PresentationParameters::windowed(32, 16, crate::graphics::PixelFormat::Argb8888),
            )
            .unwrap();
        d.set_fvf(0x42).unwrap();
        d.set_render_state(137, 0).unwrap();
        let src = d
            .create_vertex_buffer(16, Usage(0), 0x42, Pool::Managed)
            .unwrap();
        let dest = d
            .create_vertex_buffer(40, Usage(0), 0x44, Pool::Managed)
            .unwrap();
        let mut w = src.lock(0, 0, LockFlags(0)).unwrap();
        for (i, v) in [0.5f32, -0.5, 0.25].into_iter().enumerate() {
            w.bytes_mut().unwrap()[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes())
        }
        w.bytes_mut().unwrap()[12..16].copy_from_slice(&[3, 4, 5, 6]);
        w.unlock().unwrap();
        d.set_stream(0, Some(&src), 0, 16).unwrap();
        d.process_vertices(0, 1, 1, &dest, None, 0).unwrap();
        let before = dest.snapshot().unwrap();
        assert_eq!(&before[..20], &[0u8; 20]);
        assert_eq!(&before[36..], &[3, 4, 5, 6]);
        let pos: Vec<_> = before[20..36]
            .chunks_exact(4)
            .map(|s| f32::from_le_bytes(s.try_into().unwrap()))
            .collect();
        assert_eq!(pos, [24., 12., 0.25, 1.]);
        assert_eq!(
            d.process_vertices(0, 1, 2, &dest, None, 0),
            Err(Error::INVALID_CALL)
        );
        assert!(Rc::ptr_eq(&before, &dest.snapshot().unwrap()));
        d.process_vertices(0, 0, 1, &dest, None, 1).unwrap();
        assert_eq!(&dest.snapshot().unwrap()[16..20], &[0; 4])
    }
}
