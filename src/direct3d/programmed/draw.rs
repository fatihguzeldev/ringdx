use super::{
    state::{Member, Value},
    *,
};
use crate::{
    graphics::{self as g, programmable as gpu},
    shaders::{PipelineShader, ShaderStage, VertexLayout},
};
use std::{collections::HashMap, ops::Range, rc::Rc};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Primitive {
    Points,
    Lines,
    LineStrip,
    Triangles,
    TriangleStrip,
    TriangleFan,
}
impl Primitive {
    pub(super) fn shape(self, count: u32) -> Result<(gpu::Assembly, u32)> {
        use gpu::Assembly as A;
        let (topology, width, extra) = match self {
            Self::Points => (A::Points, 1, 0),
            Self::Lines => (A::Lines, 2, 0),
            Self::LineStrip => (A::LineStrip, 1, 1),
            Self::Triangles => (A::Triangles, 3, 0),
            Self::TriangleStrip => (A::TriangleStrip, 1, 2),
            Self::TriangleFan => (A::Triangles, 1, 2),
        };
        let n = count
            .checked_mul(width)
            .and_then(|v| v.checked_add(if count == 0 { 0 } else { extra }))
            .ok_or(Error::INVALID_CALL)?;
        Ok((topology, n))
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct IndexedRange {
    pub base_vertex: i32,
    pub min_vertex: u32,
    pub vertex_count: u32,
    pub start_index: u32,
}
pub(super) enum Geometry<'a> {
    Bound {
        first: u32,
        index: Option<IndexedRange>,
    },
    User {
        declaration: Option<&'a Declaration>,
        vertices: Input<'a>,
        stride: u32,
        index: Option<(IndexedRange, Input<'a>, gpu::IndexWidth)>,
    },
}
pub(super) enum Input<'a> {
    Borrowed(&'a [u8]),
    Owned(Rc<[u8]>),
}
impl Input<'_> {
    fn retain(&self, end: usize) -> Result<Rc<[u8]>> {
        match self {
            Self::Borrowed(b) => owned(b.get(..end).ok_or(Error::INVALID_CALL)?),
            Self::Owned(b) if b.len() >= end => Ok(b.clone()),
            _ => Err(Error::INVALID_CALL),
        }
    }
}
type VariantKey = ([u64; 4], Rc<[crate::shaders::FixedStage; 8]>);
#[derive(Default)]
pub(super) struct Programs {
    variants: HashMap<VariantKey, Rc<PipelineShader>>,
    last: Option<(VariantKey, Rc<PipelineShader>)>,
    source_bytes: usize,
    missing_texture: Option<g::Image>,
}
fn owned(bytes: &[u8]) -> Result<Rc<[u8]>> {
    let mut copy = Vec::new();
    copy.try_reserve_exact(bytes.len())
        .map_err(|_| Error::OUT_OF_MEMORY)?;
    copy.extend_from_slice(bytes);
    Ok(copy.into())
}
fn extent(first: u32, n: u32, stride: u32, field_end: u32, offset: u32) -> Result<usize> {
    if n == 0 {
        return Ok(offset as usize);
    }
    let last = first.checked_add(n - 1).ok_or(Error::INVALID_CALL)?;
    usize::try_from(u64::from(last) * u64::from(stride) + u64::from(field_end) + u64::from(offset))
        .map_err(|_| Error::INVALID_CALL)
}
fn index_value(bytes: &[u8]) -> u32 {
    if bytes.len() == 2 {
        u32::from(u16::from_le_bytes(bytes.try_into().unwrap()))
    } else {
        u32::from_le_bytes(bytes.try_into().unwrap())
    }
}
fn index_width(format: gpu::IndexWidth) -> usize {
    match format {
        gpu::IndexWidth::U16 => 2,
        gpu::IndexWidth::U32 => 4,
    }
}
fn index_view(e: &gpu::Elements, start: u32, count: u32) -> Result<&[u8]> {
    let width = index_width(e.format);
    let first = (start as usize)
        .checked_mul(width)
        .ok_or(Error::INVALID_CALL)?;
    let len = (count as usize)
        .checked_mul(width)
        .ok_or(Error::INVALID_CALL)?;
    e.data
        .get(first..first.checked_add(len).ok_or(Error::INVALID_CALL)?)
        .ok_or(Error::INVALID_CALL)
}
fn fan_indices(first: u32, count: u32, src: Option<&gpu::Elements>) -> Result<gpu::Elements> {
    let src = src
        .map(|e| index_view(e, first, count).map(|bytes| (bytes, index_width(e.format))))
        .transpose()?;
    let v = |i: u32| -> u32 {
        if let Some((bytes, w)) = src {
            let j = i as usize * w;
            index_value(&bytes[j..j + w])
        } else {
            first + i
        }
    };
    let len = (count.saturating_sub(2) as usize)
        .checked_mul(12)
        .ok_or(Error::OUT_OF_MEMORY)?;
    let mut out = Vec::new();
    out.try_reserve_exact(len)
        .map_err(|_| Error::OUT_OF_MEMORY)?;
    for i in 2..count {
        for x in [v(0), v(i - 1), v(i)] {
            out.extend_from_slice(&x.to_le_bytes())
        }
    }
    Ok(gpu::Elements {
        data: out.into(),
        byte_offset: 0,
        format: gpu::IndexWidth::U32,
    })
}
impl Device {
    pub fn draw_primitive(
        &mut self,
        b: &mut impl gpu::Backend,
        kind: Primitive,
        start: u32,
        count: u32,
    ) -> Result<()> {
        self.emit(
            b,
            kind,
            count,
            Geometry::Bound {
                first: start,
                index: None,
            },
        )
    }
    pub fn draw_indexed_primitive(
        &mut self,
        b: &mut impl gpu::Backend,
        kind: Primitive,
        index: IndexedRange,
        count: u32,
    ) -> Result<()> {
        self.emit(
            b,
            kind,
            count,
            Geometry::Bound {
                first: index.start_index,
                index: Some(index),
            },
        )
    }
    pub fn draw_primitive_up(
        &mut self,
        b: &mut impl gpu::Backend,
        kind: Primitive,
        count: u32,
        vertices: &[u8],
        stride: u32,
    ) -> Result<()> {
        self.emit(
            b,
            kind,
            count,
            Geometry::User {
                declaration: None,
                vertices: Input::Borrowed(vertices),
                stride,
                index: None,
            },
        )?;
        self.assign(Member::Stream(0), Value::Stream(None));
        Ok(())
    }
    #[allow(clippy::too_many_arguments)]
    pub fn draw_indexed_primitive_up(
        &mut self,
        b: &mut impl gpu::Backend,
        kind: Primitive,
        count: u32,
        min: u32,
        n: u32,
        indices: &[u8],
        width: gpu::IndexWidth,
        vertices: &[u8],
        stride: u32,
    ) -> Result<()> {
        self.emit(
            b,
            kind,
            count,
            Geometry::User {
                declaration: None,
                vertices: Input::Borrowed(vertices),
                stride,
                index: Some((
                    IndexedRange {
                        base_vertex: 0,
                        min_vertex: min,
                        vertex_count: n,
                        start_index: 0,
                    },
                    Input::Borrowed(indices),
                    width,
                )),
            },
        )?;
        self.assign(Member::Stream(0), Value::Stream(None));
        self.assign(Member::Indices, Value::Indices(None));
        Ok(())
    }
    pub(super) fn draw_patch_mesh(
        &mut self,
        b: &mut impl gpu::Backend,
        declaration: &Declaration,
        vertices: Rc<[u8]>,
        stride: u32,
        indices: Rc<[u8]>,
    ) -> Result<()> {
        if stride == 0
            || !vertices.len().is_multiple_of(stride as usize)
            || !indices.len().is_multiple_of(12)
        {
            return Err(Error::INVALID_CALL);
        }
        let count = u32::try_from(indices.len() / 12).map_err(|_| Error::INVALID_CALL)?;
        let vertex_count =
            u32::try_from(vertices.len() / stride as usize).map_err(|_| Error::INVALID_CALL)?;
        self.emit(
            b,
            Primitive::Triangles,
            count,
            Geometry::User {
                declaration: Some(declaration),
                vertices: Input::Owned(vertices),
                stride,
                index: Some((
                    IndexedRange {
                        base_vertex: 0,
                        min_vertex: 0,
                        vertex_count,
                        start_index: 0,
                    },
                    Input::Owned(indices),
                    gpu::IndexWidth::U32,
                )),
            },
        )
    }
    fn program(
        &mut self,
        points: Option<bool>,
        depth_bias: bool,
        physical: Option<&Declaration>,
    ) -> Result<Rc<PipelineShader>> {
        let fixed_stages = self.state.stages()?;
        let decl = physical
            .or(self.state.layout.as_ref())
            .ok_or(Error::INVALID_CALL)?;
        let stages = &self.state.shaders;
        let vs = stages[0].as_ref().map(|s| s.inner.as_ref());
        let ps = stages[1].as_ref().map(|s| s.inner.as_ref());
        if vs.is_none() {
            self.state.check_vertex_blend(decl.layout())?;
        }
        let vs3 = vs.filter(|s| {
            s.version().0 == 3
                && !decl
                    .layout()
                    .attributes()
                    .iter()
                    .any(|f| (f.usage, f.usage_index) == (9, 0))
        });
        let ps3 = ps.is_some_and(|s| s.version().0 == 3);
        if vs3.is_some() != ps3
            && !(self.software_vertex_processing() && vs3.is_some_and(|s| s.legacy_outputs()))
        {
            return Err(Error::INVALID_CALL);
        }
        let flat_colors = self.state.scalar(Member::Render(9)) == 1;
        let key = [
            points.map_or(0, |sprite| 1 + u64::from(sprite))
                | (u64::from(flat_colors) << 2)
                | (u64::from(depth_bias) << 3),
            decl.id(),
            stages[0].as_ref().map_or(0, Shader::id),
            stages[1].as_ref().map_or(0, Shader::id),
        ];
        if let Some(((old, stages), p)) = &self.programs.last
            && *old == key
            && Rc::ptr_eq(stages, &fixed_stages)
        {
            return Ok(p.clone());
        }
        let lookup = (key, fixed_stages.clone());
        let made = if let Some(p) = self.programs.variants.get(&lookup) {
            p.clone()
        } else {
            let p = Rc::new(PipelineShader::assemble_with_state(
                vs,
                ps,
                &decl.inner,
                crate::shaders::Rasterization {
                    points,
                    flat_colors,
                    depth_bias,
                },
                &fixed_stages,
            )?);
            // Budget translated source separately from the backend's compiled pipeline residency.
            if self.programs.variants.len() >= 8192
                || self.programs.source_bytes.saturating_add(p.source().len()) > 128 * 1024 * 1024
            {
                self.programs.variants.clear();
                self.programs.source_bytes = 0;
            }
            self.programs.source_bytes += p.source().len();
            self.programs.variants.insert(lookup, p.clone());
            p
        };
        self.programs.last = Some(((key, fixed_stages), made.clone()));
        Ok(made)
    }
    fn emit(
        &mut self,
        b: &mut impl gpu::Backend,
        kind: Primitive,
        count: u32,
        source: Geometry,
    ) -> Result<()> {
        if self.emulate_loss() {
            return Ok(());
        }
        self.live()?;
        if !self.scene || self.recording.is_some() {
            return Err(Error::INVALID_CALL);
        }
        let key = super::replay::BoundDraw::new(&self.state, kind, count, &source);
        if let Some((record, range)) = key.and_then(|k| self.state.replay.find(k)) {
            return record.submit(&self.state, range, b);
        }
        let (primitive, n) = kind.shape(count)?;
        let mut physical = None;
        let (first, info, mut elements, user) = match source {
            Geometry::Bound { first, index: None } => (first, None, None, None),
            Geometry::Bound {
                first,
                index: Some(mut i),
            } => {
                let (buffer, base) = self.state.indices.as_ref().ok_or(Error::INVALID_CALL)?;
                if self.version == Version::D3d8 {
                    if i.base_vertex != 0 {
                        return Err(Error::INVALID_CALL);
                    }
                    i.base_vertex = i32::try_from(*base).map_err(|_| Error::INVALID_CALL)?;
                }
                let format = match buffer.kind() {
                    BufferKind::Index16 => gpu::IndexWidth::U16,
                    BufferKind::Index32 => gpu::IndexWidth::U32,
                    _ => return Err(Error::INVALID_CALL),
                };
                (
                    first,
                    Some(i),
                    Some(gpu::Elements {
                        data: buffer.snapshot()?,
                        format,
                        byte_offset: 0,
                    }),
                    None,
                )
            }
            Geometry::User {
                declaration,
                vertices,
                stride,
                index,
            } => {
                physical = declaration;
                if stride == 0 {
                    return Err(Error::INVALID_CALL);
                }
                let mut el = None;
                let mut info = None;
                if let Some((i, bytes, format)) = index {
                    let size = (n as usize)
                        .checked_mul(index_width(format))
                        .ok_or(Error::INVALID_CALL)?;
                    el = Some(gpu::Elements {
                        data: bytes.retain(size)?,
                        format,
                        byte_offset: 0,
                    });
                    info = Some(i);
                }
                (0, info, el, Some((vertices, stride)))
            }
        };
        let mut range = first..first.checked_add(n).ok_or(Error::INVALID_CALL)?;
        let (vertices, base) = if let (Some(i), Some(e)) = (info, elements.as_ref()) {
            if kind == Primitive::Points {
                return Err(Error::INVALID_CALL);
            }
            let end = i
                .min_vertex
                .checked_add(i.vertex_count)
                .ok_or(Error::INVALID_CALL)?;
            let limits = i.min_vertex..end;
            if index_view(e, first, n)?
                .chunks_exact(index_width(e.format))
                .any(|v| !limits.contains(&index_value(v)))
            {
                return Err(Error::INVALID_CALL);
            }
            let first = u32::try_from(i64::from(i.min_vertex) + i64::from(i.base_vertex))
                .map_err(|_| Error::INVALID_CALL)?;
            (
                first
                    ..first
                        .checked_add(i.vertex_count)
                        .ok_or(Error::INVALID_CALL)?,
                i.base_vertex,
            )
        } else {
            (range.clone(), 0)
        };
        let decl = physical
            .or(self.state.layout.as_ref())
            .ok_or(Error::INVALID_CALL)?;
        let frequency = self.state.frequency[0];
        let instances = if frequency >> 30 == 1 {
            if info.is_none() || user.is_some() || self.state.shaders[0].is_none() {
                return Err(Error::INVALID_CALL);
            }
            frequency & 0x3fff_ffff
        } else {
            1
        };
        let streams = self.resolve_streams(&decl.inner, vertices, instances, user)?;
        if kind == Primitive::TriangleFan {
            elements = Some(fan_indices(first, n, elements.as_ref())?);
            range = 0..count.checked_mul(3).ok_or(Error::INVALID_CALL)?;
        }
        let rs = |k| self.state.scalar(Member::Render(k));
        let sprite = rs(156) != 0;
        let size = f32::from_bits(rs(154));
        let min = f32::from_bits(rs(155));
        let max = f32::from_bits(rs(166));
        let points = if kind == Primitive::Points
            && (sprite
                || rs(157) != 0
                || size != 1.
                || min > 1.
                || max < 1.
                || self.state.shaders[0].is_some()
                || decl.layout().attributes().iter().any(|f| f.usage == 4))
        {
            if !size.is_finite() || !min.is_finite() || !max.is_finite() || min < 0. || min > max {
                return Err(Error::INVALID_CALL);
            }
            let max = max.min(64.);
            Some(gpu::PointSize {
                size,
                min: min.min(max),
                max,
            })
        } else {
            None
        };
        let lit_input = self.state.shaders[0].is_none()
            && decl.layout().attributes().iter().any(|f| f.usage == 3);
        let depth_bias = self.depth.is_some()
            && self.version != Version::D3d8
            && matches!(
                kind,
                Primitive::Triangles | Primitive::TriangleStrip | Primitive::TriangleFan
            )
            && (f32::from_bits(rs(195)) != 0. || f32::from_bits(rs(175)) != 0.);
        if depth_bias
            && (!f32::from_bits(rs(195)).is_finite() || !f32::from_bits(rs(175)).is_finite())
        {
            return Err(Error::INVALID_CALL);
        }
        let fixed = self.state.fixed_uniforms(lit_input);
        let shader = self.program(points.map(|_| sprite), depth_bias, physical)?;
        let colors: [Option<g::Image>; 4] =
            std::array::from_fn(|i| self.targets[i].as_ref().map(|s| s.image.clone()));
        let count = colors
            .iter()
            .rposition(Option::is_some)
            .map_or(0, |i| i + 1);
        self.check_targets()?;
        let samples = self.draw_samples(&shader, &colors)?;
        let [x, y, width, height] = self.state.viewport;
        let [near, far] = self.state.z_range;
        let raster = if let Some(r) = &self.state.resolved.raster {
            r.clone()
        } else {
            let r = self.draw_raster()?;
            self.state.resolved.raster = Some(r.clone());
            r
        };
        let rs = |k| self.state.scalar(Member::Render(k));
        if n == 0 {
            return Ok(());
        }
        let packet = gpu::Draw {
            colors: &colors[..count],
            depth: self.depth.as_ref().map(|s| &s.image),
            shader: &shader,
            registers: [&self.state.banks[0], &self.state.banks[1]],
            fixed: Some(&fixed),
            streams: &streams,
            indices: elements.as_ref(),
            primitive,
            points,
            range,
            base_vertex: base,
            instances,
            textures: &samples,
            raster,
            viewport: Some(gpu::Viewport {
                x,
                y,
                width,
                height,
                near,
                far,
            }),
            scissor: (rs(174) != 0).then_some(self.state.scissor),
            stencil_reference: rs(57),
            blend_constant: (rs(27) != 0
                && [19, 20, 207, 208]
                    .into_iter()
                    .any(|k| matches!(rs(k), 14 | 15)))
            .then(|| rs(193)),
        };
        b.draw(&packet)?;
        if let Some(record) =
            key.and_then(|k| super::replay::Record::capture(k, &self.state, &packet))
        {
            self.state.replay.remember(record);
        }

        Ok(())
    }
    fn resolve_streams(
        &self,
        layout: &VertexLayout,
        vertices: Range<u32>,
        instances: u32,
        user: Option<(Input, u32)>,
    ) -> Result<Vec<gpu::Stream>> {
        let mut streams = Vec::new();
        let mut extents = [0u32; 16];
        for f in layout.attributes() {
            let slot = f.stream as usize;
            extents[slot] = extents[slot].max(u32::from(f.offset) + u32::from(f.format.bytes()))
        }
        for (slot, size) in extents.into_iter().enumerate().filter(|p| p.1 != 0) {
            let (data, offset, stride) = if let Some((bytes, stride)) = user.as_ref() {
                let stride = *stride;
                if slot != 0 || self.state.frequency[slot] != 1 {
                    return Err(Error::INVALID_CALL);
                }
                let end = extent(
                    vertices.start,
                    vertices.end - vertices.start,
                    stride,
                    size,
                    0,
                )?;
                (bytes.retain(end)?, 0, stride)
            } else {
                let s = self.state.streams[slot]
                    .as_ref()
                    .ok_or(Error::INVALID_CALL)?;
                (s.buffer.snapshot()?, s.offset, s.stride)
            };
            let f = self.state.frequency[slot];
            let divisor = f & 0x3fff_ffff;
            let per_instance = f >> 30 == 2;
            if per_instance && self.state.frequency[0] >> 30 != 1 {
                return Err(Error::INVALID_CALL);
            }
            let (first, n) = if per_instance {
                (0, instances.div_ceil(divisor))
            } else if f >> 30 == 0 && divisor > 1 {
                (
                    vertices.start / divisor,
                    vertices.end.div_ceil(divisor) - vertices.start / divisor,
                )
            } else {
                (vertices.start, vertices.end - vertices.start)
            };
            if extent(first, n, stride, size, offset)? > data.len() {
                return Err(Error::INVALID_CALL);
            }
            let (data, offset, stride) = if divisor > 1 && (per_instance || f >> 30 == 0) {
                // A native divider repeats each source record. Materialize only streams whose rate the GPU cannot express.
                let n = if per_instance {
                    instances
                } else {
                    vertices.end
                };
                let bytes = (n as usize)
                    .checked_mul(size as usize)
                    .ok_or(Error::OUT_OF_MEMORY)?;
                let mut packed = Vec::new();
                packed
                    .try_reserve_exact(bytes)
                    .map_err(|_| Error::OUT_OF_MEMORY)?;
                for i in 0..n {
                    let start = offset as usize + (i / divisor) as usize * stride as usize;
                    packed.extend_from_slice(&data[start..start + size as usize])
                }
                (Rc::from(packed), 0, size)
            } else {
                (data, offset, stride)
            };
            streams.push(gpu::Stream {
                slot: slot as u32,
                data,
                byte_offset: offset,
                stride,
                per_instance,
            })
        }
        Ok(streams)
    }
    fn draw_samples(
        &mut self,
        p: &PipelineShader,
        colors: &[Option<g::Image>],
    ) -> Result<Vec<gpu::Samples>> {
        let mut out = Vec::with_capacity(p.textures().len());
        for s in p.textures() {
            let i = usize::from(s.register)
                + if s.stage == ShaderStage::Vertex {
                    16
                } else {
                    0
                };
            let Some(texture) = self
                .state
                .textures
                .get(i)
                .ok_or(Error::INVALID_CALL)?
                .as_ref()
            else {
                out.push(super::sampler::unbound(
                    &mut self.programs.missing_texture,
                    s.dimension,
                )?);
                continue;
            };
            let sampler = self.sampler_for(i, texture, s.dimension)?;
            let (images, layers) = match texture {
                TextureBinding::Mono(m) => (vec![self.resolve_mono_texture(m, false)?], 1),
                TextureBinding::Color(t) => {
                    if t.levels.iter().flatten().any(|s| s.image.leased()) {
                        return Err(Error::INVALID_CALL);
                    }
                    let images = t
                        .levels
                        .iter()
                        .flatten()
                        .map(|s| self.state.palettes.resolve(&s.image))
                        .collect::<Result<Vec<_>>>()?;
                    (images, t.levels[0].len() as u32)
                }
            };
            if images.iter().any(|image| {
                colors.iter().flatten().any(|c| c.id() == image.id())
                    || self
                        .depth
                        .as_ref()
                        .is_some_and(|s| s.image.id() == image.id())
            }) {
                return Err(Error::INVALID_CALL);
            }
            out.push(sampler.bind(images, layers));
        }
        Ok(out)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[derive(Default)]
    struct Recording {
        calls: u32,
        bytes: Option<Rc<[u8]>>,
        indices: Vec<u32>,
        base: i32,
        shader: Option<Rc<PipelineShader>>,
    }
    impl gpu::Backend for Recording {
        fn draw(&mut self, d: &gpu::Draw) -> std::result::Result<(), g::RenderError> {
            self.calls += 1;
            self.bytes = Some(d.streams[0].data.clone());
            self.indices = d.indices.map_or_else(Vec::new, |e| {
                index_view(e, d.range.start, d.range.len() as u32)
                    .unwrap()
                    .chunks_exact(index_width(e.format))
                    .map(index_value)
                    .collect()
            });
            self.base = d.base_vertex;
            self.shader = Some(d.shader.clone());
            Ok(())
        }
    }
    #[test]
    fn an_unbound_declared_sampler_reads_opaque_black_in_each_dimension() {
        let mut d = Factory::new(Version::D3d9)
            .create_device(
                1,
                1,
                PresentationParameters::windowed(4, 4, g::PixelFormat::Argb8888),
            )
            .unwrap();
        d.set_fvf(0x10104).unwrap();
        d.set_sampler_state(0, 1, 4).unwrap();
        d.set_sampler_state(0, 4, 0xffff_ffff).unwrap();
        let mut previous = None;
        for (kind, layers) in [(2u32, 1), (3, 6), (4, 1)] {
            let words = [
                0xffff0200,
                0x0200001f,
                0x80000000,
                0xb00f0000,
                0x0200001f,
                0x80000000 | (kind << 27),
                0xa00f0800,
                0x03000042,
                0x800f0000,
                0xb0e40000,
                0xa0e40800,
                0x02000001,
                0x800f0800,
                0x80e40000,
                0xffff,
            ];
            let shader = d
                .create_shader(
                    ShaderStage::Pixel,
                    &words
                        .into_iter()
                        .flat_map(u32::to_le_bytes)
                        .collect::<Vec<_>>(),
                )
                .unwrap();
            d.set_shader(ShaderStage::Pixel, Some(&shader)).unwrap();
            assert_eq!(d.validate_device(), Ok(1));
            let pipeline = d.program(None, false, None).unwrap();
            let samples = d.draw_samples(&pipeline, &[]).unwrap();
            let s = &samples[0];
            assert_eq!(s.layers, layers);
            assert_eq!(s.sampler.address_u, g::AddressMode::Clamp);
            assert!(s.images.iter().all(|im| im.id() == s.images[0].id()));
            let image = &s.images[0];
            assert!(image.try_read(|b| b == [0, 0, 0, 255]).unwrap());
            if let Some(id) = previous {
                assert_eq!(image.id(), id);
            }
            previous = Some(image.id());
        }
    }
    #[test]
    fn switching_mixed_processing_rechecks_the_shader_model_pair_on_cached_draws() {
        let mut d = Factory::new(Version::D3d9)
            .create_device_on(
                1,
                1,
                DeviceCreation {
                    adapter: 0,
                    device_type: 1,
                    focus_window: 1,
                    behavior: 0x80,
                },
                PresentationParameters::windowed(8, 8, g::PixelFormat::Argb8888),
                None,
            )
            .unwrap();
        let bytecode = [
            0xfffe0300u32,
            0x0200001f,
            0x80000000,
            0x900f0000,
            0x0200001f,
            0x80000000,
            0xe00f0000,
            0x02000001,
            0xe00f0000,
            0x90e40000,
            0xffff,
        ]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect::<Vec<_>>();
        let vs = d.create_shader(ShaderStage::Vertex, &bytecode).unwrap();
        d.set_fvf(2).unwrap();
        d.set_shader(ShaderStage::Vertex, Some(&vs)).unwrap();
        let vb = d
            .create_vertex_buffer(36, Usage(0), 0, Pool::Default)
            .unwrap();
        d.set_stream(0, Some(&vb), 0, 12).unwrap();
        d.begin_scene().unwrap();
        let mut backend = Recording::default();
        d.set_software_vertex_processing(true).unwrap();
        d.draw_primitive(&mut backend, Primitive::Triangles, 0, 1)
            .unwrap();
        d.set_software_vertex_processing(false).unwrap();
        assert_eq!(
            d.draw_primitive(&mut backend, Primitive::Triangles, 0, 1),
            Err(Error::INVALID_CALL)
        );
        assert_eq!(backend.calls, 1);
    }
    #[test]
    fn cached_patches_materialize_multistream_tangents_without_changing_the_declaration() {
        use super::super::patch::{Basis, RectPatchInfo, TriPatchInfo};
        let mut d = Factory::new(Version::D3d9)
            .create_device(
                1,
                1,
                PresentationParameters::windowed(8, 8, g::PixelFormat::Argb8888),
            )
            .unwrap();
        let decl = d
            .create_vertex_declaration(&[
                0, 0, 0, 0, 2, 0, 0, 0, // position
                0, 0, 0, 0, 2, 1, 5, 1, // u tangent from position
                0, 0, 0, 0, 2, 2, 5, 2, // v tangent
                0, 0, 0, 0, 2, 3, 3, 0, // normal
                1, 0, 0, 0, 4, 0, 10, 0, // diffuse from second stream
                0, 0, 0, 0, 17, 4, 5, 0, // parameter coordinates
                255, 0, 0, 0, 17, 0, 0, 0,
            ])
            .unwrap();
        d.set_vertex_declaration(Some(&decl)).unwrap();
        let positions = d
            .create_buffer(BufferKind::Vertex, 48, Usage(0), Pool::Managed)
            .unwrap();
        let mut lock = positions.lock(0, 0, LockFlags(0)).unwrap();
        for (dst, value) in lock
            .bytes_mut()
            .unwrap()
            .chunks_exact_mut(4)
            .zip([0f32, 0., 0., 2., 0., 0., 0., 3., 0., 2., 3., 0.])
        {
            dst.copy_from_slice(&value.to_le_bytes());
        }
        lock.unlock().unwrap();
        let colors = d
            .create_buffer(BufferKind::Vertex, 16, Usage(0), Pool::Managed)
            .unwrap();
        let mut lock = colors.lock(0, 0, LockFlags(0)).unwrap();
        lock.bytes_mut().unwrap().fill(255);
        lock.unlock().unwrap();
        d.set_stream(0, Some(&positions), 0, 12).unwrap();
        d.set_stream(1, Some(&colors), 0, 4).unwrap();
        d.begin_scene().unwrap();
        let info = RectPatchInfo {
            start: [0, 0],
            width: 2,
            height: 2,
            stride: 2,
            basis: Basis::Bezier,
            degree: 1,
        };
        let mut rec = Recording::default();
        d.draw_rect_patch(&mut rec, 3, Some([2.; 4]), Some(info))
            .unwrap();
        let bytes = rec.bytes.clone().unwrap();
        let middle = &bytes[4 * 60..5 * 60];
        let floats = |start: usize, end: usize| {
            middle[start..end]
                .chunks_exact(4)
                .map(|v| f32::from_le_bytes(v.try_into().unwrap()))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            floats(0, 48),
            [1., 1.5, 0., 2., 0., 0., 0., 3., 0., 0., 0., 6.]
        );
        assert_eq!(&middle[48..52], &[255; 4]);
        assert_eq!(floats(52, 60), [0.5, 0.5]);
        assert_eq!(d.vertex_declaration().unwrap().id(), decl.id());
        assert_eq!(d.stream(1).unwrap().unwrap().buffer.id(), colors.id());
        assert_eq!(
            d.draw_tri_patch(
                &mut rec,
                0,
                Some([2.; 3]),
                Some(TriPatchInfo {
                    start: 0,
                    vertices: 3,
                    basis: Basis::Bezier,
                    degree: 1
                })
            ),
            Err(Error::INVALID_CALL)
        );
        d.set_stream(0, None, 0, 0).unwrap();
        d.set_stream(1, None, 0, 0).unwrap();
        d.draw_rect_patch(&mut rec, 3, None, None).unwrap();
        assert!(Rc::ptr_eq(&bytes, rec.bytes.as_ref().unwrap()));
        d.draw_rect_patch(&mut rec, 3, Some([1.; 4]), None).unwrap();
        assert_eq!(rec.bytes.unwrap().len(), 4 * 60);
    }

    #[test]
    fn indexed_fan_preserves_snapshot_and_invalid_up_preserves_both_bindings() {
        let mut d = Factory::new(Version::D3d9)
            .create_device(
                1,
                1,
                PresentationParameters::windowed(8, 8, g::PixelFormat::Argb8888),
            )
            .unwrap();
        d.set_fvf(0x44).unwrap();
        let v = d
            .create_buffer(BufferKind::Vertex, 80, Usage(Usage::DYNAMIC), Pool::Default)
            .unwrap();
        d.set_stream(0, Some(&v), 0, 20).unwrap();
        let idx = d
            .create_buffer(BufferKind::Index16, 8, Usage(0), Pool::Managed)
            .unwrap();
        let mut l = idx.lock(0, 8, LockFlags(0)).unwrap();
        l.bytes_mut()
            .unwrap()
            .copy_from_slice(&[1, 0, 2, 0, 4, 0, 3, 0]);
        l.unlock().unwrap();
        d.set_indices(Some(&idx), 0).unwrap();
        d.begin_scene().unwrap();
        let mut rec = Recording::default();
        let range = IndexedRange {
            base_vertex: -1,
            min_vertex: 1,
            vertex_count: 4,
            start_index: 0,
        };
        d.draw_indexed_primitive(&mut rec, Primitive::TriangleFan, range, 2)
            .unwrap();
        assert_eq!(rec.indices, [1, 2, 4, 1, 4, 3]);
        assert_eq!(rec.base, -1);
        let old = rec.bytes.clone().unwrap();
        let p = rec.shader.clone().unwrap();
        let mut lock = v.lock(0, 0, LockFlags(LockFlags::DISCARD)).unwrap();
        lock.bytes_mut().unwrap()[0] = 12;
        lock.unlock().unwrap();
        assert_eq!(old[0], 0);
        d.draw_indexed_primitive(&mut rec, Primitive::TriangleFan, range, 2)
            .unwrap();
        assert!(Rc::ptr_eq(&p, rec.shader.as_ref().unwrap()));
        assert_eq!(rec.bytes.as_ref().unwrap()[0], 12);
        let result = d.draw_indexed_primitive_up(
            &mut rec,
            Primitive::Triangles,
            1,
            0,
            3,
            &[0, 0, 3, 0, 1, 0],
            gpu::IndexWidth::U16,
            &[0; 60],
            20,
        );
        assert_eq!(result, Err(Error::INVALID_CALL));
        assert_eq!(rec.calls, 2);
        assert_eq!(d.indices().unwrap().0.id(), idx.id());
        assert_eq!(d.stream(0).unwrap().unwrap().buffer.id(), v.id());
        d.draw_indexed_primitive_up(
            &mut rec,
            Primitive::Triangles,
            1,
            0,
            3,
            &[0, 0, 2, 0, 1, 0],
            gpu::IndexWidth::U16,
            &[0; 60],
            20,
        )
        .unwrap();
        assert!(d.indices().is_none() && d.stream(0).unwrap().is_none());
        assert_eq!(rec.calls, 3)
    }
}
