use super::*;
use d2::{
    Matrix,
    geometry::{Combine, FillMode, Geometry, GeometrySink, Relation, SegmentFlags},
};

pub(in super::super) enum Shape {
    Rect([f32; 4]),
    Rounded([f32; 6]),
    Ellipse([f32; 4]),
    Path,
    Group(Vec<Rc<Canvas>>),
    Transform(Rc<Canvas>, Matrix),
}
impl Shape {
    pub(super) fn interface(&self) -> I {
        match self {
            Self::Rect(_) => I::D2dRectangleGeometry,
            Self::Rounded(_) => I::D2dRoundedRectangleGeometry,
            Self::Ellipse(_) => I::D2dEllipseGeometry,
            Self::Path => I::D2dPathGeometry1,
            Self::Group(_) => I::D2dGeometryGroup,
            Self::Transform(..) => I::D2dTransformedGeometry,
        }
    }
}
pub(super) fn fill_mode(code: u32) -> Result<FillMode> {
    match code {
        0 => Ok(FillMode::Alternate),
        1 => Ok(FillMode::Winding),
        _ => Err(Error::INVALID_ARGUMENT),
    }
}
fn transformed(host: &impl Host, g: &Geometry, address: u64) -> Result<Geometry> {
    if address == 0 {
        return Ok(g.clone());
    }
    Ok(g.factory()
        .create_transformed_geometry(g, Matrix(floats(host, address)?))?)
}
fn stream(g: &Geometry, sink: &mut GeometrySink) -> Result<()> {
    sink.set_fill_mode(g.fill_mode()?);
    for fig in g.figures()? {
        sink.begin_figure(fig.start, fig.filled);
        for &(flags, segment) in fig.segments.iter() {
            sink.set_segment_flags(flags);
            sink.add(segment);
        }
        sink.end_figure(fig.closed);
    }
    Ok(())
}
pub(super) fn tessellation_call(
    host: &impl Host,
    state: &RefCell<d2::geometry::TessellationSink>,
    slot: u32,
    a: Arguments<'_>,
) -> Result<u64> {
    let mut sink = state.try_borrow_mut().map_err(|_| Error::INVALID_CALL)?;
    match slot {
        3 => {
            let count = a.u32(1) as usize;
            if count == 0 {
                return Ok(0);
            }
            let bytes = memory::read_vec(
                host,
                a[0],
                count.checked_mul(24).ok_or(Error::INVALID_ARGUMENT)?,
            )?;
            sink.extend(bytes.chunks_exact(24).map(|data| {
                std::array::from_fn(|i| {
                    [memory::at_u32(data, i * 8), memory::at_u32(data, i * 8 + 4)]
                        .map(f32::from_bits)
                })
            }));
        }
        4 => {
            sink.close()?;
        }
        _ => return Err(NOT_IMPLEMENTED),
    }
    Ok(0)
}

pub(super) fn sink_call(
    host: &impl Host,
    state: &RefCell<GeometrySink>,
    slot: u32,
    a: Arguments<'_>,
) -> Result<u64> {
    let mut sink = state.try_borrow_mut().map_err(|_| Error::INVALID_CALL)?;
    match slot {
        3 => sink.set_fill_mode(fill_mode(a.u32(0))?),
        4 => sink.set_segment_flags(SegmentFlags {
            unstroked: a.u32(0) & 1 != 0,
            round_join: a.u32(0) & 2 != 0,
        }),
        5 => sink.begin_figure(point(a[0]), a.u32(1) == 0),
        6 | 7 | 11 | 12 | 13 => {
            let stride = match slot {
                6 => 8,
                7 | 11 => 24,
                _ => 16,
            };
            let count = if matches!(slot, 11 | 12) {
                1
            } else {
                a.u32(1) as usize
            };
            if count == 0 {
                return Ok(0);
            }
            let bytes = memory::read_vec(
                host,
                a[0],
                count.checked_mul(stride).ok_or(Error::INVALID_ARGUMENT)?,
            )?;
            for chunk in bytes.chunks_exact(stride) {
                let p = |i: usize| {
                    [memory::at_u32(chunk, i), memory::at_u32(chunk, i + 4)].map(f32::from_bits)
                };
                match stride {
                    8 => sink.add_line(p(0)),
                    16 => sink.add_quadratic(p(0), p(8)),
                    _ => sink.add_cubic(p(0), p(8), p(16)),
                }
            }
        }
        8 => sink.end_figure(a.u32(0) != 0),
        9 => sink.close()?,
        10 => sink.add_line(point(a[0])),
        14 => {
            let [x, y, rx, ry, angle, sweep, size] = words(host, a[0])?;
            sink.add_arc(
                [x, y].map(f32::from_bits),
                [rx, ry].map(f32::from_bits),
                f32::from_bits(angle),
                sweep != 0,
                size != 0,
            )
        }
        _ => return Err(NOT_IMPLEMENTED),
    }
    Ok(0)
}

