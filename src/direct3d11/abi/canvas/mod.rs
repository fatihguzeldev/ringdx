//! Direct2D and DirectWrite share the calling process and its COM identity table.
//! Native objects own their resource domains. Only this adapter handles guest memory.
use super::{
    Error, Host, Interface as I, NO_INTERFACE, NOT_IMPLEMENTED, Object, POINTER, Process, Result,
    Value, Write,
    memory::{self, Arguments},
};
use crate::{direct2d as d2, directwrite as dw, graphics::Renderer};
use dw::RemoteFace as _;
use std::{cell::RefCell, rc::Rc};
mod analysis;
mod axes;
mod color;
mod drawing;
mod effects;
mod fallback;
mod files;
mod fonts;
mod gdi;
mod geometry;
mod gradient;
mod layout;
mod owned;
mod paint;
mod print;
mod remote;
mod sets;
mod stroke;
mod svg;
mod tables;

impl From<dw::Error> for Error {
    fn from(error: dw::Error) -> Self {
        Self(error.0)
    }
}
impl From<d2::Error> for Error {
    fn from(error: d2::Error) -> Self {
        Self(error.0)
    }
}

#[derive(Default)]
pub(super) struct Bindings {
    fonts: dw::Factories,
    pub(super) tables: tables::Tables,
    pub(super) bitmap_maps: std::collections::HashMap<u64, d2::MappedBitmap>,
    shared: Option<Rc<Canvas>>,
}

#[derive(Clone)]
pub(super) struct DrawingProfile {
    lock: Rc<super::super::threading::ThreadState>,
    factory: I,
    device: I,
    context: I,
}

impl DrawingProfile {
    fn capture(host: &mut impl Host) -> Self {
        let images = host.d2d_image_services();
        if images && host.d2d_svg_streams().is_some() {
            Self {
                lock: Default::default(),
                factory: I::D2dFactory8,
                device: I::D2dDevice7,
                context: I::D2dDeviceContext7,
            }
        } else if images {
            Self {
                lock: Default::default(),
                factory: I::D2dFactory5,
                device: I::D2dDevice4,
                context: I::D2dDeviceContext4,
            }
        } else {
            Self {
                lock: Default::default(),
                factory: I::D2dFactory2,
                device: I::D2dDevice1,
                context: I::D2dDeviceContext1,
            }
        }
    }
}

