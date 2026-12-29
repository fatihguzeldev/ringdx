use super::*;
use d2::ColorProfileSource;
use d2::effects::{Effect, Input, Kind, Value as Property};

impl Process {
    pub(super) fn effect_registry(
        &mut self,
        host: &mut impl Host,
        factory: &Rc<Canvas>,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        if slot == 26 {
            let kind = match Kind::from_clsid(memory::read(host, a[0])?) {
                Ok(kind) => kind,
                Err(error) => {
                    self.output_optional(host, a[1], None, I::D2dProperties)?;
                    return Err(error.into());
                }
            };
            return self.canvas_output(
                host,
                a[1],
                Canvas::Properties {
                    factory: factory.clone(),
                    properties: kind.metadata(),
                },
            );
        }
        let total = Kind::REGISTERED.len() as u32;
        let count = if a[0] == 0 { 0 } else { a.u32(1).min(total) };
        let data = Kind::REGISTERED[..count as usize]
            .iter()
            .map(|&(_, id)| id.to_be_bytes())
            .collect::<Vec<_>>();
        let (returned, registered) = (count.to_le_bytes(), total.to_le_bytes());
        let optional = |address: u64| usize::from(address != 0) * 4;
        analysis::publish(
            host,
            [
                (a[0], data.as_flattened()),
                (a[2], &returned[..optional(a[2])]),
                (a[3], &registered[..optional(a[3])]),
            ],
        )
    }
    pub(super) fn color_context(
        &self,
        host: &impl Host,
        pointer: u64,
    ) -> Result<Option<d2::ColorContext>> {
        if pointer == 0 {
            return Ok(None);
        }
        let value = self.canvas_value(host, pointer, I::D2dColorContext)?;
        let Canvas::Color { context, .. } = value.as_ref() else {
            return Err(Error::INVALID_ARGUMENT);
        };
        Ok(Some(context.clone()))
    }
    pub(super) fn color_output(
        &mut self,
        host: &mut impl Host,
        address: u64,
        factory: &Rc<Canvas>,
        value: Option<d2::ColorContext>,
    ) -> Result<u64> {
        self.output_optional(
            host,
            address,
            value.map(|context| {
                Object::Canvas(Rc::new(Canvas::Color {
                    factory: factory.clone(),
                    context,
                }))
            }),
            I::D2dColorContext,
        )
    }
    pub(super) fn effect_input(&self, host: &impl Host, address: u64) -> Result<Input> {
        let value = self.canvas_value(host, address, I::D2dImage)?;
        Ok(match value.as_ref() {
            Canvas::Output { effect, .. } => Input::Effect(effect.clone()),
            bitmap => Input::Bitmap(bitmap.drawable_bitmap()?.clone()),
        })
    }
    fn effect(&self, host: &impl Host, address: u64) -> Result<Effect> {
        let value = self.canvas_value(host, address, I::D2dEffect)?;
        let Canvas::Effect { effect, .. } = value.as_ref() else {
            return Err(Error::INVALID_ARGUMENT);
        };
        Ok(effect.clone())
    }
    pub(super) fn effect_call(
        &mut self,
        host: &mut impl Host,
        value: &Rc<Canvas>,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        match value.as_ref() {
            Canvas::Output { factory, .. } | Canvas::Color { factory, .. } if slot == 3 => {
                self.canvas_reference(host, a[0], factory)
            }
            Canvas::Color { context, .. } => match slot {
                4 => Ok(context.color_space() as u64),
                5 => Ok(context.profile().len() as u64),
                6 if a[1] >= context.profile().len() as u64 => {
                    memory::bytes(host, a[0], context.profile())
                }
                7 => Ok(match context.source() {
                    ColorProfileSource::Icc => 0,
                    ColorProfileSource::Simple(_) => 1,
                    ColorProfileSource::Dxgi(_) => 2,
                }),
                8 => Ok(match context.source() {
                    ColorProfileSource::Dxgi(code) => code,
                    _ => u32::MAX,
                }
                .into()),
                9 => {
                    let ColorProfileSource::Simple(desc) = context.source() else {
                        return Err(d2::Error::UNSUPPORTED.into());
                    };
                    let mut bytes = [0u8; 36];
                    let points = [desc.red, desc.green, desc.blue, desc.white_xz]
                        .map(|p| p.map(f32::to_le_bytes));
                    bytes[..32].copy_from_slice(points.as_flattened().as_flattened());
                    bytes[32..].copy_from_slice(&(desc.gamma as u32).to_le_bytes());
                    memory::bytes(host, a[0], &bytes)
                }
                _ => Err(Error::INVALID_ARGUMENT),
            },
            Canvas::Properties {
                factory,
                properties,
            } => self.property_call(host, properties, factory, slot, a),
            Canvas::Effect { effect, factory } => match slot {
                3..=13 => self.property_call(host, effect, factory, slot, a),
                14 => {
                    let input = (a[1] != 0)
                        .then(|| self.effect_input(host, a[1]))
                        .transpose()?;
                    effect.set_input(a.u32(0), input.as_ref())?;
                    Ok(0)
                }
                15 => {
                    effect.set_input_count(a.u32(0))?;
                    Ok(0)
                }
                16 => {
                    let value = effect.input(a.u32(0)).map(|image| {
                        Object::Canvas(Rc::new(match image {
                            Input::Bitmap(bitmap) => Canvas::Bitmap {
                                factory: factory.clone(),
                                bitmap,
                            },
                            Input::Effect(effect) => Canvas::Output {
                                factory: factory.clone(),
                                effect,
                            },
                        }))
                    });
                    self.output_optional(host, a[1], value, I::D2dImage)
                }
                17 => Ok(effect.input_count().into()),
                18 => self.canvas_output(
                    host,
                    a[0],
                    Canvas::Output {
                        factory: factory.clone(),
                        effect: effect.clone(),
                    },
                ),
                _ => Err(NOT_IMPLEMENTED),
            },
            _ => Err(NOT_IMPLEMENTED),
        }
    }

