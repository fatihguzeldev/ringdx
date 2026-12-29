//! Command streams own transient parameters and immutable paint snapshots.
//! Bitmap content stays live until replay actually reads the resource.
use super::*;
use crate::directwrite::GlyphRun;
use std::cell::RefCell;

#[derive(Clone)]
pub enum Command {
    Transform(Matrix),
    Tags([u64; 2]),
    Blend(PrimitiveBlend),
    BlendImage(BlendSource, u32, Option<Point>, Option<Rect>, Interpolation),
    Antialias(Antialias),
    TextAntialias(TextAntialias),
    UnitMode(UnitMode),
    TextRenderingParams(Option<crate::directwrite::RenderingParams>),
    PushClip(Rect, Antialias),
    PopClip,
    PushLayer(Rect, f32),
    PushLayerWith(LayerParameters, Option<Layer>, LayerOptions),
    PopLayer,
    Clear(Color),
    Fill(Rect, Point, Brush),
    Geometry(geometry::Geometry, Brush),
    Mesh(geometry::DeviceMesh, Brush),
    GradientMesh(gradient_mesh::GradientMesh),
    Metafile(metafile::Metafile, metafile::Placement),
    Ink(ink::Ink, Brush, Option<ink::InkStyle>),
    Sprites(sprites::SpriteBatch, u32, u32, Bitmap, Interpolation, bool),
    OpacityGeometry(geometry::Geometry, Brush, Brush),
    Stroke(
        geometry::Geometry,
        Brush,
        f32,
        Option<geometry::StrokeStyle>,
    ),
    ImageSource(ImageView, Point, Option<Rect>, Interpolation),
    Effect(effects::Effect, Point, Option<Rect>, Interpolation),
    ColorGlyphs(Point, Rc<GlyphRun>, Brush, u32),
    StyledColorGlyphs(Point, Rc<GlyphRun>, Brush, u32, Option<SvgGlyphStyle>, bool),
    SvgGlyphs(Point, Rc<GlyphRun>, SvgGlyphStyle, u32),
    BitmapGlyphs(
        Point,
        Rc<GlyphRun>,
        crate::directwrite::GlyphImageFormat,
        bool,
    ),
    Realization(GeometryRealization, Brush),
    Bitmap(Bitmap, Rect, Option<Rect>, f32, Interpolation),
    OpacityMask(Bitmap, Brush, Option<Rect>, Option<Rect>),
    Glyphs(Point, Rc<GlyphRun>, Brush),
}

impl Command {
    fn snapshot(&mut self, device: &Device) -> Result<()> {
        match self {
            Self::Fill(_, _, brush)
            | Self::Geometry(_, brush)
            | Self::Mesh(_, brush)
            | Self::Stroke(_, brush, ..)
            | Self::ColorGlyphs(_, _, brush, _)
            | Self::Realization(_, brush)
            | Self::Glyphs(_, _, brush) => {
                device.validate(brush.device())?;
                *brush = brush.snapshot();
            }
            Self::StyledColorGlyphs(_, _, brush, _, style, _) => {
                device.validate(brush.device())?;
                if let Some(style) = style {
                    device.validate(style.device())?;
                    *style = style.snapshot();
                }
                *brush = brush.snapshot();
            }
            Self::SvgGlyphs(_, _, style, _) => {
                device.validate(style.device())?;
                *style = style.snapshot();
            }
            Self::Metafile(file, placement) => {
                file.validate(device, *placement)?;
            }
            Self::GradientMesh(mesh) => device.validate(mesh.device())?,
            Self::Sprites(batch, start, count, bitmap, ..) => {
                device.validate(batch.device())?;
                device.validate(bitmap.device())?;
                if bitmap.options() & Bitmap::CANNOT_DRAW != 0 {
                    return Err(Error::BITMAP_CANNOT_DRAW);
                }
                *batch = batch.snapshot(*start, *count)?;
            }
            Self::Ink(ink, brush, style) => {
                device.validate(ink.device())?;
                device.validate(brush.device())?;
                if let Some(style) = style {
                    device.validate(style.device())?;
                    *style = device.create_ink_style(style.desc())?;
                }
                *ink = ink.snapshot()?;
                *brush = brush.snapshot();
            }
            Self::OpacityGeometry(_, brush, opacity) => {
                brush.validate_opacity_fill(device, opacity)?;
                *brush = brush.snapshot();
                *opacity = opacity.snapshot();
            }
            Self::PushLayerWith(params, ..) => {
                if let Some(brush) = &mut params.opacity_brush {
                    *brush = brush.snapshot();
                }
            }
            Self::BlendImage(image, ..) => image.validate(device)?,
            Self::ImageSource(image, ..) => device.validate(image.source().device())?,
            Self::Effect(e, ..) => device.validate(e.device())?,
            Self::Bitmap(b, ..) => device.validate(b.device())?,
            Self::OpacityMask(b, brush, ..) => {
                device.validate(b.device())?;
                device.validate(brush.device())?;
                *brush = brush.snapshot();
            }
            _ => {}
        }
        Ok(())
    }
}