pub(super) enum Canvas {
    Drawing(d2::Factory, DrawingProfile),
    SvgDocument(Rc<svg::Document>),
    SvgAttribute(Rc<svg::Attribute>),
    SvgElement(Rc<svg::Document>, usize, Rc<()>),
    State {
        factory: Rc<Canvas>,
        block: d2::StateBlock,
        params: RefCell<Option<Rc<Canvas>>>,
    },
    Layers(color::Layers),
    Numbers(dw::NumberSubstitution, String),
    Analyzer(dw::TextAnalyzer),
    Params(dw::RenderingParams),
    Analysis(dw::GlyphRunAnalysis, dw::TextureType, bool),
    Mesh {
        factory: Rc<Canvas>,
        mesh: d2::geometry::DeviceMesh,
    },
    Tessellation(RefCell<d2::geometry::TessellationSink>, Rc<Canvas>),
    Geometry {
        factory: Rc<Canvas>,
        geometry: d2::geometry::Geometry,
        shape: geometry::Shape,
    },
    Stroke {
        factory: Rc<Canvas>,
        style: d2::geometry::StrokeStyle,
    },
    Sink(RefCell<d2::geometry::GeometrySink>, Rc<Canvas>),
    DrawingDevice {
        profile: DrawingProfile,
        factory: Rc<Canvas>,
        d3d: super::Device,
        device: d2::Device,
    },
    TransformedImageSource {
        factory: Rc<Canvas>,
        original: Rc<Canvas>,
        view: d2::ImageView,
    },
    ImageSource {
        factory: Rc<Canvas>,
        source: d2::ImageSource,
    },
    LookupTable3D {
        factory: Rc<Canvas>,
        table: d2::LookupTable3D,
    },
    SvgStyle {
        factory: Rc<Canvas>,
        style: RefCell<d2::SvgGlyphStyle>,
    },
    Metafile {
        factory: Rc<Canvas>,
        file: d2::metafile::Metafile,
    },
    GradientMesh {
        factory: Rc<Canvas>,
        mesh: d2::gradient_mesh::GradientMesh,
    },
    Sprites {
        factory: Rc<Canvas>,
        batch: d2::sprites::SpriteBatch,
    },
    Ink {
        factory: Rc<Canvas>,
        ink: d2::ink::Ink,
    },
    InkStyle {
        factory: Rc<Canvas>,
        style: d2::ink::InkStyle,
    },
    Realization {
        factory: Rc<Canvas>,
        realization: d2::GeometryRealization,
    },
    Target(Box<RefCell<drawing::Target>>, I),
    BitmapTarget(Box<RefCell<drawing::Target>>),
    Layer {
        factory: Rc<Canvas>,
        layer: d2::Layer,
    },
    Print(print::Control),
    Commands {
        factory: Rc<Canvas>,
        list: Rc<d2::CommandList>,
    },
    Bitmap {
        factory: Rc<Canvas>,
        bitmap: d2::Bitmap,
    },
    Color {
        factory: Rc<Canvas>,
        context: d2::ColorContext,
    },
    Properties {
        factory: Rc<Canvas>,
        properties: d2::effects::Metadata,
    },
    Effect {
        factory: Rc<Canvas>,
        effect: d2::effects::Effect,
    },
    Output {
        factory: Rc<Canvas>,
        effect: d2::effects::Effect,
    },
    Stops {
        factory: Rc<Canvas>,
        stops: d2::GradientStops,
    },
    Brush {
        factory: Rc<Canvas>,
        brush: d2::Brush,
    },
    Ellipsis(Box<layout::Ellipsis>),
    Format(Box<RefCell<dw::TextFormat>>, RefCell<layout::Objects>),
    Layout(RefCell<Rc<dw::TextLayout>>, RefCell<layout::Objects>),
    Typography(RefCell<dw::Typography>),
    Writing(dw::Factory, Rc<Canvas>, Rc<Canvas>),
    Gdi(dw::Factory),
    GdiBitmap(RefCell<gdi::Bitmap>),
    Downloads(sets::Queue),
    Reference(dw::FontFace),
    FontResource(dw::FontResource),
    Set(dw::FontSet),
    SetBuilder(RefCell<dw::FontSetBuilder>),
    StringList(Vec<(String, String)>),
    Fallback(dw::FontFallback),
    Builder(RefCell<fallback::Builder>),
    Collection(dw::FontCollection),
    Family {
        collection: Rc<Canvas>,
        index: usize,
    },
    List {
        family: Rc<Canvas>,
        list: dw::FontSet,
    },
    Font {
        family: Rc<Canvas>,
        font: dw::Font,
    },
    Strings(dw::LocalizedStrings),
    File(dw::FontFile),
    Memory(Rc<owned::Loader>),
    Http(Rc<remote::Loader>),
    RemoteFile(Rc<remote::Loader>, Rc<remote::Record>),
    RemoteStream(Rc<remote::Record>),
    RemoteReference(remote::Reference),
    Async(Rc<remote::Download>),
    Loader(dw::FontFile),
    Stream(dw::FontFile),
    Face(dw::FontFace),
    PaintReader(RefCell<dw::paint::Reader>),
}