    fn property_call(
        &mut self,
        host: &mut impl Host,
        effect: &dyn d2::effects::Properties,
        factory: &Rc<Canvas>,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        if !(8..=12).contains(&slot) {
            return match slot {
                3 => Ok(effect.property_count().into()),
                4 => fonts::string(host, a[1], a.u32(2), &effect.property_name(a.u32(0))?),
                5 => Ok(effect
                    .property_name(a.u32(0))
                    .map_or(0, |s| s.encode_utf16().count() as u64)),
                6 => Ok(effect
                    .value(a.u32(0))
                    .map_or(0, |v| v.property_type() as u64)),
                7 => Ok(effect
                    .property_index(&fonts::name(host, a[0])?)
                    .unwrap_or(u32::MAX)
                    .into()),
                13 => {
                    let metadata = effect.subproperties(a.u32(0))?;
                    self.output_optional(
                        host,
                        a[1],
                        metadata.map(|properties| {
                            Object::Canvas(Rc::new(Canvas::Properties {
                                factory: factory.clone(),
                                properties,
                            }))
                        }),
                        I::D2dProperties,
                    )
                }
                _ => Err(NOT_IMPLEMENTED),
            };
        }
        let index = if matches!(slot, 8 | 10) {
            effect
                .property_index(&fonts::name(host, a[0])?)
                .ok_or(d2::Error::INVALID_PROPERTY)?
        } else {
            a.u32(0)
        };
        let value = effect.value(index)?;
        let size = match &value {
            Property::LookupTable3D(_) | Property::ColorContext(_) => memory::pointer_bytes(host),
            Property::Text(text) => (text.encode_utf16().count() + 1) * 2,
            Property::Clsid(_) => 16,
            Property::Vector(_) => 8,
            Property::Color(_) => 16,
            Property::Matrix(_) => 24,
            Property::ColorMatrix(_) => 80,
            Property::Blob(b) => b.len() * 4,
            _ => 4,
        };
        if slot == 12 {
            return Ok(size as u64);
        }
        let set = slot <= 9;
        let len = a.u32(3) as usize;
        if a[1] != 0 && a.u32(1) != value.property_type()
            || !(set && matches!(value, Property::Blob(_))) && len != size
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let address = a[2];
        if set {
            let word = || memory::read(host, address).map(u32::from_le_bytes);
            let value = match value {
                Property::Text(_) | Property::Clsid(_) | Property::Array(_) => {
                    return Err(d2::Error::INVALID_PROPERTY.into());
                }
                Property::Bool(_) => Property::Bool(word()? != 0),
                Property::Uint(_) => Property::Uint(word()?),
                Property::Enum(_) => Property::Enum(word()?),
                Property::Float(_) => Property::Float(f32::from_bits(word()?)),
                Property::Vector(_) => Property::Vector(floats(host, address)?),
                Property::Color(_) => Property::Color(floats(host, address)?),
                Property::Matrix(_) => Property::Matrix(d2::Matrix(floats(host, address)?)),
                Property::ColorMatrix(_) => Property::ColorMatrix(floats(host, address)?),
                Property::LookupTable3D(_) => {
                    let pointer = memory::pointer(host, address)?;
                    Property::LookupTable3D(if pointer == 0 {
                        None
                    } else {
                        let value = self.canvas_value(host, pointer, I::Unknown)?;
                        let Canvas::LookupTable3D { table, .. } = value.as_ref() else {
                            return Err(Error::INVALID_ARGUMENT);
                        };
                        Some(table.clone())
                    })
                }
                Property::ColorContext(_) => Property::ColorContext(
                    self.color_context(host, memory::pointer(host, address)?)?,
                ),
                Property::Blob(_) => {
                    if len == 0 || !len.is_multiple_of(4) || len > 65536 * 4 {
                        return Err(Error::INVALID_ARGUMENT);
                    }
                    let bytes = memory::read_vec(host, address, len)?;
                    Property::Blob(
                        bytes
                            .chunks_exact(4)
                            .map(|b| f32::from_le_bytes(b.try_into().unwrap()))
                            .collect(),
                    )
                }
            };
            effect.set_value(index, value)?;
            Ok(0)
        } else {
            let floats = |data: &[f32]| {
                data.iter()
                    .copied()
                    .flat_map(f32::to_le_bytes)
                    .collect::<Vec<_>>()
            };
            let bytes = match value {
                Property::Bool(b) => u32::from(b).to_le_bytes().to_vec(),
                Property::Text(text) => text
                    .encode_utf16()
                    .chain([0])
                    .flat_map(u16::to_le_bytes)
                    .collect(),
                Property::Clsid(id) => id.to_vec(),
                Property::Uint(u) | Property::Enum(u) | Property::Array(u) => {
                    u.to_le_bytes().to_vec()
                }
                Property::Float(f) => f.to_le_bytes().to_vec(),
                Property::Vector(v) => floats(&v),
                Property::Color(v) => floats(&v),
                Property::Matrix(m) => floats(&m.0),
                Property::ColorMatrix(m) => floats(&m),
                Property::Blob(b) => floats(&b),
                Property::LookupTable3D(table) => {
                    return self.output_optional(
                        host,
                        address,
                        table.map(|table| {
                            Object::Canvas(Rc::new(Canvas::LookupTable3D {
                                factory: factory.clone(),
                                table,
                            }))
                        }),
                        I::D2dLookupTable3D,
                    );
                }
                Property::ColorContext(c) => return self.color_output(host, address, factory, c),
            };
            memory::bytes(host, address, &bytes)
        }
    }
    pub(super) fn context_effect_call(
        &mut self,
        host: &mut impl Host,
        target: &mut drawing::Target,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        let ctx = &mut target.context;
        match slot {
            117 | 118 => {
                let context = if slot == 117 {
                    ctx.device().create_dxgi_color_context(a.u32(0))?
                } else {
                    let [rx, ry, gx, gy, bx, by, x, z, gamma] = words(host, a[0])?;
                    ctx.device()
                        .create_simple_color_context(d2::SimpleColorProfile {
                            red: [rx, ry].map(f32::from_bits),
                            green: [gx, gy].map(f32::from_bits),
                            blue: [bx, by].map(f32::from_bits),
                            white_xz: [x, z].map(f32::from_bits),
                            gamma: match gamma {
                                0 => d2::Gamma1::G22,
                                1 => d2::Gamma1::G10,
                                2 => d2::Gamma1::G2084,
                                _ => return Err(Error::INVALID_ARGUMENT),
                            },
                        })?
                };
                self.canvas_output(
                    host,
                    a[1],
                    Canvas::Color {
                        factory: target.device.factory()?.clone(),
                        context,
                    },
                )
            }
            99 => {
                memory::validate_output(host, a[5], memory::pointer_bytes(host))?;
                let size = a.u32(3) as usize;
                let extents = words(host, a[1])?;
                let strides = words(host, a[4])?;
                memory::span(host, a[2], size)?;
                host.validate_read(a[2], size)?;
                let table = ctx.device().lookup_from_rows(
                    a.u32(0),
                    extents,
                    size,
                    strides,
                    |offset, row| {
                        host.read(a[2] + offset as u64, row)
                            .map_err(|e| d2::Error(e.0))
                    },
                )?;
                self.canvas_output(
                    host,
                    a[5],
                    Canvas::LookupTable3D {
                        factory: target.device.factory()?.clone(),
                        table,
                    },
                )
            }
            59 => {
                let space = match a.u32(0) {
                    0 => d2::ColorSpace::Custom,
                    1 => d2::ColorSpace::Srgb,
                    2 => d2::ColorSpace::ScRgb,
                    _ => return Err(Error::INVALID_ARGUMENT),
                };
                if a.u32(2) > 16 * 1024 * 1024 {
                    return Err(Error::INVALID_ARGUMENT);
                }
                let bytes = if a[2] == 0 {
                    vec![]
                } else {
                    memory::read_vec(host, a[1], a.u32(2) as usize)?
                };
                let context = ctx.device().create_color_context(space, &bytes)?;
                self.color_output(host, a[3], target.device.factory()?, Some(context))
            }
            63 => {
                let id = memory::read(host, a[0])?;
                let kind = match Kind::from_clsid(id) {
                    Ok(k) => k,
                    Err(e) => {
                        self.output_optional(host, a[1], None, I::D2dEffect)?;
                        return Err(e.into());
                    }
                };
                let effect = ctx.device().create_effect(kind);
                self.canvas_output(
                    host,
                    a[1],
                    Canvas::Effect {
                        factory: target.device.factory()?.clone(),
                        effect,
                    },
                )
            }
            65 => {
                let image = (a[0] != 0)
                    .then(|| self.effect_input(host, a[0]))
                    .transpose()?;
                let [l, t, r, b, x, y, interpolation] = words(host, a[1])?;
                let properties = d2::ImageBrushProperties {
                    source: [l, t, r, b].map(f32::from_bits),
                    extend: [x, y],
                    interpolation,
                };
                let brush = ctx.device().create_image_brush(image, properties)?;
                if a[2] != 0 {
                    let [opacity, a, b, c, d, e, f] = floats(host, a[2])?;
                    brush.set_opacity(opacity);
                    brush.set_transform(d2::Matrix([a, b, c, d, e, f]));
                }
                self.canvas_output(
                    host,
                    a[3],
                    Canvas::Brush {
                        brush,
                        factory: target.device.factory()?.clone(),
                    },
                )
            }
            70 | 71 => {
                let image = self.canvas_value(host, a[0], I::D2dImage)?;
                let mut bounds = match image.as_ref() {
                    Canvas::Output { effect, .. } => effect.bounds()?,
                    Canvas::ImageSource { source, .. } => source.view().bounds(ctx)?,
                    Canvas::TransformedImageSource { view, .. } => view.bounds(ctx)?,
                    bitmap => {
                        let [w, h] = bitmap.drawable_bitmap()?.size();
                        [0., 0., w, h]
                    }
                };
                if slot == 71 {
                    bounds = ctx.state().transform.bounds(bounds);
                }
                memory::bytes(host, a[1], bounds.map(f32::to_le_bytes).as_flattened())
            }
            119 => {
                let image = self.canvas_value(host, a[0], I::D2dImage)?;
                let source = match image.as_ref() {
                    Canvas::ImageSource { source, .. } => d2::BlendSource::Image(source.view()),
                    Canvas::TransformedImageSource { view, .. } => {
                        d2::BlendSource::Image(view.clone())
                    }
                    Canvas::Output { effect, .. } => d2::BlendSource::Effect(effect.clone()),
                    Canvas::Commands { list, .. } => d2::BlendSource::Commands(list.clone()),
                    value => d2::BlendSource::Bitmap(value.drawable_bitmap()?.clone()),
                };
                let offset = (a[2] != 0).then(|| floats(host, a[2])).transpose()?;
                let rect = (a[3] != 0).then(|| floats(host, a[3])).transpose()?;
                let interpolation = match a.u32(4) {
                    0 => d2::Interpolation::Nearest,
                    1 => d2::Interpolation::Linear,
                    _ => {
                        ctx.fail(d2::Error::UNSUPPORTED);
                        return Ok(0);
                    }
                };
                ctx.blend_image(&source, a.u32(1), offset, rect, interpolation);
                Ok(0)
            }
            83 => {
                let image = self.canvas_value(host, a[0], I::D2dImage)?;
                let offset = if a[1] == 0 {
                    [0.; 2]
                } else {
                    floats(host, a[1])?
                };
                let source = (a[2] != 0).then(|| floats(host, a[2])).transpose()?;
                let interpolation = match a.u32(3) {
                    0 => d2::Interpolation::Nearest,
                    1 => d2::Interpolation::Linear,
                    _ => {
                        ctx.fail(d2::Error::UNSUPPORTED);
                        return Ok(0);
                    }
                };
                let previous = ctx.state().blend;
                let blend = match a.u32(4) {
                    0 => d2::PrimitiveBlend::SourceOver,
                    9 => d2::PrimitiveBlend::Add,
                    10 | 11 => d2::PrimitiveBlend::Copy,
                    _ => {
                        ctx.fail(d2::Error::UNSUPPORTED);
                        return Ok(0);
                    }
                };
                ctx.set_primitive_blend(blend);
                match image.as_ref() {
                    Canvas::ImageSource { source: image, .. } => {
                        ctx.draw_image_source(&image.view(), offset, source, interpolation)
                    }
                    Canvas::TransformedImageSource { view, .. } => {
                        ctx.draw_image_source(view, offset, source, interpolation)
                    }
                    Canvas::Commands { list, .. } => ctx.draw_commands(list, offset, source),
                    Canvas::Output { effect, .. } => {
                        ctx.draw_effect(effect, offset, source, interpolation)
                    }
                    value => {
                        let bitmap = match value.drawable_bitmap() {
                            Ok(bitmap) => bitmap,
                            Err(error) => {
                                ctx.fail(error);
                                ctx.set_primitive_blend(previous);
                                return Ok(0);
                            }
                        };
                        let [x, y] = offset;
                        let [w, h] =
                            source.map_or_else(|| bitmap.size(), |[l, t, r, b]| [r - l, b - t]);
                        ctx.draw_bitmap(bitmap, [x, y, x + w, y + h], source, 1., interpolation);
                    }
                }
                ctx.set_primitive_blend(previous);
                Ok(0)
            }
            87 => {
                self.effect(host, a[0])?
                    .invalidate_input(a.u32(1), floats(host, a[2])?)?;
                Ok(0)
            }
            88 => {
                let count = u32::from(self.effect(host, a[0])?.invalid_rectangle().is_some());
                memory::bytes(host, a[1], &count.to_le_bytes())
            }
            89 => {
                let rect = self.effect(host, a[0])?.invalid_rectangle();
                if a.u32(2) != u32::from(rect.is_some()) {
                    return Err(Error::INVALID_ARGUMENT);
                }
                if let Some(rect) = rect {
                    memory::bytes(host, a[1], rect.map(f32::to_le_bytes).as_flattened())?;
                }
                Ok(0)
            }
            90 => {
                let effect = self.effect(host, a[0])?;
                let rect = (a[1] != 0).then(|| floats(host, a[1])).transpose()?;
                let count = a.u32(4) as usize;
                if count > 65536 {
                    return Err(Error::INVALID_ARGUMENT);
                }
                let pointer = memory::pointer_bytes(host);
                let stride = if pointer == 4 { 24 } else { 32 };
                memory::span(host, a[2], stride * count)?;
                memory::validate_output(host, a[3], 16 * count)?;
                let inputs = (0..count)
                    .map(|i| {
                        let addr = a[2] + (i * stride) as u64;
                        let handle = memory::pointer(host, addr)?;
                        let [index] = words(host, addr + pointer as u64)?;
                        let bounds = floats(host, addr + pointer as u64 + 4)?;
                        Ok((self.effect(host, handle)?, index, bounds))
                    })
                    .collect::<Result<Vec<_>>>()?;
                let bytes: Vec<u8> = effect
                    .required_inputs(rect, &inputs)?
                    .into_iter()
                    .flatten()
                    .flat_map(f32::to_le_bytes)
                    .collect();
                memory::bytes(host, a[3], &bytes)
            }
            _ => Err(NOT_IMPLEMENTED),
        }
    }
}
