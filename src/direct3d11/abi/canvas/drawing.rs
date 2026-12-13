use super::super::Export;
use super::*;
use crate::graphics::PixelFormat;
use d2::{
    AlphaMode, Antialias, Bitmap, Brush, Interpolation, Matrix, PrimitiveBlend, TextAntialias,
};

mod bitmap_brush;
mod glyphs;
mod gradient_mesh;
mod image_source;
mod ink;
mod readback;
mod sprites;
mod state;
mod surface;
mod svg_style;

pub(in super::super) struct Target {
    text_params: Option<Rc<Canvas>>,
    pub device: Rc<Canvas>,
    pub view: Option<Rc<Canvas>>,
    pub context: d2::RenderTarget,
}

fn format(code: u32) -> Result<PixelFormat> {
    match code {
        28 => Ok(PixelFormat::Abgr8888),
        65 => Ok(PixelFormat::A8Unorm),
        87 => Ok(PixelFormat::Argb8888),
        _ => Err(d2::Error::UNSUPPORTED_PIXEL_FORMAT.into()),
    }
}
fn pixel_format(bitmap: &Bitmap) -> [u32; 2] {
    [
        match bitmap.pixel_format() {
            PixelFormat::Abgr8888 => 28,
            PixelFormat::A8Unorm => 65,
            _ => 87,
        },
        match bitmap.alpha_mode() {
            AlphaMode::Premultiplied => 1,
            AlphaMode::Straight => 2,
            AlphaMode::Ignore => 3,
        },
    ]
}
fn alpha(code: u32) -> Result<AlphaMode> {
    match code {
        0 | 1 => Ok(AlphaMode::Premultiplied),
        2 => Ok(AlphaMode::Straight),
        3 => Ok(AlphaMode::Ignore),
        _ => Err(d2::Error::UNSUPPORTED_PIXEL_FORMAT.into()),
    }
}
fn dpi([x, y]: [u32; 2], fallback: [f32; 2]) -> [f32; 2] {
    if x == 0 && y == 0 {
        fallback
    } else {
        [f32::from_bits(x), f32::from_bits(y)]
    }
}
fn interpolation(code: u32) -> Result<Interpolation> {
    match code {
        0 => Ok(Interpolation::Nearest),
        1 => Ok(Interpolation::Linear),
        _ => Err(Error::INVALID_ARGUMENT),
    }
}
fn antialias(code: u32) -> Result<Antialias> {
    match code {
        0 => Ok(Antialias::PerPrimitive),
        1 => Ok(Antialias::Aliased),
        _ => Err(Error::INVALID_ARGUMENT),
    }
}
fn structure<const N: usize>(host: &mut impl Host, out: u64, fields: [u32; N]) -> Result<u64> {
    memory::bytes(host, out, fields.map(u32::to_le_bytes).as_flattened())?;
    Ok(out)
}
fn bitmap_options(
    process: &Process,
    host: &impl Host,
    properties: u64,
) -> Result<(u32, Option<d2::ColorContext>)> {
    let options = u32::from_le_bytes(memory::read(
        host,
        properties.checked_add(16).ok_or(POINTER)?,
    )?);
    let color_context = properties
        .checked_add(if memory::pointer_bytes(host) == 8 {
            24
        } else {
            20
        })
        .ok_or(POINTER)?;
    if options & !(Bitmap::TARGET | Bitmap::CANNOT_DRAW | Bitmap::CPU_READ) != 0 {
        return Err(d2::Error::UNSUPPORTED.into());
    }
    Ok((
        options,
        process.color_context(host, memory::pointer(host, color_context)?)?,
    ))
}
fn read_pixels(
    host: &impl Host,
    addr: u64,
    pitch: u32,
    [w, h]: [u32; 2],
    format: PixelFormat,
) -> Result<Vec<u8>> {
    let row = w
        .checked_mul(format.bytes_per_pixel())
        .ok_or(Error::INVALID_ARGUMENT)?;
    if row == 0 || h == 0 || pitch < row {
        return Err(Error::INVALID_ARGUMENT);
    }
    let len = (h as usize - 1)
        .checked_mul(pitch as usize)
        .and_then(|n| n.checked_add(row as usize))
        .ok_or(Error::INVALID_ARGUMENT)?;
    memory::read_vec(host, addr, len)
}

