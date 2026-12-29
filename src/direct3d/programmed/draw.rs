use super::{
    state::{Member, Value},
    *,
};
use crate::{
    graphics::{self as g, programmable as gpu},
    shaders::{PipelineShader, ShaderStage, VertexLayout},
};
use std::{collections::HashMap, rc::Rc};
mod geometry;
pub(super) use geometry::{Fans, UpScratch};
use geometry::{index_value, index_view, index_width};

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
    Owned(gpu::BufferData),
}
impl Input<'_> {
    fn retain(&self, end: usize, scratch: &UpScratch, limit: u64) -> Result<gpu::BufferData> {
        if end as u64 > limit {
            return Err(Error::OUT_OF_VIDEO_MEMORY);
        }
        match self {
            Self::Borrowed(b) => scratch
                .capture(b.get(..end).ok_or(Error::INVALID_CALL)?)
                .map(gpu::BufferData::Host),
            Self::Owned(b) if b.size() as usize >= end => Ok(b.clone()),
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
        vertices: gpu::BufferData,
        stride: u32,
        indices: Rc<[u8]>,
    ) -> Result<()> {
        if stride == 0
            || !vertices.size().is_multiple_of(stride)
            || !indices.len().is_multiple_of(12)
        {
            return Err(Error::INVALID_CALL);
        }
        let count = u32::try_from(indices.len() / 12).map_err(|_| Error::INVALID_CALL)?;
        let vertex_count = vertices.size() / stride;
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
                    Input::Owned(gpu::BufferData::Host(indices)),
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
        let ignore_shader_depth = self.depth.is_none() && ps.is_some_and(|s| s.writes_depth());
        let flat_colors = self.state.scalar(Member::Render(9)) == 1;
        let key = [
            points.map_or(0, |sprite| 1 + u64::from(sprite))
                | (u64::from(flat_colors) << 2)
                | (u64::from(depth_bias) << 3)
                | (u64::from(ignore_shader_depth) << 4),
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
                    ignore_shader_depth,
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
        if !self.rendering_active()? {
            return Ok(());
        }
        if !self.scene || self.recording.is_some() {
            return Err(Error::INVALID_CALL);
        }
        self.check_draw_interop()?;
        if let Some((record, range)) = self.state.replay.find(kind, count, &source) {
            return record.submit(&self.state, range, b);
        }
        self.resolve_draw(b, kind, count, source)
    }
    fn resolve_draw(
        &mut self,
        b: &mut impl gpu::Backend,
        kind: Primitive,
        count: u32,
        source: Geometry,
    ) -> Result<()> {
        let key = super::replay::BoundDraw::new(&self.state, kind, count, &source);
        let transient = matches!(
            &source,
            Geometry::User {
                vertices: Input::Borrowed(_),
                ..
            }
        );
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
                self.check_processing_buffer(buffer)?;
                let format = match buffer.kind() {
                    BufferKind::Index16 => gpu::IndexWidth::U16,
                    BufferKind::Index32 => gpu::IndexWidth::U32,
                    _ => return Err(Error::INVALID_CALL),
                };
                (
                    first,
                    Some(i),
                    Some(gpu::Elements {
                        data: buffer.geometry()?,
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
                        data: bytes.retain(
                            size,
                            &self.up_indices,
                            self.factory.limits().buffer_bytes,
                        )?,
                        format,
                        byte_offset: 0,
                    });
                    info = Some(i);
                }
                (0, info, el, Some((vertices, stride)))
            }
        };
        let mut range = first..first.checked_add(n).ok_or(Error::INVALID_CALL)?;
        let (vertices, mut base) = if let (Some(i), Some(e)) = (info, elements.as_ref()) {
            if kind == Primitive::Points {
                return Err(Error::INVALID_CALL);
            }
            let end = i
                .min_vertex
                .checked_add(i.vertex_count)
                .ok_or(Error::INVALID_CALL)?;
            let limits = i.min_vertex..end;
            if u64::from(range.end) * index_width(e.format) as u64 > u64::from(e.data.size())
                || n != 0 && limits.is_empty()
                || e.data.host().is_some()
                    && index_view(e, first, n)?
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
        let streams = self.resolve_streams(b, &decl.inner, vertices, instances, user)?;
        if let Some(e) = &elements
            && let gpu::BufferData::Device(memory) = &e.data
            && n != 0
        {
            let i = info.ok_or(Error::INVALID_CALL)?;
            let fan = kind == Primitive::TriangleFan;
            let output = b.gather(
                memory,
                gpu::Gather::Indices {
                    first,
                    count: n,
                    format: e.format,
                    valid: i.min_vertex..i.min_vertex + i.vertex_count,
                    base,
                    fan,
                },
            )?;
            elements = Some(gpu::Elements {
                data: gpu::BufferData::Device(output),
                byte_offset: 0,
                format: gpu::IndexWidth::U32,
            });
            range = 0..if fan {
                count.checked_mul(3).ok_or(Error::INVALID_CALL)?
            } else {
                n
            };
            base = 0;
        } else if kind == Primitive::TriangleFan && n != 0 {
            elements = Some(self.fans.expand(
                first,
                n,
                elements.as_ref(),
                self.factory.limits().buffer_bytes,
            )?);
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
        let mut raster = if let Some(r) = &self.state.resolved.raster {
            r.clone()
        } else {
            let r = self.draw_raster()?;
            self.state.resolved.raster = Some(r.clone());
            r
        };
        if self.depth.is_none() {
            raster.depth_test = g::Compare::Always;
            raster.depth_write = false;
            raster.depth_bias = 0;
        }
        let rs = |k| self.state.scalar(Member::Render(k));
        if colors[0]
            .as_ref()
            .is_some_and(|image| image.sample_count() != 1)
        {
            if rs(161) == 0 {
                return Err(Error::NOT_AVAILABLE);
            }
            raster.sample_mask = rs(162) & 0xf;
        }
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
        if transient {
            b.draw_transient(&packet)?;
        } else {
            b.draw(&packet)?;
        }
        if let Some(record) =
            key.and_then(|k| super::replay::Record::capture(k, &self.state, &packet))
        {
            self.state.replay.remember(record);
        }

        Ok(())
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
            let conflicts = |image: &g::Image| {
                colors.iter().flatten().any(|c| c.id() == image.id())
                    || self
                        .depth
                        .as_ref()
                        .is_some_and(|d| d.image.id() == image.id())
            };
            let (images, layers) = match texture {
                TextureBinding::Mono(m) => {
                    let image = self.resolve_mono_texture(m, false)?;
                    if conflicts(&image) {
                        return Err(Error::INVALID_CALL);
                    }
                    (vec![image], 1)
                }
                TextureBinding::Color(t) => {
                    if t.levels
                        .iter()
                        .flatten()
                        .any(|s| s.image.leased() || conflicts(&s.image))
                    {
                        return Err(Error::INVALID_CALL);
                    }
                    let levels = t.sampled_levels(sampler.mips, sampler.maximum_mip);
                    let images = levels
                        .iter()
                        .flatten()
                        .map(|s| self.state.palettes.resolve(&s.image))
                        .collect::<Result<Vec<_>>>()?;
                    (images, levels[0].len() as u32)
                }
            };
            out.push(sampler.bind(images, layers));
        }
        Ok(out)
    }
}
#[cfg(test)]
mod tests;