pub trait CommandSink {
    fn begin_draw(&mut self) -> Result<()> {
        Ok(())
    }
    fn extended_blend(&self) -> bool {
        false
    }
    /// Highest ID2D1CommandSink revision implemented by this sink.
    fn revision(&self) -> u32 {
        u32::from(self.extended_blend())
    }
    fn command(&mut self, command: &Command) -> Result<()>;
    fn end_draw(&mut self) -> Result<()> {
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StreamError {
    pub index: usize,
    pub error: Error,
}

pub struct CommandList {
    device: Device,
    packets: RefCell<Packets>,
    closed: Cell<bool>,
    writing: Cell<bool>,
}

#[derive(Default)]
struct Packets {
    commands: Vec<Command>,
    stack: Vec<StackEntry>,
}

struct StackEntry {
    layer: bool,
    lease: Option<layer::Lease>,
}

// Like bitmap writers, this lease lasts until EndDraw, even across SetTarget.
pub(super) struct Writer(Rc<CommandList>);
impl Drop for Writer {
    fn drop(&mut self) {
        // A malformed list remains unpublishable, but may not pin layers.
        for entry in &mut self.0.packets.borrow_mut().stack {
            entry.lease = None;
        }
        self.0.writing.set(false);
    }
}

impl Device {
    pub fn create_command_list(&self) -> CommandList {
        CommandList {
            device: self.clone(),
            packets: RefCell::default(),
            closed: Cell::new(false),
            writing: Cell::new(false),
        }
    }
}
impl CommandList {
    pub(crate) fn device(&self) -> &Device {
        &self.device
    }

    pub(super) fn validate_source(&self, device: &Device) -> Result<()> {
        if !self.closed.get() {
            return Err(Error::WRONG_STATE);
        }
        device.validate(&self.device)
    }
    pub fn record(&mut self, command: Command) -> Result<()> {
        self.append(command)
    }
    fn append(&self, mut command: Command) -> Result<()> {
        if self.closed.get() {
            return Err(Error::WRONG_STATE);
        }
        let mut packets = self.packets.borrow_mut();
        packets
            .commands
            .try_reserve(1)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        match &command {
            Command::Geometry(g, _) | Command::OpacityGeometry(g, ..) | Command::Stroke(g, ..)
                if !g.factory().same_object(self.device.factory()) =>
            {
                return Err(Error::WRONG_FACTORY);
            }
            Command::Stroke(_, _, _, Some(s))
                if !s.factory().same_object(self.device.factory()) =>
            {
                return Err(Error::WRONG_FACTORY);
            }
            Command::Mesh(mesh, _) => {
                mesh.validate(&self.device)?;
            }
            Command::Realization(g, _) => self.device.validate(g.device())?,
            Command::PopLayer | Command::PopClip => {
                if packets.stack.last().map(|entry| entry.layer)
                    != Some(matches!(command, Command::PopLayer))
                {
                    return Err(Error::PUSH_POP_UNBALANCED);
                }
                packets.stack.pop();
            }
            Command::PushClip(..) | Command::PushLayer(..) | Command::PushLayerWith(..) => {
                packets
                    .stack
                    .try_reserve(1)
                    .map_err(|_| Error::OUT_OF_MEMORY)?;
                let lease = match &command {
                    Command::PushLayerWith(params, layer, _) => {
                        params.acquire(&self.device, layer.as_ref())?
                    }
                    Command::PushLayer(_, opacity) if !opacity.is_finite() => {
                        return Err(Error::INVALID_ARGUMENT);
                    }
                    _ => None,
                };
                packets.stack.push(StackEntry {
                    layer: !matches!(command, Command::PushClip(..)),
                    lease,
                });
            }
            _ => {}
        }
        command.snapshot(&self.device)?;
        packets.commands.push(command);
        Ok(())
    }

    fn balanced(&self) -> bool {
        self.packets.borrow().stack.is_empty()
    }
    pub(in crate::direct2d) fn close_metafile(&self) -> Result<()> {
        // A parser produces native drawing primitives. Reject a nested
        // metafile callback before replay can reenter the same parser.
        if self
            .packets
            .borrow()
            .commands
            .iter()
            .any(|cmd| matches!(cmd, Command::Metafile(..)))
        {
            return Err(Error::CYCLIC_GRAPH);
        }
        self.close()
    }
    pub fn close(&self) -> Result<()> {
        if self.closed.get() || self.writing.get() {
            return Err(Error::WRONG_STATE);
        }
        if !self.balanced() {
            return Err(Error::PUSH_POP_UNBALANCED);
        }
        self.closed.set(true);
        Ok(())
    }
    pub fn stream(
        &self,
        sink: &mut (impl CommandSink + ?Sized),
    ) -> std::result::Result<(), StreamError> {
        if !self.closed.get() {
            return Err(StreamError {
                index: 0,
                error: Error::WRONG_STATE,
            });
        }
        sink.begin_draw()
            .map_err(|error| StreamError { index: 0, error })?;
        let packets = self.packets.borrow();
        for (index, command) in packets.commands.iter().enumerate() {
            let required = match command {
                Command::BlendImage(..) => 5,
                Command::Blend(PrimitiveBlend::Max) => 4,
                Command::Sprites(..) => 3,
                Command::Metafile(_, metafile::Placement::Rectangles { .. })
                | Command::Ink(..)
                | Command::GradientMesh(..) => 2,
                Command::Blend(PrimitiveBlend::Min | PrimitiveBlend::Add) => 1,
                _ => 0,
            };
            if required > sink.revision() {
                return Err(StreamError {
                    index,
                    error: Error::UNSUPPORTED,
                });
            }
            // The sink may keep and mutate a brush. Never hand it the recorded one.
            let mut local = command.clone();
            local
                .snapshot(&self.device)
                .and_then(|()| sink.command(&local))
                .map_err(|error| StreamError { index, error })?;
        }
        sink.end_draw().map_err(|error| StreamError {
            index: packets.commands.len(),
            error,
        })
    }
}
impl RenderTarget {
    pub fn command_target(&self) -> Option<&Rc<CommandList>> {
        self.command_target.as_ref()
    }
    fn owns_commands(&self, list: &Rc<CommandList>) -> bool {
        self.recorders
            .last()
            .is_some_and(|w| Rc::ptr_eq(&w.0, list))
    }
    pub(super) fn command_stack_open(&self) -> bool {
        self.command_target
            .as_ref()
            .is_some_and(|list| self.owns_commands(list) && !list.balanced())
    }
    fn acquire_commands(&mut self, list: &Rc<CommandList>) -> Result<()> {
        list.packets
            .borrow_mut()
            .commands
            .try_reserve(5)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        if let Some(index) = self.recorders.iter().position(|w| Rc::ptr_eq(&w.0, list)) {
            let last = self.recorders.len() - 1;
            self.recorders.swap(index, last);
        } else {
            self.recorders
                .try_reserve(1)
                .map_err(|_| Error::OUT_OF_MEMORY)?;
            if !list.balanced() || list.writing.replace(true) {
                return Err(Error::WRONG_STATE);
            }
            self.recorders.push(Writer(list.clone()));
        }
        Ok(())
    }

    pub fn set_command_target(&mut self, list: &Rc<CommandList>) -> Result<()> {
        if self.command_stack_open() || !self.layers.is_empty() || !self.clips.is_empty() {
            return Err(Error::WRONG_STATE);
        }
        self.device.validate(&list.device)?;
        if list.closed.get() {
            return Err(Error::INVALID_TARGET);
        }
        if self.recording {
            self.acquire_commands(list)?;
        }
        self.command_target = Some(list.clone());
        self.current = None;
        self.bitmap = None;
        self.clip = [0.; 4];
        self.capture_state();
        Ok(())
    }

    pub(super) fn capture_state(&mut self) {
        let state = self.state;
        self.set_transform(state.transform);
        self.set_tags(state.tags);
        self.set_antialias_mode(state.antialias);
        self.set_text_antialias_mode(state.text_antialias);
        self.set_primitive_blend(state.blend);
        self.set_unit_mode(state.units);
        self.set_text_rendering_params(state.text_params);
    }
    pub(super) fn capture_setting(&mut self, command: impl FnOnce() -> Command) {
        if self.recording {
            self.capture(command);
        }
    }
    // High-level operations such as text layout decompose into capturable
    // primitives. Do not rasterize them or take bitmap leases at record time.
    pub(crate) fn drawing(&mut self) -> bool {
        if self.command_target.is_some() && self.recording {
            return self.failure.is_none();
        }
        self.active()
    }
    pub(crate) fn capture(&mut self, command: impl FnOnce() -> Command) -> bool {
        let Some(list) = &self.command_target else {
            return false;
        };
        if !self.recording || !self.owns_commands(list) {
            self.fail(Error::WRONG_STATE);
        } else if self.failure.is_none()
            && let Err(error) = list.append(command())
        {
            self.fail(error);
        }
        true
    }
    pub fn draw_command_list(&mut self, list: &CommandList) {
        self.draw_commands(list, [0.; 2], None)
    }
    pub(crate) fn draw_commands(
        &mut self,
        list: &CommandList,
        offset: Point,
        source: Option<Rect>,
    ) {
        if !self.drawing() {
            return;
        }
        if !list.closed.get() {
            return self.fail(Error::WRONG_STATE);
        }
        if let Err(e) = self.device.validate(&list.device) {
            return self.fail(e);
        }
        let state = self.state;
        let clips = self.clips.len();
        let layers = self.layers.len();
        let clip = self.clip;
        let [x, y] = offset;
        let [l, t, ..] = source.unwrap_or([0.; 4]);
        let base = Matrix::translation([x - l, y - t]).then(state.transform);
        self.set_transform(base);
        if let Some(rect) = source {
            self.push_axis_aligned_clip(rect, Antialias::Aliased);
        }
        for command in &list.packets.borrow().commands {
            match command {
                Command::Transform(m) => self.set_transform(m.then(base)),
                Command::Tags(tags) => self.set_tags(*tags),
                Command::Blend(mode) => self.set_primitive_blend(*mode),
                Command::BlendImage(image, mode, offset, source, interp) => {
                    self.blend_image(image, *mode, *offset, *source, *interp)
                }
                Command::Antialias(mode) => self.set_antialias_mode(*mode),
                Command::TextAntialias(mode) => self.set_text_antialias_mode(*mode),
                Command::UnitMode(mode) => self.set_unit_mode(*mode),
                Command::TextRenderingParams(params) => self.set_text_rendering_params(*params),
                Command::PushClip(r, mode) => self.push_axis_aligned_clip(*r, *mode),
                Command::PopClip => self.pop_axis_aligned_clip(),
                Command::PushLayer(r, opacity) => self.push_layer(*r, *opacity),
                Command::PushLayerWith(params, layer, options) => {
                    self.push_layer_with_options(params, layer.as_ref(), *options)
                }
                Command::PopLayer => self.pop_layer(),
                Command::Clear(color) => self.clear(*color),
                Command::Fill(r, radii, b) => self.fill_rounded_rectangle(*r, *radii, b),
                Command::Geometry(g, b) => self.fill_geometry(g, b),
                Command::Mesh(mesh, b) => self.fill_device_mesh(mesh, b),
                Command::Sprites(batch, start, count, bitmap, filter, clamp) => {
                    self.draw_sprite_batch(batch, *start, *count, bitmap, *filter, *clamp)
                }
                Command::Metafile(file, placement) => self.draw_gdi_metafile(file, *placement),
                Command::GradientMesh(mesh) => self.draw_gradient_mesh(mesh),
                Command::Ink(ink, b, style) => self.draw_ink(ink, b, style.as_ref()),
                Command::OpacityGeometry(g, b, opacity) => {
                    self.fill_geometry_with_opacity(g, b, opacity)
                }
                Command::Stroke(g, b, width, style) => {
                    self.draw_geometry(g, b, *width, style.as_ref())
                }
                Command::ImageSource(image, p, r, mode) => {
                    self.draw_image_source(image, *p, *r, *mode)
                }
                Command::Effect(e, p, r, mode) => self.draw_effect(e, *p, *r, *mode),
                Command::BitmapGlyphs(p, g, format, snap) => {
                    self.draw_color_bitmap_glyph_run(*p, g, *format, *snap)
                }
                Command::SvgGlyphs(p, g, style, palette) => {
                    self.draw_svg_glyph_run(*p, g, style, *palette)
                }
                Command::StyledColorGlyphs(p, g, b, palette, style, snap) => {
                    self.draw_styled_color_glyph_run(*p, g, b, *palette, style.as_ref(), *snap)
                }
                Command::ColorGlyphs(p, g, b, palette) => {
                    self.draw_color_glyph_run(*p, g, b, *palette)
                }
                Command::Realization(g, b) => self.draw_geometry_realization(g, b),
                Command::OpacityMask(mask, brush, dst, src) => {
                    self.fill_opacity_mask(mask, brush, *dst, *src)
                }
                Command::Bitmap(b, r, src, opacity, mode) => {
                    self.draw_bitmap(b, *r, *src, *opacity, *mode)
                }
                Command::Glyphs(p, g, b) => self.draw_glyph_run(*p, g, b),
            }
            if self.failure.is_some() {
                break;
            }
        }
        if source.is_some() && self.failure.is_none() {
            self.pop_axis_aligned_clip();
        }
        self.clips.truncate(clips);
        self.layers.truncate(layers);
        self.clip = clip;
        self.state = state;
        if self.command_target.is_some() {
            self.capture_state();
        }
    }
}

#[test]
fn sink_version_failure_is_indexed_and_replay_owns_brush_scalars() {
    use crate::direct2d::tests::setup;
    struct Base(usize);
    impl CommandSink for Base {
        fn command(&mut self, command: &Command) -> Result<()> {
            self.0 += 1;
            if let Command::Fill(_, _, brush) = command {
                brush.set_opacity(0.);
            }
            Ok(())
        }
    }
    let (mut gpu, d, mut target) = setup();
    let brush = d.create_solid_color_brush([1.; 4]);
    let mut list = d.create_command_list();
    list.record(Command::Fill([1., 0., 2., 1.], [0.; 2], brush.clone()))
        .unwrap();
    list.record(Command::Blend(PrimitiveBlend::Min)).unwrap();
    list.record(Command::Tags([1, 2])).unwrap();
    brush.set_opacity(0.1);
    list.close().unwrap();
    assert_eq!(list.close(), Err(Error::WRONG_STATE));
    let mut sink = Base(0);
    assert_eq!(
        list.stream(&mut sink),
        Err(StreamError {
            index: 1,
            error: Error::UNSUPPORTED
        })
    );
    assert_eq!(sink.0, 1);
    target.begin_draw();
    target.draw_command_list(&list);
    target.end_draw(&mut gpu).unwrap();
    assert_eq!(gpu.frames[0].quads[0].color, [1.; 4]);
    assert_eq!(target.state.tags, [0; 2]);
}

#[test]
fn target_recording_retains_its_writer_and_snapshots_scalar_state_until_replay() {
    let (mut gpu, d, mut context) = crate::direct2d::tests::setup();
    let bitmap = context.target().unwrap();
    let list = Rc::new(d.create_command_list());
    let mut peer = d.create_device_context();
    let brush = d.create_solid_color_brush([1., 0., 0., 1.]);
    context.set_command_target(&list).unwrap();
    context.set_transform(Matrix::translation([2., 3.]));
    context.begin_draw();
    context.fill_rectangle([0., 0., 6., 6.], &brush);
    brush.set_color([0., 1., 0., 1.]).unwrap();
    context.set_target(Some(&bitmap));
    assert_eq!(list.close(), Err(Error::WRONG_STATE));
    peer.begin_draw();
    assert_eq!(peer.set_command_target(&list), Err(Error::WRONG_STATE));
    peer.end_draw(&mut gpu).unwrap();
    context.end_draw(&mut gpu).unwrap();
    assert!(gpu.frames.is_empty());
    list.close().unwrap();
    assert_eq!(
        context.set_command_target(&list),
        Err(Error::INVALID_TARGET)
    );
    assert!(context.target().unwrap().same_object(&bitmap));
    context.begin_draw();
    context.set_tags([1, 2]);
    context.draw_commands(&list, [4., 1.], Some([1., 1., 6., 6.]));
    context.end_draw(&mut gpu).unwrap();
    let q = &gpu.frames[0].quads[0];
    assert_eq!(q.bounds, [7., 6., 11., 9.]);
    assert_eq!(q.color, [1., 0., 0., 1.]);
    assert_eq!(context.state().tags, [1, 2]);
    assert_eq!(context.state().transform, Matrix::translation([2., 3.]));
}

#[test]
fn unbalanced_recording_fails_at_its_tags_and_cannot_be_published() {
    let (mut gpu, d, mut context) = crate::direct2d::tests::setup();
    let list = Rc::new(d.create_command_list());
    context.begin_draw();
    context.set_command_target(&list).unwrap();
    context.set_tags([4, 5]);
    context.push_layer([0., 0., 1., 1.], 0.5);
    context.pop_axis_aligned_clip();
    context.set_tags([7, 8]);
    assert_eq!(
        context.end_draw(&mut gpu),
        Err(DrawError {
            error: Error::PUSH_POP_UNBALANCED,
            tags: [4, 5]
        })
    );
    assert_eq!(list.close(), Err(Error::PUSH_POP_UNBALANCED));
    assert!(gpu.frames.is_empty());
}

#[test]
fn list_only_flush_and_end_observe_loss_and_release_the_writer() {
    let (mut gpu, d, _) = crate::direct2d::tests::setup();
    let mut context = d.create_device_context();
    let list = Rc::new(d.create_command_list());
    context.set_command_target(&list).unwrap();
    context.begin_draw();
    context.set_tags([5, 7]);
    context.clear([1.; 4]);
    d.dxgi_device().loss().report();
    let expected = Err(DrawError {
        error: Error::RECREATE_TARGET,
        tags: [5, 7],
    });
    assert_eq!(context.flush(&mut gpu), expected);
    assert_eq!(list.close(), Err(Error::WRONG_STATE));
    assert_eq!(context.end_draw(&mut gpu), expected);
    list.close().unwrap();
    assert!(gpu.frames.is_empty());
}

#[test]
fn extended_blends_reach_only_capable_sinks_in_order() {
    struct Sink {
        extended: bool,
        modes: Vec<PrimitiveBlend>,
    }
    impl CommandSink for Sink {
        fn extended_blend(&self) -> bool {
            self.extended
        }
        fn command(&mut self, command: &Command) -> Result<()> {
            if let Command::Blend(mode) = command {
                self.modes.push(*mode);
            }
            Ok(())
        }
    }
    let (_, device, _) = crate::direct2d::tests::setup();
    for mode in [PrimitiveBlend::Min, PrimitiveBlend::Add] {
        let mut list = device.create_command_list();
        list.record(Command::Blend(PrimitiveBlend::Copy)).unwrap();
        list.record(Command::Blend(mode)).unwrap();
        list.record(Command::Blend(PrimitiveBlend::SourceOver))
            .unwrap();
        list.close().unwrap();
        let mut sink = Sink {
            extended: false,
            modes: vec![],
        };
        assert_eq!(
            list.stream(&mut sink),
            Err(StreamError {
                index: 1,
                error: Error::UNSUPPORTED
            })
        );
        assert_eq!(sink.modes, [PrimitiveBlend::Copy]);
        sink.modes.clear();
        sink.extended = true;
        list.stream(&mut sink).unwrap();
        assert_eq!(
            sink.modes,
            [PrimitiveBlend::Copy, mode, PrimitiveBlend::SourceOver]
        );
    }
}