pub(super) fn brush_properties(host: &impl Host, address: u64, brush: &Brush) -> Result<()> {
    if address != 0 {
        let [opacity, a, b, c, d, e, f] = floats(host, address)?;
        brush.set_opacity(opacity);
        brush.set_transform(Matrix([a, b, c, d, e, f]));
    }
    Ok(())
}
impl Canvas {
    pub(super) fn factory(&self) -> Result<&Rc<Self>> {
        match self {
            Self::DrawingDevice { factory, .. }
            | Self::State { factory, .. }
            | Self::TransformedImageSource { factory, .. }
            | Self::ImageSource { factory, .. }
            | Self::LookupTable3D { factory, .. }
            | Self::SvgStyle { factory, .. }
            | Self::Metafile { factory, .. }
            | Self::GradientMesh { factory, .. }
            | Self::Sprites { factory, .. }
            | Self::Ink { factory, .. }
            | Self::InkStyle { factory, .. }
            | Self::Layer { factory, .. }
            | Self::Realization { factory, .. }
            | Self::Commands { factory, .. }
            | Self::Bitmap { factory, .. }
            | Self::Stops { factory, .. }
            | Self::Brush { factory, .. } => Ok(factory),
            _ => Err(Error::INVALID_ARGUMENT),
        }
    }
    fn device(&self) -> Result<&d2::Device> {
        match self {
            Self::DrawingDevice { device, .. } => Ok(device),
            _ => Err(Error::INVALID_ARGUMENT),
        }
    }
    pub(super) fn drawable_bitmap(&self) -> d2::Result<&Bitmap> {
        match self {
            Self::Bitmap { bitmap, .. } if bitmap.options() & Bitmap::CANNOT_DRAW != 0 => {
                Err(d2::Error::BITMAP_CANNOT_DRAW)
            }
            Self::Bitmap { bitmap, .. } => Ok(bitmap),
            _ => Err(d2::Error::INVALID_ARGUMENT),
        }
    }
    pub(super) fn bitmap(&self) -> Result<&Bitmap> {
        match self {
            Self::Bitmap { bitmap, .. } => Ok(bitmap),
            _ => Err(Error::INVALID_ARGUMENT),
        }
    }
}
impl Process {
    fn create_compatible_target(
        &mut self,
        host: &mut impl Host,
        target: &Target,
        a: Arguments<'_>,
    ) -> Result<u64> {
        match a.u32(3) {
            0 => {}
            1 => return Err(d2::Error::UNSUPPORTED.into()), // GDI_COMPATIBLE requires an HDC.
            _ => return Err(Error::INVALID_ARGUMENT),
        }
        let logical = (a[0] != 0).then(|| floats(host, a[0])).transpose()?;
        let pixels = (a[1] != 0).then(|| words(host, a[1])).transpose()?;
        let [fmt, mode] = if a[2] == 0 {
            [0; 2]
        } else {
            words(host, a[2])?
        };
        let bitmap = target.context.compatible_bitmap(
            logical,
            pixels,
            (fmt != 0).then(|| format(fmt)).transpose()?,
            Some(alpha(mode)?),
        )?;
        let view = Rc::new(target.device.bitmap_view(bitmap)?);
        let context = target
            .context
            .device()
            .create_render_target(view.bitmap()?)?;
        self.canvas_output(
            host,
            a[4],
            Canvas::BitmapTarget(Box::new(RefCell::new(Target {
                device: target.device.clone(),
                text_params: None,
                view: Some(view),
                context,
            }))),
        )
    }
    fn create_context(
        &mut self,
        host: &mut impl Host,
        device: Rc<Canvas>,
        view: Option<Rc<Canvas>>,
        out: u64,
    ) -> Result<u64> {
        let Canvas::DrawingDevice {
            profile,
            device: native,
            ..
        } = device.as_ref()
        else {
            return Err(Error::INVALID_ARGUMENT);
        };
        let interface = profile.context;
        let context = if let Some(view) = &view {
            let bitmap = view.bitmap()?;
            if bitmap.options() & Bitmap::TARGET == 0 {
                return Err(d2::Error::INVALID_TARGET.into());
            }
            native.create_render_target(bitmap)?
        } else {
            native.create_device_context()
        };
        self.canvas_output(
            host,
            out,
            Canvas::Target(
                Box::new(RefCell::new(Target {
                    device,
                    text_params: None,
                    view,
                    context,
                })),
                interface,
            ),
        )
    }
    pub(in super::super) fn d2d_device(
        &mut self,
        host: &mut impl Host,
        renderer: &impl Renderer,
        export: Export,
        source: u64,
        props: u64,
        out: u64,
    ) -> Result<u64> {
        let [threaded, debug, options] = if props == 0 {
            [0; 3]
        } else {
            words(host, props)?
        };
        if threaded > 1 || debug > 3 || options > 1 {
            return Err(Error::INVALID_ARGUMENT);
        }
        let kind = if threaded == 0 {
            d2::FactoryType::SingleThreaded
        } else {
            d2::FactoryType::MultiThreaded
        };
        let factory = Rc::new(Canvas::Drawing(
            d2::Factory::new(kind, host.d2d_desktop_dpi()?)?,
            DrawingProfile::new(host.d2d_image_services()),
        ));
        self.drawing_device(
            host,
            renderer,
            &factory,
            source,
            matches!(export, Export::D2D1CreateDeviceContext).then_some([0; 4]),
            out,
        )
    }
    pub(super) fn drawing_device(
        &mut self,
        host: &mut impl Host,
        renderer: &impl Renderer,
        factory: &Rc<Canvas>,
        source: u64,
        surface: Option<[u32; 4]>,
        out: u64,
    ) -> Result<u64> {
        let Canvas::Drawing(f, profile) = factory.as_ref() else {
            unreachable!()
        };
        let d3d = if surface.is_some() {
            self.bitmap_surface(host, source)?.texture().device()
        } else {
            let Object::Device(device) = self.get(host, source, I::DxgiDevice)? else {
                return Err(Error::INVALID_ARGUMENT);
            };
            device
        };
        let device = Rc::new(Canvas::DrawingDevice {
            profile: *profile,
            factory: factory.clone(),
            device: f.create_device(d3d.dxgi_device(), renderer)?,
            d3d,
        });
        if let Some(properties) = surface {
            let view = self.surface_bitmap(host, source, &device, properties, None)?;
            self.create_context(host, device, Some(view), out)
        } else {
            self.canvas_reference(host, out, &device)
        }
    }
    pub(in super::super) fn drawing_call(
        &mut self,
        host: &mut impl Host,
        renderer: &mut impl Renderer,
        value: &Rc<Canvas>,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        if slot == 3 {
            let factory = match value.as_ref() {
                Canvas::Target(target, _) | Canvas::BitmapTarget(target) => target
                    .try_borrow()
                    .map_err(|_| Error::INVALID_CALL)?
                    .device
                    .factory()?
                    .clone(),
                _ => value.factory()?.clone(),
            };
            return self.canvas_reference(host, a[0], &factory);
        }
        match value.as_ref() {
            Canvas::TransformedImageSource { original, view, .. } => match slot {
                4 => self.canvas_reference(host, a[0], original),
                5 => image_source::properties(host, view, a[0]),
                _ => Err(NOT_IMPLEMENTED),
            },
            Canvas::ImageSource { source, .. } => image_source::call(host, source, slot, a),
            Canvas::SvgStyle { factory, style } => {
                self.svg_style_call(host, factory, style, slot, a)
            }
            Canvas::Metafile { file, .. } => match slot {
                4 => {
                    if a[0] == 0 {
                        return Err(POINTER);
                    }
                    let mut sink = host.d2d_metafile_sink(a[0])?;
                    file.stream(&mut *sink)?;
                    Ok(0)
                }
                5 | 7 => {
                    let desc = file.description();
                    let bounds = if slot == 5 {
                        desc.bounds
                    } else {
                        desc.source_bounds
                    };
                    memory::bytes(host, a[0], bounds.map(f32::to_le_bytes).as_flattened())?;
                    Ok(0)
                }
                6 => pair(host, a[0], a[1], file.description().dpi.map(f32::to_bits)),
                _ => Err(NOT_IMPLEMENTED),
            },
            Canvas::GradientMesh { mesh, .. } => gradient_mesh::call(host, mesh, slot, a),
            Canvas::Sprites { batch, .. } => sprites::call(host, batch, slot, a),
            Canvas::Ink { ink, .. } => self.ink_call(host, ink, slot, a),
            Canvas::InkStyle { style, .. } => ink::style_call(host, style, slot, a),
            Canvas::State { block, params, .. } => self.block_call(host, block, params, slot, a[0]),
            Canvas::Layer { layer, .. } if slot == 4 => {
                structure(host, a[0], layer.size().map(f32::to_bits))
            }
            Canvas::Commands { list, .. } => {
                match slot {
                    4 => {
                        if a[0] == 0 {
                            return Err(POINTER);
                        }
                        let mut sink = host.d2d_command_sink(a[0])?;
                        list.stream(&mut *sink).map_err(|e| e.error)?;
                    }
                    5 => list.close()?,
                    _ => return Err(NOT_IMPLEMENTED),
                }
                Ok(0)
            }
            Canvas::DrawingDevice { .. } if matches!(slot, 4 | 11 | 12 | 15 | 16) => {
                if a.u32(0) > 1 {
                    return Err(Error::INVALID_ARGUMENT);
                }
                self.create_context(host, value.clone(), None, a[1])
            }
            Canvas::BitmapTarget(target) if slot == 57 => {
                let target = target.try_borrow().map_err(|_| Error::INVALID_CALL)?;
                self.canvas_reference(
                    host,
                    a[0],
                    target.view.as_ref().ok_or(d2::Error::INVALID_TARGET)?,
                )
            }
            Canvas::Target(target, _) | Canvas::BitmapTarget(target) => self.target_call(
                host,
                renderer,
                &mut *target.try_borrow_mut().map_err(|_| Error::INVALID_CALL)?,
                slot,
                a,
            ),
            Canvas::DrawingDevice { device, d3d, .. } => match slot {
                17 => {
                    device.set_maximum_color_glyph_cache_memory(a[0]);
                    Ok(0)
                }
                18 => Ok(device.maximum_color_glyph_cache_memory()),
                6 => {
                    device.set_maximum_texture_memory(a[0]);
                    Ok(0)
                }
                7 => Ok(device.maximum_texture_memory()),
                8 => {
                    device.clear_effect_cache();
                    device.clear_color_glyph_cache();
                    Ok(0)
                }
                9 => Ok(u64::from(
                    device.rendering_priority() == d2::RenderingPriority::Low,
                )),
                10 => {
                    device.set_rendering_priority(match a.u32(0) {
                        0 => d2::RenderingPriority::Normal,
                        1 => d2::RenderingPriority::Low,
                        _ => return Err(Error::INVALID_ARGUMENT),
                    });
                    Ok(0)
                }
                13 => {
                    let object = self.canvas_value(host, a[0], I::D2dBitmap)?;
                    let bitmap = object.bitmap()?;
                    if !device.same_object(bitmap.device()) {
                        return Err(d2::Error::WRONG_RESOURCE_DOMAIN.into());
                    }
                    // Object IDs follow creation order. Multiple interface views
                    // share one entry and must not trigger duplicate submissions.
                    let mut contexts: Vec<_> = self
                        .entries
                        .iter()
                        .filter_map(|(&id, e)| {
                            let Object::Canvas(value) = &e.object else {
                                return None;
                            };
                            let (Canvas::Target(target, _) | Canvas::BitmapTarget(target)) =
                                value.as_ref()
                            else {
                                return None;
                            };
                            Some((id, target))
                        })
                        .collect();
                    contexts.sort_unstable_by_key(|(id, _)| *id);
                    for (_, context) in contexts {
                        context
                            .try_borrow_mut()
                            .map_err(|_| Error::INVALID_CALL)?
                            .context
                            .flush_bitmap(renderer, bitmap);
                    }
                    Ok(0)
                }
                14 => {
                    self.output(host, a[0], Object::Device(d3d.clone()), I::DxgiDevice)?;
                    Ok(0)
                }
                _ => Err(NOT_IMPLEMENTED),
            },
            Canvas::Bitmap { bitmap, factory } => match slot {
                4 => structure(host, a[0], bitmap.size().map(f32::to_bits)),
                5 => structure(host, a[0], bitmap.pixel_size()),
                6 => structure(host, a[0], pixel_format(bitmap)),
                7 => pair(host, a[0], a[1], bitmap.dpi().map(f32::to_bits)),
                8 | 9 => {
                    let dst = if a[0] == 0 {
                        [0; 2]
                    } else {
                        words(host, a[0])?
                    };
                    let rect = |[w, h]: [u32; 2]| {
                        if a[2] == 0 {
                            Ok([0, 0, w, h])
                        } else {
                            words(host, a[2])
                        }
                    };
                    if slot == 8 {
                        let source = self.canvas_value(host, a[1], I::D2dBitmap)?;
                        let source = source.bitmap()?;
                        bitmap.copy_from_bitmap(
                            renderer,
                            dst,
                            source,
                            rect(source.pixel_size())?,
                        )?;
                    } else {
                        let source = self.canvas_value(host, a[1], I::D2dRenderTarget)?;
                        let (Canvas::Target(target, _) | Canvas::BitmapTarget(target)) =
                            source.as_ref()
                        else {
                            return Err(Error::INVALID_ARGUMENT);
                        };
                        let mut source =
                            target.try_borrow_mut().map_err(|_| Error::INVALID_CALL)?;
                        let rect = rect(source.context.pixel_size())?;
                        bitmap.copy_from_render_target(renderer, dst, &mut source.context, rect)?;
                    }
                    Ok(0)
                }
                10 => {
                    let [w, h] = bitmap.pixel_size();
                    let rect = if a[0] == 0 {
                        [0, 0, w, h]
                    } else {
                        words(host, a[0])?
                    };
                    let [x, y, r, b] = rect;
                    if x >= r || y >= b || r > w || b > h {
                        return Err(Error::INVALID_ARGUMENT);
                    }
                    let bytes =
                        read_pixels(host, a[1], a.u32(2), [r - x, b - y], bitmap.pixel_format())?;
                    bitmap.copy_from_memory(rect, &bytes, a.u32(2))?;
                    Ok(0)
                }
                11 => self.color_output(host, a[0], factory, bitmap.color_context().cloned()),
                12 => Ok(bitmap.options().into()),
                13 => self.get_bitmap_surface(host, bitmap, a[0]),
                _ => Err(NOT_IMPLEMENTED),
            },
            Canvas::Stops { stops, .. } => gradient::stops_call(host, stops, slot, a),
            Canvas::Brush { brush, factory } if slot >= 8 && brush.radial_gradient().is_some() => {
                let (stops, mut props) = brush.radial_gradient().unwrap();
                match slot {
                    8 => props.center = point(a[0]),
                    9 => props.origin_offset = point(a[0]),
                    10 | 11 => props.radii[(slot - 10) as usize] = f32::from_bits(a.u32(0)),
                    12 => return structure(host, a[0], props.center.map(f32::to_bits)),
                    13 => return structure(host, a[0], props.origin_offset.map(f32::to_bits)),
                    14 | 15 => return Ok(props.radii[(slot - 14) as usize].to_bits().into()),
                    16 => {
                        return self.canvas_output(
                            host,
                            a[0],
                            Canvas::Stops {
                                factory: factory.clone(),
                                stops: stops.clone(),
                            },
                        );
                    }
                    _ => return Err(NOT_IMPLEMENTED),
                }
                brush.set_radial_gradient(props)?;
                Ok(0)
            }
            Canvas::Brush { brush, factory } if slot >= 8 && brush.linear_gradient().is_some() => {
                let (stops, mut points) = brush.linear_gradient().unwrap();
                match slot {
                    8 | 9 => {
                        points[(slot - 8) as usize] = point(a[0]);
                        brush.set_linear_gradient(points)?;
                        Ok(0)
                    }
                    10 | 11 => {
                        structure(host, a[0], points[(slot - 10) as usize].map(f32::to_bits))
                    }
                    12 => self.canvas_output(
                        host,
                        a[0],
                        Canvas::Stops {
                            factory: factory.clone(),
                            stops: stops.clone(),
                        },
                    ),
                    _ => Err(NOT_IMPLEMENTED),
                }
            }
            Canvas::Brush { brush, factory } if slot >= 8 && brush.is_bitmap_brush() => {
                self.bitmap_brush_call(host, factory, brush, slot, a)
            }
            Canvas::Brush { brush, factory } if slot >= 8 && brush.image_properties().is_some() => {
                let mut props = brush.image_properties().unwrap();
                match slot {
                    8 => {
                        brush.set_image(
                            (a[0] != 0)
                                .then(|| self.effect_input(host, a[0]))
                                .transpose()?,
                        )?;
                        return Ok(0);
                    }
                    9 | 10 => props.extend[(slot - 9) as usize] = a.u32(0),
                    11 => props.interpolation = a.u32(0),
                    12 => props.source = floats(host, a[0])?,
                    13 => {
                        let image = brush.image().map(|i| {
                            Object::Canvas(Rc::new(match i {
                                d2::effects::Input::Bitmap(bitmap) => Canvas::Bitmap {
                                    bitmap,
                                    factory: factory.clone(),
                                },
                                d2::effects::Input::Effect(effect) => Canvas::Output {
                                    effect,
                                    factory: factory.clone(),
                                },
                            }))
                        });
                        return self.output_optional(host, a[0], image, I::D2dImage);
                    }
                    14 | 15 => return Ok(props.extend[(slot - 14) as usize].into()),
                    16 => return Ok(props.interpolation.into()),
                    17 => {
                        return memory::bytes(
                            host,
                            a[0],
                            props.source.map(f32::to_le_bytes).as_flattened(),
                        );
                    }
                    _ => return Err(NOT_IMPLEMENTED),
                }
                brush.set_image_properties(props)?;
                Ok(0)
            }
            Canvas::Brush { brush, .. } => match slot {
                4 => {
                    brush.set_opacity(f32::from_bits(a.u32(0)));
                    Ok(0)
                }
                5 => {
                    brush.set_transform(Matrix(floats(host, a[0])?));
                    Ok(0)
                }
                6 => Ok(brush.opacity().to_bits().into()),
                7 => memory::bytes(
                    host,
                    a[0],
                    brush.transform().0.map(f32::to_le_bytes).as_flattened(),
                ),
                8 => {
                    brush.set_color(floats(host, a[0])?)?;
                    Ok(0)
                }
                9 => structure(
                    host,
                    a[0],
                    brush
                        .color()
                        .ok_or(Error::INVALID_ARGUMENT)?
                        .map(f32::to_bits),
                ),
                _ => Err(NOT_IMPLEMENTED),
            },
            _ => Err(NOT_IMPLEMENTED),
        }
    }
    pub(super) fn brush(&self, host: &impl Host, address: u64) -> Result<Brush> {
        let value = self.canvas_value(host, address, I::D2dBrush)?;
        let Canvas::Brush { brush, .. } = value.as_ref() else {
            return Err(Error::INVALID_ARGUMENT);
        };
        Ok(brush.clone())
    }
}