impl Canvas {
    pub(super) fn drawing_lock(&self) -> Option<Rc<super::super::threading::ThreadState>> {
        match self {
            Self::Drawing(_, profile) | Self::DrawingDevice { profile, .. } => {
                Some(profile.lock.clone())
            }
            Self::Target(t, _) | Self::BitmapTarget(t) => {
                t.try_borrow().ok()?.device.drawing_lock()
            }
            Self::Sink(_, owner) | Self::Tessellation(_, owner) => owner.drawing_lock(),
            Self::SvgDocument(doc) | Self::SvgElement(doc, ..) => doc.factory.drawing_lock(),
            Self::SvgAttribute(attr) => attr.factory.drawing_lock(),
            _ => self.factory().ok()?.drawing_lock(),
        }
    }
    pub(super) fn drawing_device(&self) -> Option<crate::dxgi::Device> {
        // The factory lock spans devices. A loss only wakes waiters whose
        // receiver belongs to that particular device generation.
        let device = match self {
            Self::DrawingDevice { device, .. } => device,
            Self::Target(t, _) | Self::BitmapTarget(t) => {
                return t.try_borrow().ok()?.device.drawing_device();
            }
            Self::Tessellation(_, mesh) => return mesh.drawing_device(),
            Self::Bitmap { bitmap, .. } => bitmap.device(),
            Self::Mesh { mesh, .. } => mesh.device(),
            Self::Brush { brush, .. } => brush.device(),
            Self::Layer { layer, .. } => layer.device(),
            Self::Stops { stops, .. } => stops.device(),
            Self::Commands { list, .. } => list.device(),
            Self::Effect { effect, .. } | Self::Output { effect, .. } => effect.device(),
            Self::TransformedImageSource { view, .. } => view.source().device(),
            Self::ImageSource { source, .. } => source.device(),
            Self::LookupTable3D { table, .. } => table.device(),
            Self::GradientMesh { mesh, .. } => mesh.device(),
            Self::Realization { realization, .. } => realization.device(),
            Self::Color { context, .. } => context.device(),
            Self::Sprites { batch, .. } => batch.device(),
            Self::Ink { ink, .. } => ink.device(),
            Self::InkStyle { style, .. } => style.device(),
            Self::SvgStyle { style, .. } => {
                return Some(style.try_borrow().ok()?.device().dxgi_device().clone());
            }
            Self::SvgDocument(doc) | Self::SvgElement(doc, ..) => return doc.device(),
            Self::SvgAttribute(attr) => return attr.owner()?.0.device(),
            _ => return None,
        };
        Some(device.dxgi_device().clone())
    }
    pub(super) fn multithread(&self, thread: u64, slot: u32) -> Result<u64> {
        let Self::Drawing(factory, profile) = self else {
            return Err(NO_INTERFACE);
        };
        let protected = factory.kind() == d2::FactoryType::MultiThreaded;
        match slot {
            3 => return Ok(protected.into()),
            4 if protected => profile.lock.enter(thread)?,
            5 if protected => profile.lock.leave(thread)?,
            4 | 5 => (),
            _ => return Err(NO_INTERFACE),
        }
        Ok(0)
    }
    pub(super) fn native_owner(self: &Rc<Self>) -> super::WeakNative {
        match self.as_ref() {
            Self::SvgAttribute(attr) => super::weak_native(attr),
            Self::SvgDocument(doc) => super::weak_native(doc),
            Self::SvgElement(_, _, token) => super::weak_native(token),
            Self::Fallback(f) => f.weak_native(),
            Self::Set(set) => set.weak_native(),
            Self::Collection(c) => c.weak_native(),
            Self::Http(loader) => super::weak_native(loader),
            Self::RemoteFile(_, record) | Self::RemoteStream(record) => super::weak_native(record),
            Self::Memory(loader) => super::weak_native(loader),
            Self::File(f) | Self::Loader(f) => f.weak_native(),
            Self::Brush { brush, .. } => brush.weak_native(),
            Self::Commands { list, .. } => super::weak_native(list),
            Self::Bitmap { bitmap, .. } => bitmap.weak_native(),
            Self::Stops { stops, .. } => stops.weak_native(),
            Self::Effect { effect, .. } | Self::Output { effect, .. } => effect.weak_native(),
            Self::LookupTable3D { table, .. } => table.weak_native(),
            Self::Color { context, .. } => context.weak_native(),
            _ => super::weak_native(self),
        }
    }