impl Process {
    pub(super) fn geometry(&self, host: &impl Host, address: u64) -> Result<Geometry> {
        let value = self.canvas_value(host, address, I::D2dGeometry)?;
        let Canvas::Geometry { geometry, .. } = value.as_ref() else {
            return Err(Error::INVALID_ARGUMENT);
        };
        Ok(geometry.clone())
    }
    pub(super) fn create_shape(
        &mut self,
        host: &mut impl Host,
        factory: &Rc<Canvas>,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        let Canvas::Drawing(f, _) = factory.as_ref() else {
            unreachable!()
        };
        let (geometry, shape, out) = match slot {
            5 => {
                let r = floats(host, a[0])?;
                (f.create_rectangle_geometry(r)?, Shape::Rect(r), a[1])
            }
            6 => {
                let fields @ [l, t, r, b, x, y] = floats(host, a[0])?;
                (
                    f.create_rounded_rectangle_geometry([l, t, r, b], [x, y])?,
                    Shape::Rounded(fields),
                    a[1],
                )
            }
            7 => {
                let fields @ [x, y, rx, ry] = floats(host, a[0])?;
                (
                    f.create_ellipse_geometry([x, y], [rx, ry])?,
                    Shape::Ellipse(fields),
                    a[1],
                )
            }
            8 => {
                let fill = fill_mode(a.u32(0))?;
                let n = a.u32(2) as usize;
                let stride = memory::pointer_bytes(host);
                let mut sources = Vec::new();
                let mut geometries = Vec::new();
                if n != 0 {
                    let pointers = memory::read_vec(
                        host,
                        a[1],
                        n.checked_mul(stride).ok_or(Error::INVALID_ARGUMENT)?,
                    )?;
                    sources
                        .try_reserve_exact(n)
                        .map_err(|_| Error::OUT_OF_MEMORY)?;
                    geometries
                        .try_reserve_exact(n)
                        .map_err(|_| Error::OUT_OF_MEMORY)?;
                    for entry in pointers.chunks_exact(stride) {
                        let source = self.canvas_value(
                            host,
                            memory::at_pointer(host, entry, 0),
                            I::D2dGeometry,
                        )?;
                        let Canvas::Geometry { geometry, .. } = source.as_ref() else {
                            return Err(Error::INVALID_ARGUMENT);
                        };
                        geometries.push(geometry.clone());
                        sources.push(source);
                    }
                }
                (
                    f.create_geometry_group(fill, &geometries)?,
                    Shape::Group(sources),
                    a[3],
                )
            }
            9 => {
                let source = self.canvas_value(host, a[0], I::D2dGeometry)?;
                let Canvas::Geometry { geometry, .. } = source.as_ref() else {
                    return Err(Error::INVALID_ARGUMENT);
                };
                let m = Matrix(floats(host, a[1])?);
                (
                    f.create_transformed_geometry(geometry, m)?,
                    Shape::Transform(source, m),
                    a[2],
                )
            }
            10 | 19 => (f.create_path_geometry(), Shape::Path, a[0]),
            _ => return Err(NOT_IMPLEMENTED),
        };
        self.canvas_output(
            host,
            out,
            Canvas::Geometry {
                factory: factory.clone(),
                geometry,
                shape,
            },
        )
    }