fn tags(host: &mut impl Host, a: Arguments<'_>, tags: [u64; 2]) -> Result<u64> {
    let data = tags.map(u64::to_le_bytes);
    let writes = [
        Write {
            address: a[0],
            value: Value::Bytes(&data[0]),
        },
        Write {
            address: a[1],
            value: Value::Bytes(&data[1]),
        },
    ];
    match (a[0] != 0, a[1] != 0) {
        (false, false) => {}
        (true, false) => host.publish(&writes[..1])?,
        (false, true) => host.publish(&writes[1..])?,
        (true, true) => host.publish(&writes)?,
    }
    Ok(0)
}

impl Process {
    fn push_layer(
        &self,
        host: &impl Host,
        ctx: &mut d2::RenderTarget,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        // Both parameter revisions have the same layout up to the options.
        let ptr = memory::pointer_bytes(host);
        let options = 48 + 2 * ptr;
        let mut bytes = [0; 68];
        memory::span(host, a[0], options + 4)?;
        host.read(a[0], &mut bytes[..options + 4])?;
        let float = |i| f32::from_bits(memory::at_u32(&bytes, i));
        let geometry = memory::at_pointer(host, &bytes, 16);
        let brush = memory::at_pointer(host, &bytes, 48 + ptr);
        let flags = memory::at_u32(&bytes, options);
        if flags > if slot == 40 { 1 } else { 3 } {
            ctx.fail(d2::Error::INVALID_ARGUMENT);
            return Ok(0);
        }
        let options = d2::LayerOptions {
            initialize_from_background: flags & 1 != 0,
            ignore_alpha: flags & 2 != 0,
        };
        let Ok(mask_antialias) = antialias(memory::at_u32(&bytes, 16 + ptr)) else {
            ctx.fail(d2::Error::INVALID_ARGUMENT);
            return Ok(0);
        };
        let params = d2::LayerParameters {
            bounds: std::array::from_fn(|i| float(i * 4)),
            geometry: (geometry != 0)
                .then(|| self.geometry(host, geometry))
                .transpose()?,
            mask_antialias,
            mask_transform: Matrix(std::array::from_fn(|i| float(20 + ptr + i * 4))),
            opacity: float(44 + ptr),
            opacity_brush: (brush != 0).then(|| self.brush(host, brush)).transpose()?,
        };
        let object = (a[1] != 0)
            .then(|| self.canvas_value(host, a[1], I::D2dLayer))
            .transpose()?;
        let layer = match object.as_deref() {
            Some(Canvas::Layer { layer, .. }) => Some(layer),
            Some(_) => return Err(Error::INVALID_ARGUMENT),
            None => None,
        };
        ctx.push_layer_with_options(&params, layer, options);
        Ok(0)
    }