    pub(super) fn primary(&self) -> I {
        match self {
            Self::SvgAttribute(attr) => attr.interface(),
            Self::SvgDocument(_) => I::D2dSvgDocument,
            Self::SvgElement(..) => I::D2dSvgElement,
            Self::Numbers(..) => I::WriteNumberSubstitution,
            Self::Analyzer(_) => I::WriteTextAnalyzer2,
            Self::Params(_) => I::WriteRenderingParams3,
            Self::Analysis(..) => I::WriteGlyphRunAnalysis,
            Self::Ellipsis(_) => I::WriteInlineObject,
            Self::Format(..) => I::WriteTextFormat3,
            Self::Layout(..) => I::WriteTextLayout4,
            Self::Typography(_) => I::WriteTypography,
            Self::DrawingDevice { profile, .. } => profile.device,
            Self::TransformedImageSource { .. } => I::D2dTransformedImageSource,
            Self::ImageSource { source, .. } if source.dxgi_properties().is_some() => {
                I::D2dImageSource
            }
            Self::ImageSource { .. } => I::D2dImageSourceFromWic,
            Self::LookupTable3D { .. } => I::D2dLookupTable3D,
            Self::SvgStyle { .. } => I::D2dSvgGlyphStyle,
            Self::Metafile { .. } => I::D2dGdiMetafile1,
            Self::GradientMesh { .. } => I::D2dGradientMesh,
            Self::Sprites { .. } => I::D2dSpriteBatch,
            Self::Ink { .. } => I::D2dInk,
            Self::InkStyle { .. } => I::D2dInkStyle,
            Self::Realization { .. } => I::D2dGeometryRealization,
            Self::State { .. } => I::D2dDrawingStateBlock1,
            Self::Target(_, interface) => *interface,
            Self::BitmapTarget(_) => I::D2dBitmapRenderTarget,
            Self::Layer { .. } => I::D2dLayer,
            Self::Print(_) => I::D2dPrintControl,
            Self::Commands { .. } => I::D2dCommandList,
            Self::Color { factory, .. } if factory.primary().derives(I::D2dFactory5) => {
                I::D2dColorContext1
            }
            Self::Color { .. } => I::D2dColorContext,
            Self::Properties { .. } => I::D2dProperties,
            Self::Effect { .. } => I::D2dEffect,
            Self::Output { .. } => I::D2dImage,
            Self::Bitmap { bitmap, .. } if bitmap.is_glyph_image() => I::D2dImage,
            Self::Bitmap { .. } => I::D2dBitmap1,
            Self::Stops { .. } => I::D2dGradientStopCollection1,
            Self::Brush { brush, .. } if brush.linear_gradient().is_some() => {
                I::D2dLinearGradientBrush
            }
            Self::Brush { brush, .. } if brush.radial_gradient().is_some() => {
                I::D2dRadialGradientBrush
            }
            Self::Brush { brush, .. } if brush.is_bitmap_brush() => I::D2dBitmapBrush1,
            Self::Brush { brush, .. } if brush.image_properties().is_some() => I::D2dImageBrush,
            Self::Brush { .. } => I::D2dSolidColorBrush,
            Self::Mesh { .. } => I::D2dMesh,
            Self::Tessellation(..) => I::D2dTessellationSink,
            Self::Geometry { shape, .. } => shape.interface(),
            Self::Stroke { .. } => I::D2dStrokeStyle1,
            Self::Sink(..) => I::D2dGeometrySink,
            Self::Drawing(_, profile) => profile.factory,
            Self::Layers(_) => I::WriteColorGlyphRunEnumerator1,
            Self::Gdi(_) => I::WriteGdiInterop1,
            Self::GdiBitmap(_) => I::WriteBitmapRenderTarget1,
            Self::Writing(..) => I::WriteFactory8,
            Self::Downloads(_) => I::WriteFontDownloadQueue,
            Self::Reference(_) => I::WriteFontFaceReference1,
            Self::FontResource(_) => I::WriteFontResource,
            Self::Set(_) => I::WriteFontSet4,
            Self::SetBuilder(_) => I::WriteFontSetBuilder2,
            Self::StringList(_) => I::WriteStringList,
            Self::Fallback(_) => I::WriteFontFallback1,
            Self::Builder(_) => I::WriteFontFallbackBuilder,
            Self::Collection(_) => I::WriteFontCollection3,
            Self::Family { .. } => I::WriteFontFamily2,
            Self::List { .. } => I::WriteFontList2,
            Self::Font { .. } => I::WriteFont3,
            Self::Strings(_) => I::WriteLocalizedStrings,
            Self::Http(_) => I::WriteRemoteFontFileLoader,
            Self::RemoteFile(..) => I::WriteFontFile,
            Self::RemoteStream(_) => I::WriteRemoteFontFileStream,
            Self::RemoteReference(_) => I::WriteFontFaceReference1,
            Self::Async(_) => I::WriteAsyncResult,
            Self::Memory(_) => I::WriteInMemoryFontFileLoader,
            Self::File(_) => I::WriteFontFile,
            Self::Loader(_) => I::WriteFontFileLoader,
            Self::Stream(_) => I::WriteFontFileStream,
            Self::Face(_) => I::WriteFontFace7,
            Self::PaintReader(_) => I::WritePaintReader,
        }
    }
}