    pub(super) fn geometry_call(
        &mut self,
        host: &mut impl Host,
        value: &Canvas,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        let Canvas::Geometry {
            factory,
            geometry: g,
            shape,
        } = value
        else {
            unreachable!()
        };
        let f = |i| f32::from_bits(a.u32(i));
        let send = |sink: u64, geometry: &Geometry| -> Result<u64> {
            let out = self.canvas_value(host, sink, I::D2dSimplifiedGeometrySink)?;
            let Canvas::Sink(s, _) = out.as_ref() else {
                return Err(Error::INVALID_ARGUMENT);
            };
            stream(geometry, &mut s.borrow_mut())?;
            Ok(0)
        };
        match slot {
            3 => self.canvas_reference(host, a[0], factory),
            4 => {
                let b = transformed(host, g, a[0])?.bounds(0.25)?;
                memory::bytes(host, a[1], b.map(f32::to_le_bytes).as_flattened())
            }
            5 | 6 | 16 => {
                let i = usize::from(slot == 6);
                let style = self.stroke_style(host, a[i + 1])?;
                let world = if a[i + 2] == 0 {
                    Matrix::IDENTITY
                } else {
                    Matrix(floats(host, a[i + 2])?)
                };
                let tolerance = f(i + 3);
                let shape = g.widen_transformed(f(i), style.as_ref(), world, tolerance)?;
                if slot == 16 {
                    return send(a[4], &shape.simplify(tolerance)?);
                }
                if slot == 5 {
                    let bounds = shape.bounds(tolerance)?;
                    return memory::bytes(host, a[4], bounds.map(f32::to_le_bytes).as_flattened());
                }
                let hit = shape.fill_contains(point(a[0]), tolerance)?;
                memory::bytes(host, a[5], &u32::from(hit).to_le_bytes())
            }
            7 => {
                let hit = transformed(host, g, a[1])?.fill_contains(point(a[0]), f(2))?;
                memory::bytes(host, a[3], &u32::from(hit).to_le_bytes())
            }
            8 => {
                let other = transformed(host, &self.geometry(host, a[0])?, a[1])?;
                let relation = match g.compare(&other, f(2))? {
                    Relation::Disjoint => 1u32,
                    Relation::IsContained => 2,
                    Relation::Contains => 3,
                    Relation::Overlap => 4,
                };
                memory::bytes(host, a[3], &relation.to_le_bytes())
            }
            9 => send(a[3], &transformed(host, g, a[1])?.simplify(f(2))?),
            10 => {
                let target = self.canvas_value(host, a[2], I::D2dTessellationSink)?;
                let Canvas::Tessellation(sink, _) = target.as_ref() else {
                    return Err(NO_INTERFACE);
                };
                let mesh = transformed(host, g, a[0])?.tessellate(f(1), None)?;
                sink.try_borrow_mut()
                    .map_err(|_| Error::INVALID_CALL)?
                    .extend(mesh.triangles());
                Ok(0)
            }
            11 => {
                let other = transformed(host, &self.geometry(host, a[0])?, a[2])?;
                let op = match a.u32(1) {
                    0 => Combine::Union,
                    1 => Combine::Intersect,
                    2 => Combine::Xor,
                    3 => Combine::Exclude,
                    _ => return Err(Error::INVALID_ARGUMENT),
                };
                send(a[4], &g.combine(&other, op, f(3))?)
            }
            12 => send(a[2], &transformed(host, g, a[0])?.outline(f(1))?),
            13 | 14 => {
                let shape = transformed(host, g, a[0])?;
                let metric = if slot == 13 {
                    shape.area(f(1))?
                } else {
                    shape.length(f(1))?
                };
                memory::bytes(host, a[2], &metric.to_le_bytes())
            }
            15 => {
                let (point, tangent) = transformed(host, g, a[1])?.point_at_length(f(0), f(2))?;
                let [p, t] = [point, tangent].map(|v| v.map(f32::to_le_bytes));
                let writes = [
                    Write {
                        address: a[3],
                        value: Value::Bytes(p.as_flattened()),
                    },
                    Write {
                        address: a[4],
                        value: Value::Bytes(t.as_flattened()),
                    },
                ];
                let first = usize::from(a[3] == 0);
                let last = 1 + usize::from(a[4] != 0);
                host.publish(&writes[first..last])?;
                Ok(0)
            }
            17 => match shape {
                Shape::Path => {
                    memory::validate_output(host, a[0], memory::pointer_bytes(host))?;
                    self.canvas_output(
                        host,
                        a[0],
                        Canvas::Sink(RefCell::new(g.open()?), factory.clone()),
                    )
                }
                Shape::Group(_) => Ok(g.fill_mode()? as u64),
                Shape::Transform(source, _) => self.canvas_reference(host, a[0], source),
                Shape::Rect(v) | Shape::Ellipse(v) => {
                    memory::bytes(host, a[0], v.map(f32::to_le_bytes).as_flattened())
                }
                Shape::Rounded(v) => {
                    memory::bytes(host, a[0], v.map(f32::to_le_bytes).as_flattened())
                }
            },
            18 => match shape {
                Shape::Path => send(a[0], g),
                Shape::Group(sources) => Ok(sources.len() as u64),
                Shape::Transform(_, m) => {
                    memory::bytes(host, a[0], m.0.map(f32::to_le_bytes).as_flattened())
                }
                _ => Err(NOT_IMPLEMENTED),
            },
            19 if let Shape::Group(sources) = shape => {
                let count = sources.len().min(a.u32(1) as usize);
                if count == 0 {
                    return Ok(0);
                }
                let stride = memory::pointer_bytes(host);
                memory::validate_output(host, a[0], count * stride)?;
                self.output_array(
                    host,
                    sources[..count].iter().enumerate().map(|(i, source)| {
                        (
                            a[0] + (i * stride) as u64,
                            Some(Object::Canvas(source.clone())),
                            I::D2dGeometry,
                        )
                    }),
                )
            }
            21 => {
                let point = transformed(host, g, a[2])?.point_and_segment_at_length(
                    f(0),
                    a.u32(1),
                    f(3),
                )?;
                let description = [
                    point.point[0].to_bits(),
                    point.point[1].to_bits(),
                    point.unit_tangent[0].to_bits(),
                    point.unit_tangent[1].to_bits(),
                    point.end_segment,
                    point.end_figure,
                    point.length_to_end_segment.to_bits(),
                ];
                memory::bytes(host, a[4], description.map(u32::to_le_bytes).as_flattened())
            }
            19 | 20 => {
                let n = if slot == 19 {
                    g.segment_count()?
                } else {
                    g.figures()?.len()
                };
                memory::bytes(host, a[0], &(n as u32).to_le_bytes())
            }
            _ => Err(NOT_IMPLEMENTED),
        }
    }
}