    fn target_call(
        &mut self,
        host: &mut impl Host,
        renderer: &mut impl Renderer,
        target: &mut Target,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        let ctx = &mut target.context;
        let f = |i| f32::from_bits(a.u32(i));
        match slot {
            5 | 58 => {
                memory::validate_output(host, a[2], memory::pointer_bytes(host))?;
                if a[0] == 0 {
                    return Err(POINTER);
                }
                let [fmt, mode, x, y] = if a[1] == 0 {
                    [0; 4]
                } else {
                    words(host, a[1])?
                };
                let (options, color) = if slot == 58 && a[1] != 0 {
                    bitmap_options(self, host, a[1])?
                } else {
                    (0, None)
                };
                let source = host.d2d_wic_source(a[0])?;
                let bitmap = ctx.device().create_bitmap_from_wic(
                    source.as_ref(),
                    (fmt != 0).then(|| format(fmt)).transpose()?,
                    (mode != 0).then(|| alpha(mode)).transpose()?,
                    dpi([x, y], [96.; 2]),
                )?;
                return self.canvas_output(
                    host,
                    a[2],
                    target
                        .device
                        .bitmap_view(bitmap.with_properties(options, color)?)?,
                );
            }
            4 | 57 => {
                let size = [a.u32(0), (a[0] >> 32) as u32];
                let [fmt, mode, x, y] = if a[3] == 0 && slot == 57 {
                    let [fmt, mode] = ctx.target().as_ref().map(pixel_format).unwrap_or([87, 1]);
                    [fmt, mode, 0, 0]
                } else {
                    words(host, a[3])?
                };
                let (options, color) = if slot == 57 && a[3] != 0 {
                    bitmap_options(self, host, a[3])?
                } else {
                    (0, None)
                };
                let format = format(fmt)?;
                let data = if a[1] == 0 {
                    None
                } else {
                    Some(read_pixels(host, a[1], a.u32(2), size, format)?)
                };
                let bitmap = ctx.device().create_bitmap(
                    size,
                    format,
                    alpha(mode)?,
                    dpi([x, y], [96.; 2]),
                    data.as_deref().map(|bytes| (bytes, a.u32(2))),
                )?;
                return self.canvas_output(
                    host,
                    a[4],
                    target
                        .device
                        .bitmap_view(bitmap.with_properties(options, color)?)?,
                );
            }
            7 | 66 => return self.create_bitmap_brush(host, target, slot, a),
            8 => {
                let brush = ctx.device().create_solid_color_brush(floats(host, a[0])?);
                brush_properties(host, a[1], &brush)?;
                return self.canvas_output(
                    host,
                    a[2],
                    Canvas::Brush {
                        factory: target.device.factory()?.clone(),
                        brush,
                    },
                );
            }
            9..=11 | 64 => return self.create_gradient(host, target, slot, a),
            12 => return self.create_compatible_target(host, target, a),
            13 => {
                let size = (a[0] != 0).then(|| floats(host, a[0])).transpose()?;
                return self.canvas_output(
                    host,
                    a[1],
                    Canvas::Layer {
                        factory: target.device.factory()?.clone(),
                        layer: ctx.device().create_layer(size)?,
                    },
                );
            }
            14 => {
                return self.canvas_output(
                    host,
                    a[0],
                    Canvas::Mesh {
                        factory: target.device.factory()?.clone(),
                        mesh: ctx.device().create_mesh(),
                    },
                );
            }
            15 => ctx.draw_line(
                point(a[0]),
                point(a[1]),
                &self.brush(host, a[2])?,
                f(3),
                self.stroke_style(host, a[4])?.as_ref(),
            ),
            16 => ctx.draw_rectangle(
                floats(host, a[0])?,
                &self.brush(host, a[1])?,
                f(2),
                self.stroke_style(host, a[3])?.as_ref(),
            ),
            17 => ctx.fill_rectangle(floats(host, a[0])?, &self.brush(host, a[1])?),
            18 | 19 => {
                let [l, t, r, b, x, y] = floats(host, a[0])?;
                let brush = self.brush(host, a[1])?;
                if slot == 19 {
                    ctx.fill_rounded_rectangle([l, t, r, b], [x, y], &brush)
                } else {
                    let g = ctx
                        .device()
                        .factory()
                        .create_rounded_rectangle_geometry([l, t, r, b], [x, y])?;
                    ctx.draw_geometry(&g, &brush, f(2), self.stroke_style(host, a[3])?.as_ref())
                }
            }
            20 | 21 => {
                let [x, y, rx, ry] = floats(host, a[0])?;
                let brush = self.brush(host, a[1])?;
                if slot == 21 {
                    ctx.fill_ellipse([x, y], [rx, ry], &brush)
                } else {
                    ctx.draw_ellipse(
                        [x, y],
                        [rx, ry],
                        &brush,
                        f(2),
                        self.stroke_style(host, a[3])?.as_ref(),
                    )
                }
            }
            22 => ctx.draw_geometry(
                &self.geometry(host, a[0])?,
                &self.brush(host, a[1])?,
                f(2),
                self.stroke_style(host, a[3])?.as_ref(),
            ),
            23 => {
                let geometry = self.geometry(host, a[0])?;
                let brush = self.brush(host, a[1])?;
                if a[2] == 0 {
                    ctx.fill_geometry(&geometry, &brush);
                } else {
                    ctx.fill_geometry_with_opacity(&geometry, &brush, &self.brush(host, a[2])?);
                }
            }
            24 => {
                let value = self.canvas_value(host, a[0], I::D2dMesh)?;
                let Canvas::Mesh { mesh, .. } = value.as_ref() else {
                    return Err(NO_INTERFACE);
                };
                ctx.fill_device_mesh(mesh, &self.brush(host, a[1])?);
            }
            25 | 91 => {
                let source = self.canvas_value(host, a[0], I::D2dBitmap)?;
                let mask = match source.drawable_bitmap() {
                    Ok(bitmap) => bitmap,
                    Err(error) => {
                        ctx.fail(error);
                        return Ok(0);
                    }
                };
                if slot == 25 && a.u32(2) > 2 {
                    ctx.fail(d2::Error::INVALID_ARGUMENT);
                    return Ok(0);
                }
                let index = if slot == 25 { 3 } else { 2 };
                let rect = |address| (address != 0).then(|| floats(host, address)).transpose();
                ctx.fill_opacity_mask(
                    mask,
                    &self.brush(host, a[1])?,
                    rect(a[index])?,
                    rect(a[index + 1])?,
                );
            }
            26 | 85 => {
                if slot == 85 && a[5] != 0 {
                    return Err(NOT_IMPLEMENTED);
                }
                let value = self.canvas_value(host, a[0], I::D2dBitmap)?;
                let bitmap = match value.drawable_bitmap() {
                    Ok(bitmap) => bitmap,
                    Err(error) => {
                        ctx.fail(error);
                        return Ok(0);
                    }
                };
                let [w, h] = ctx.bitmap_size(bitmap);
                let dst = if a[1] == 0 {
                    [0., 0., w, h]
                } else {
                    floats(host, a[1])?
                };
                let source = if a[4] == 0 {
                    None
                } else {
                    Some(floats(host, a[4])?)
                };
                ctx.draw_bitmap(bitmap, dst, source, f(2), interpolation(a.u32(3))?)
            }
            27 | 28 => {
                let (origin, layout, brush, flags, source) = if slot == 28 {
                    let object = self.canvas_value(host, a[1], I::WriteTextLayout)?;
                    let Canvas::Layout(layout, _) = object.as_ref() else {
                        return Err(Error::INVALID_ARGUMENT);
                    };
                    (
                        point(a[0]),
                        layout.borrow().clone(),
                        self.brush(host, a[2])?,
                        a.u32(3),
                        object.clone(),
                    )
                } else {
                    let text = layout::utf16(host, a[0], a.u32(1))?;
                    let source = self.canvas_value(host, a[2], I::WriteTextFormat)?;
                    let format = source.format()?;
                    let [l, t, r, b] = floats(host, a[3])?;
                    let factory = self
                        .canvas
                        .fonts
                        .create_factory(dw::FactoryType::Shared, &dw::FACTORY_IID)?;
                    let layout = factory.text_layout(&text, &format, r - l, b - t)?;
                    (
                        [l, t],
                        Rc::new(layout),
                        self.brush(host, a[4])?,
                        a.u32(5),
                        source,
                    )
                };
                if flags & 2 != 0 {
                    let [x, y] = origin;
                    let [w, h] = layout.bounds();
                    ctx.push_axis_aligned_clip([x, y, x + w, y + h], Antialias::Aliased);
                }
                ctx.draw_text_layout_with(
                    origin,
                    &layout,
                    &brush,
                    &mut layout::Paint {
                        process: self,
                        objects: &source.objects().borrow(),
                        default: &brush,
                        palette: (flags & 4 != 0).then_some(0),
                    },
                );
                if flags & 2 != 0 {
                    ctx.pop_axis_aligned_clip()
                }
            }
            29 | 82 => {
                let brush = if slot == 29 { 2 } else { 3 };
                if a.u32(brush + 1) > 2 {
                    ctx.fail(d2::Error::INVALID_ARGUMENT);
                    return Ok(0);
                }
                let (run, _) = self.glyph_run(host, a[1])?;
                ctx.draw_glyph_run(point(a[0]), &run, &self.brush(host, a[brush])?);
            }
            30 => ctx.set_transform(Matrix(floats(host, a[0])?)),
            31 => {
                return memory::bytes(
                    host,
                    a[0],
                    ctx.state().transform.0.map(f32::to_le_bytes).as_flattened(),
                );
            }
            32 => ctx.set_antialias_mode(antialias(a.u32(0))?),
            33 => return Ok(ctx.state().antialias as u64),
            34 => ctx.set_text_antialias_mode(state::text_mode(a.u32(0))?),
            35 => return Ok(state::text_code(ctx.state().text_antialias).into()),
            36 => {
                let params = self.canvas_params(host, a[0])?;
                ctx.set_text_rendering_params(state::rendering(&params));
                target.text_params = params;
            }
            37 => return self.output_params(host, a[0], &target.text_params),
            38 => ctx.set_tags([a[0], a[1]]),
            39 => return tags(host, a, ctx.state().tags),
            40 | 86 => return self.push_layer(host, ctx, slot, a),
            41 => ctx.pop_layer(),
            42 | 49 => {
                for address in [a[0], a[1]] {
                    if address != 0 {
                        memory::validate_output(host, address, 8)?
                    }
                }
                let result = if slot == 42 {
                    ctx.flush(renderer)
                } else {
                    ctx.end_draw(renderer)
                };
                tags(host, a, result.err().map_or([0; 2], |err| err.tags))?;
                result.map_err(|e| Error(e.error.0))?;
            }
            43 | 44 => {
                let value = self.canvas_value(host, a[0], I::D2dDrawingStateBlock)?;
                let Canvas::State { block, params, .. } = value.as_ref() else {
                    return Err(Error::INVALID_ARGUMENT);
                };
                if !ctx.device().factory().same_object(block.factory()) {
                    ctx.fail(d2::Error::WRONG_FACTORY);
                } else if slot == 43 {
                    ctx.save_drawing_state(block);
                    params.replace(target.text_params.clone());
                } else {
                    ctx.restore_drawing_state(block);
                    target.text_params.clone_from(&params.borrow());
                }
            }
            45 => ctx.push_axis_aligned_clip(floats(host, a[0])?, antialias(a.u32(1))?),
            46 => ctx.pop_axis_aligned_clip(),
            47 => ctx.clear(if a[0] == 0 {
                [0.; 4]
            } else {
                floats(host, a[0])?
            }),
            48 => ctx.begin_draw(),
            50 => {
                return structure(
                    host,
                    a[0],
                    ctx.target().as_ref().map(pixel_format).unwrap_or([0; 2]),
                );
            }
            51 => ctx.set_dpi([f(0), f(1)]),
            52 => return pair(host, a[0], a[1], ctx.dpi().map(f32::to_bits)),
            53 => return structure(host, a[0], ctx.size().map(f32::to_bits)),
            54 => return structure(host, a[0], ctx.pixel_size()),
            55 => return Ok(ctx.device().maximum_bitmap_size().into()),
            56 => {
                let [kind, fmt, mode, _, _, usage, level] = words(host, a[0])?;
                return Ok(u64::from(
                    kind <= 2
                        && alpha(mode).is_ok_and(|alpha| {
                            format(if fmt == 0 { 87 } else { fmt })
                                .is_ok_and(|f| alpha.supported(f))
                        })
                        && usage == 0
                        && level == 0,
                ));
            }
            62 => {
                let properties = if a[1] == 0 {
                    [0; 4]
                } else {
                    words(host, a[1])?
                };
                let options = (a[1] != 0)
                    .then(|| bitmap_options(self, host, a[1]))
                    .transpose()?;
                let view = self.surface_bitmap(host, a[0], &target.device, properties, options)?;
                return self.canvas_reference(host, a[2], &view);
            }
            84 | 104 => {
                use d2::metafile::Placement;
                let obj = self.canvas_value(host, a[0], I::D2dGdiMetafile)?;
                let Canvas::Metafile { file, .. } = obj.as_ref() else {
                    return Err(Error::INVALID_ARGUMENT);
                };
                let placement = if slot == 84 {
                    Placement::Offset((a[1] != 0).then(|| floats(host, a[1])).transpose()?)
                } else {
                    Placement::Rectangles {
                        destination: (a[1] != 0).then(|| floats(host, a[1])).transpose()?,
                        source: (a[2] != 0).then(|| floats(host, a[2])).transpose()?,
                    }
                };
                ctx.draw_gdi_metafile(file, placement);
            }
            59 | 63 | 65 | 70 | 71 | 83 | 87..=90 | 99 => {
                return self.context_effect_call(host, target, slot, a);
            }
            67 => {
                return self.canvas_output(
                    host,
                    a[0],
                    Canvas::Commands {
                        factory: target.device.factory()?.clone(),
                        list: Rc::new(ctx.device().create_command_list()),
                    },
                );
            }
            106 => {
                return self.canvas_output(
                    host,
                    a[0],
                    Canvas::Sprites {
                        factory: target.device.factory()?.clone(),
                        batch: ctx.device().create_sprite_batch(),
                    },
                );
            }
            108 => {
                return self.canvas_output(
                    host,
                    a[0],
                    Canvas::SvgStyle {
                        factory: target.device.factory()?.clone(),
                        style: RefCell::new(ctx.device().create_svg_glyph_style()),
                    },
                );
            }
            111 => return self.draw_bitmap_run(host, ctx, a),
            112 => return self.draw_svg_run(host, ctx, a),
            113 | 114 => return self.glyph_image(host, target, slot, a),
            107 => return self.draw_sprites(host, ctx, a),
            100 => return self.dxgi_image_source(host, target, a),
            105 => return self.transformed_image_source(host, target, a),
            98 => return self.context_image_source(host, target, a),
            97 | 101 | 103 => return self.context_gradient_mesh(host, target, slot, a),
            95 | 96 | 102 => return self.context_ink(host, target, slot, a),
            92 | 93 => {
                let out = if slot == 92 { a[2] } else { a[4] };
                memory::validate_output(host, out, memory::pointer_bytes(host))?;
                let geometry = self.geometry(host, a[0])?;
                let realization = if slot == 92 {
                    ctx.device()
                        .create_filled_geometry_realization(&geometry, f(1))?
                } else {
                    let style = self.stroke_style(host, a[3])?;
                    ctx.device().create_stroked_geometry_realization(
                        &geometry,
                        f(1),
                        f(2),
                        style.as_ref(),
                    )?
                };
                return self.canvas_output(
                    host,
                    out,
                    Canvas::Realization {
                        factory: target.device.factory()?.clone(),
                        realization,
                    },
                );
            }
            94 => {
                let object = self.canvas_value(host, a[0], I::D2dGeometryRealization)?;
                let Canvas::Realization { realization, .. } = object.as_ref() else {
                    return Err(NO_INTERFACE);
                };
                ctx.draw_geometry_realization(realization, &self.brush(host, a[1])?);
            }
            68 => return Ok(format(a.u32(0)).is_ok().into()),
            69 => return Ok(matches!(a.u32(0), 1 | 4).into()),
            73 => return self.canvas_reference(host, a[0], &target.device),
            74 => {
                let view = if a[0] == 0 {
                    None
                } else {
                    Some(self.canvas_value(host, a[0], I::D2dImage)?)
                };
                if let Some(Canvas::Commands { list, .. }) = view.as_deref() {
                    match ctx.set_command_target(list) {
                        Ok(()) => target.view = view,
                        Err(error) => ctx.fail(error),
                    }
                    return Ok(0);
                }
                if let Some(value) = &view
                    && !matches!(value.as_ref(),Canvas::Bitmap{bitmap,..} if bitmap.options() & Bitmap::TARGET != 0)
                {
                    ctx.fail(d2::Error::INVALID_TARGET);
                    return Ok(0);
                }
                let bitmap = view.as_deref().map(Canvas::bitmap).transpose()?;
                ctx.set_target(bitmap);
                if match (ctx.target(), bitmap) {
                    (Some(actual), Some(requested)) => actual.same_object(requested),
                    (None, None) => ctx.command_target().is_none(),
                    _ => false,
                } {
                    target.view = view
                }
            }
            75 => {
                return self.output_optional(
                    host,
                    a[0],
                    target.view.as_ref().cloned().map(Object::Canvas),
                    I::D2dImage,
                );
            }
            76 => {
                let [buffer_precision, x, y] = words(host, a[0])?;
                ctx.set_rendering_controls(d2::RenderingControls {
                    buffer_precision,
                    tile_size: [x, y],
                });
            }
            77 => {
                let d2::RenderingControls {
                    buffer_precision,
                    tile_size: [x, y],
                } = ctx.rendering_controls();
                return memory::bytes(
                    host,
                    a[0],
                    [buffer_precision, x, y]
                        .map(u32::to_le_bytes)
                        .as_flattened(),
                );
            }
            78 => ctx.set_primitive_blend(state::blend(a.u32(0))?),
            79 => return Ok(state::blend_code(ctx.state().blend)?.into()),
            80 => ctx.set_unit_mode(state::units(a.u32(0))?),
            81 => return Ok(ctx.state().units as u64),
            _ => return Err(NOT_IMPLEMENTED),
        }
        Ok(0)
    }
}