fn words<const N: usize>(host: &impl Host, address: u64) -> Result<[u32; N]> {
    const { assert!(N <= 20) }
    let mut bytes = [0; 80];
    memory::span(host, address, N * 4)?;
    host.read(address, &mut bytes[..N * 4])?;
    Ok(std::array::from_fn(|i| memory::at_u32(&bytes, i * 4)))
}

pub(super) fn floats<const N: usize>(host: &impl Host, address: u64) -> Result<[f32; N]> {
    Ok(words(host, address)?.map(f32::from_bits))
}
pub(super) fn coons_interior(host: &mut impl Host, words: &[u64]) -> Result<u64> {
    // The caller can reuse the input locations for output. Read all controls
    // before validating and publishing the four interior points together.
    let mut points = [[0.; 2]; 12];
    for (i, point) in points.iter_mut().enumerate() {
        *point = floats(host, words[i])?;
    }
    let inner = d2::gradient_mesh::coons_interior(points).map(|p| p.map(f32::to_le_bytes));
    analysis::publish::<4>(
        host,
        std::array::from_fn(|i| (words[12 + i], inner[i].as_flattened())),
    )
}

pub(super) fn point(bits: u64) -> [f32; 2] {
    [bits as u32, (bits >> 32) as u32].map(f32::from_bits)
}

fn pair(host: &mut impl Host, x: u64, y: u64, values: [u32; 2]) -> Result<u64> {
    memory::validate_output_pair(host, (x, 4), (y, 4))?;
    host.publish(&[
        Write {
            address: x,
            value: Value::Bytes(&values[0].to_le_bytes()),
        },
        Write {
            address: y,
            value: Value::Bytes(&values[1].to_le_bytes()),
        },
    ])?;
    Ok(0)
}

impl Process {
    /// Publish a new host font snapshot without changing existing collection views.
    pub fn refresh_system_fonts(&mut self, fonts: dw::FontCollection) {
        self.canvas.fonts.refresh(fonts)
    }

    fn canvas_value(&self, host: &impl Host, address: u64, interface: I) -> Result<Rc<Canvas>> {
        match self.get(host, address, interface)? {
            Object::Canvas(value) => Ok(value),
            _ => Err(Error::INVALID_ARGUMENT),
        }
    }
    fn canvas_reference(
        &mut self,
        host: &mut impl Host,
        out: u64,
        value: &Rc<Canvas>,
    ) -> Result<u64> {
        self.output(host, out, Object::Canvas(value.clone()), value.primary())?;
        Ok(0)
    }
    fn canvas_output(&mut self, host: &mut impl Host, out: u64, value: Canvas) -> Result<u64> {
        let interface = value.primary();
        self.output(host, out, Object::Canvas(Rc::new(value)), interface)?;
        Ok(0)
    }

    pub(super) fn canvas_factory(
        &mut self,
        host: &mut impl Host,
        writing: bool,
        kind: u32,
        iid: u64,
        options: u64,
        out: u64,
    ) -> Result<u64> {
        memory::validate_output(host, out, memory::pointer_bytes(host))?;
        let requested = I::from_iid(&memory::read(host, iid)?);
        let drawing = (!writing).then(|| DrawingProfile::capture(host));
        let primary = drawing
            .as_ref()
            .map_or(I::WriteFactory8, |profile| profile.factory);
        let Some(requested) = requested.filter(|iid| primary.derives(*iid)) else {
            self.output_optional(host, out, None, I::Unknown)?;
            return Err(NO_INTERFACE);
        };
        let value = if let Some(profile) = drawing {
            if options != 0 && u32::from_le_bytes(memory::read(host, options)?) > 3 {
                return Err(Error::INVALID_ARGUMENT);
            }
            let kind = match kind {
                0 => d2::FactoryType::SingleThreaded,
                1 => d2::FactoryType::MultiThreaded,
                _ => return Err(Error::INVALID_ARGUMENT),
            };
            Rc::new(Canvas::Drawing(
                d2::Factory::new(kind, host.d2d_desktop_dpi()?)?,
                profile,
            ))
        } else {
            let kind = match kind {
                0 => dw::FactoryType::Shared,
                1 => dw::FactoryType::Isolated,
                _ => return Err(Error::INVALID_ARGUMENT),
            };
            let factory = self.canvas.fonts.create_factory(kind, &dw::FACTORY_IID)?;
            let create = || {
                Rc::new(Canvas::Writing(
                    factory.clone(),
                    Rc::new(Canvas::Downloads(Default::default())),
                    Rc::new(Canvas::Gdi(factory)),
                ))
            };
            if kind == dw::FactoryType::Shared {
                self.canvas.shared.get_or_insert_with(create).clone()
            } else {
                create()
            }
        };
        self.output(host, out, Object::Canvas(value), requested)?;
        Ok(0)
    }

    pub(super) async fn canvas_method(
        &mut self,
        host: &mut impl Host,
        renderer: &mut impl Renderer,
        id: u64,
        value: Rc<Canvas>,
        slot: u32,
        args: Arguments<'_>,
    ) -> Result<u64> {
        let signature = value.primary().signature(slot).ok_or(NO_INTERFACE)?;
        args.count(usize::from(signature.args) - 1)?;
        match value.as_ref() {
            Canvas::SvgAttribute(attr) => self.svg_attribute_call(host, attr, slot, args),
            Canvas::SvgDocument(doc) => self.svg_document_call(host, doc, slot, args),
            Canvas::SvgElement(doc, index, _) => {
                self.svg_element_call(host, doc, *index, slot, args)
            }
            Canvas::Mesh { factory, mesh } => match slot {
                3 => self.canvas_reference(host, args[0], factory),
                4 => {
                    memory::validate_output(host, args[0], memory::pointer_bytes(host))?;
                    self.canvas_output(
                        host,
                        args[0],
                        Canvas::Tessellation(RefCell::new(mesh.open()?), value.clone()),
                    )
                }
                _ => Err(NOT_IMPLEMENTED),
            },
            Canvas::Tessellation(sink, _) => geometry::tessellation_call(host, sink, slot, args),
            Canvas::Geometry { .. } => self.geometry_call(host, &value, slot, args),
            Canvas::Stroke { factory, style } => self.stroke_call(host, factory, style, slot, args),
            Canvas::Sink(s, _) => geometry::sink_call(host, s, slot, args),
            Canvas::Drawing(factory, _) => match slot {
                12 | 20 => self.create_state_block(host, &value, slot, args),
                11 | 18 => self.create_stroke(host, &value, slot, args),
                5..=10 | 19 => self.create_shape(host, &value, slot, args),
                3 => {
                    factory.reload_system_metrics(host.d2d_desktop_dpi()?)?;
                    Ok(0)
                }
                4 => pair(
                    host,
                    args[0],
                    args[1],
                    factory.desktop_dpi().map(f32::to_bits),
                ),
                14 | 16 => self.create_output_target(host, renderer, &value, slot, args),
                15 => {
                    let [kind, fmt, mode, x, y, usage, level] = words(host, args[1])?;
                    if kind > 2 || usage != 0 || level != 0 {
                        return Err(d2::Error::UNSUPPORTED.into());
                    }
                    self.drawing_device(
                        host,
                        renderer,
                        &value,
                        args[0],
                        Some([fmt, mode, x, y]),
                        args[2],
                    )
                }
                21 => {
                    memory::validate_output(host, args[1], memory::pointer_bytes(host))?;
                    if args[0] == 0 {
                        return Err(POINTER);
                    }
                    let file = factory.create_gdi_metafile(host.d2d_gdi_metafile(args[0])?)?;
                    self.canvas_output(
                        host,
                        args[1],
                        Canvas::Metafile {
                            factory: value.clone(),
                            file,
                        },
                    )
                }
                25 | 26 => self.effect_registry(host, &value, slot, args),
                17 | 27..=33 => self.drawing_device(host, renderer, &value, args[0], None, args[1]),
                _ => Err(NOT_IMPLEMENTED),
            },
            Canvas::Downloads(q) => q.call(host, id, slot, args),
            Canvas::Reference(face) => self.reference_call(host, face, slot, args),
            Canvas::Collection(c) if slot == 13 => c
                .generation()
                .map_or(Ok(0), |g| g.event(|| host.dwrite_download_event())),
            Canvas::Set(s) if slot == 26 => s
                .generation()
                .map_or(Ok(0), |g| g.event(|| host.dwrite_download_event())),
            Canvas::Set(_) | Canvas::SetBuilder(_) | Canvas::StringList(_) => {
                self.set_call(host, value.as_ref(), slot, args)
            }
            Canvas::Gdi(factory) => self.gdi_call(host, factory, slot, args),
            Canvas::GdiBitmap(target) => self.bitmap_dc_call(host, target, slot, args),
            Canvas::Writing(factory, queue, gdi) => match slot {
                17 => self.canvas_reference(host, args[0], gdi),
                31 => self.run_analysis(host, slot, args),
                32 => self.rendering_params(host, slot, args),
                43 => self.create_set(host, factory, queue, 36, args),
                44 => self.canvas_output(host, args[0], Canvas::Memory(Rc::default())),
                45 => self.http_loader(host, args),
                46 | 47 => self.container_call(host, slot, args),
                55 | 56 => self.create_set(host, factory, queue, slot - 5, args),
                33..=37 | 48..=53 => self.create_set(host, factory, queue, slot, args),
                39 => self.canvas_reference(host, args[0], queue),
                3 | 38 => {
                    let out = usize::from(slot == 38);
                    memory::validate_output(host, args[out], memory::pointer_bytes(host))?;
                    if let Some(fonts) = host.dwrite_system_fonts(args.u32(out + 1) != 0)? {
                        self.refresh_system_fonts(fonts);
                    }
                    self.canvas_output(
                        host,
                        args[out],
                        Canvas::Collection(factory.system_collection()),
                    )
                }
                4..=9 | 13 | 14 => self.create_file(host, factory, slot, args),
                26 | 27 => self.create_fallback(host, factory, slot, args[0]),
                28 | 40 | 57 => self.translate_color(host, slot, args),
                41 | 42 => self.glyph_origins(host, slot, args),
                22 => self.create_substitution(host, args),
                21 => self.canvas_output(host, args[0], Canvas::Analyzer(factory.text_analyzer())),
                23 | 30 => self.run_analysis(host, slot, args),
                10..=12 | 25 | 29 => self.rendering_params(host, slot, args),
                24 => {
                    let collection = host.dwrite_eudc_fonts(args.u32(1) != 0)?;
                    self.canvas_output(host, args[0], Canvas::Collection(collection))
                }
                15 | 16 | 18..=20 | 54 => self.create_text(host, factory, slot, args),
                _ => Err(NOT_IMPLEMENTED),
            },
            Canvas::Fallback(f) => self.map_characters(host, f, slot, args),
            Canvas::Builder(b) => self.builder_call(host, b, slot, args),
            Canvas::Http(loader) => self.http_call(host, loader, slot, args),
            Canvas::RemoteFile(loader, record) => {
                self.remote_file(host, id, loader, record, slot, args)
            }
            Canvas::RemoteStream(record) => self.remote_stream(host, id, record, slot, args),
            Canvas::RemoteReference(r) => self.remote_reference(host, r, slot, args),
            Canvas::Async(download) => download.call(host, slot),
            Canvas::Memory(loader) => self.memory_call(host, loader, slot, args),
            Canvas::File(_) | Canvas::Loader(_) | Canvas::Stream(_) => {
                self.file_call(host, id, value.as_ref(), slot, args)
            }
            Canvas::FontResource(resource) => self.resource_call(host, resource, slot, args),
            Canvas::PaintReader(reader) => paint::reader_call(host, reader, slot, args),
            Canvas::Face(face) if slot == 60 => Ok(face.paint_feature_level(args.u32(0)) as u64),
            Canvas::Face(face) if slot == 61 => {
                let reader = face.create_paint_reader(args.u32(0), paint::level(args.u32(1))?)?;
                self.canvas_output(host, args[2], Canvas::PaintReader(RefCell::new(reader)))
            }
            Canvas::Face(face) if slot >= 53 => self.face_axes_call(host, face, slot, args),
            Canvas::Face(face) if slot == 4 => self.face_files(host, face, args),
            Canvas::Face(face) if slot == 14 => self.glyph_outline(host, face, args),
            Canvas::Face(face) if slot == 12 => self.canvas.tables.borrow(host, id, face, args),
            Canvas::Face(face) if slot == 49 => {
                let formats = face.glyph_formats(args.u32(0) as u16, args.u32(1), args.u32(2))?;
                memory::bytes(host, args[3], &formats.to_le_bytes())
            }
            Canvas::Face(face) if slot == 50 => Ok(face.glyph_image_formats().into()),
            Canvas::Face(face) if slot == 51 => self.canvas.tables.image(host, id, face, args),
            Canvas::Face(_) if slot == 13 || slot == 52 => {
                self.canvas.tables.release(host, id, args[0], slot == 52);
                Ok(0)
            }
            Canvas::Layers(layers) => self.layer_call(host, id, layers, slot, args[0]),
            Canvas::Analyzer(analyzer) => self.shape_call(host, analyzer, slot, args),
            Canvas::Params(p) => Ok(match slot {
                3 => p.gamma.to_bits(),
                4 => p.enhanced_contrast.to_bits(),
                5 => p.clear_type_level.to_bits(),
                6 => p.pixel_geometry,
                7 if p.rendering_mode == 7 => 5,
                7 | 10 => p.rendering_mode,
                8 => p.grayscale_contrast.to_bits(),
                9 => p.grid_fit,
                _ => return Err(Error::INVALID_ARGUMENT),
            }
            .into()),
            Canvas::Analysis(_, texture, gdi) if slot == 5 => {
                let value = self.canvas_value(host, args[0], I::WriteRenderingParams)?;
                let Canvas::Params(p) = value.as_ref() else {
                    return Err(Error::INVALID_ARGUMENT);
                };
                let values = p.blend_params(*texture, *gdi).map(f32::to_le_bytes);
                analysis::publish(
                    host,
                    [
                        (args[1], &values[0]),
                        (args[2], &values[1]),
                        (args[3], &values[2]),
                    ],
                )
            }
            Canvas::Analysis(analysis, texture, _) => {
                analysis::alpha_texture(host, analysis, *texture, slot, args)
            }
            Canvas::Ellipsis(sign) => sign.call(host, slot, args),
            Canvas::Format(..) | Canvas::Layout(..) | Canvas::Typography(_) => {
                value.refresh_layout()?;
                self.layout_call(host, &value, slot, args)
            }
            Canvas::Properties { .. }
            | Canvas::Effect { .. }
            | Canvas::Output { .. }
            | Canvas::Color { .. } => self.effect_call(host, &value, slot, args),
            Canvas::Print(control) => self.print_call(host, control, slot, args),
            Canvas::Bitmap { bitmap, .. } if slot == 14 => {
                self.map_bitmap(host, renderer, id, bitmap, args).await
            }
            Canvas::Bitmap { .. } if slot == 15 => self.unmap_bitmap(host, id),
            Canvas::Target(target, I::D2dHwndRenderTarget | I::D2dDCRenderTarget) if slot >= 57 => {
                target
                    .try_borrow_mut()
                    .map_err(|_| Error::INVALID_CALL)?
                    .output_call(host, renderer, slot, args)
            }
            Canvas::Target(target, I::D2dHwndRenderTarget | I::D2dDCRenderTarget) if slot == 49 => {
                self.drawing_call(host, renderer, &value, slot, args)?;
                let output = target.borrow().output()?;
                output.present(host, renderer).await
            }
            Canvas::DrawingDevice { .. }
            | Canvas::State { .. }
            | Canvas::TransformedImageSource { .. }
            | Canvas::ImageSource { .. }
            | Canvas::LookupTable3D { .. }
            | Canvas::SvgStyle { .. }
            | Canvas::Metafile { .. }
            | Canvas::GradientMesh { .. }
            | Canvas::Sprites { .. }
            | Canvas::Ink { .. }
            | Canvas::InkStyle { .. }
            | Canvas::Realization { .. }
            | Canvas::Target(..)
            | Canvas::BitmapTarget(_)
            | Canvas::Layer { .. }
            | Canvas::Commands { .. }
            | Canvas::Bitmap { .. }
            | Canvas::Stops { .. }
            | Canvas::Brush { .. } => self.drawing_call(host, renderer, &value, slot, args),
            _ => self.font_call(host, &value, slot, args),
        }
    }
}
