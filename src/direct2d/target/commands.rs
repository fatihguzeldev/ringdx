//! Command streams own transient parameters and immutable paint snapshots.
//! Bitmap content stays live until replay actually reads the resource.
use super::*;
use crate::directwrite::GlyphRun;

#[derive(Clone)]
pub enum Command {
    Transform(Matrix),
    Tags([u64; 2]),
    Blend(PrimitiveBlend),
    Antialias(Antialias),
    TextAntialias(TextAntialias),
    PushClip(Rect, Antialias),
    PopClip,
    PushLayer(Rect, f32),
    PopLayer,
    Clear(Color),
    Fill(Rect, Point, Brush),
    Geometry(geometry::Geometry, Brush),
    Realization(GeometryRealization, Brush),
    Bitmap(Bitmap, Rect, Option<Rect>, f32, Interpolation),
    Glyphs(Point, Rc<GlyphRun>, Brush),
}

impl Command {
    fn snapshot(&mut self, device: &Device) -> Result<()> {
        match self {
            Self::Fill(_, _, brush)
            | Self::Geometry(_, brush)
            | Self::Realization(_, brush)
            | Self::Glyphs(_, _, brush) => {
                device.validate(brush.device())?;
                *brush = brush.snapshot();
            }
            Self::Bitmap(b, ..) => device.validate(b.device())?,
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
    commands: Vec<Command>,
    stack: Vec<bool>,
    closed: bool,
}
impl Device {
    pub fn create_command_list(&self) -> CommandList {
        CommandList {
            device: self.clone(),
            commands: Vec::new(),
            stack: Vec::new(),
            closed: false,
        }
    }
}
impl CommandList {
    pub fn record(&mut self, mut command: Command) -> Result<()> {
        if self.closed {
            return Err(Error::WRONG_STATE);
        }
        self.commands
            .try_reserve(1)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        match &command {
            Command::Geometry(g, _) if !g.factory().same_object(self.device.factory()) => {
                return Err(Error::WRONG_FACTORY);
            }
            Command::Realization(g, _) => self.device.validate(g.device())?,
            Command::PopLayer | Command::PopClip => {
                if self.stack.last().copied() != Some(matches!(command, Command::PopLayer)) {
                    return Err(Error::PUSH_POP_UNBALANCED);
                }
                self.stack.pop();
            }
            Command::PushClip(..) | Command::PushLayer(..) => {
                self.stack.push(matches!(command, Command::PushLayer(..)))
            }
            _ => {}
        }
        command.snapshot(&self.device)?;
        self.commands.push(command);
        Ok(())
    }
    pub fn close(&mut self) -> Result<()> {
        if self.closed {
            return Err(Error::WRONG_STATE);
        }
        if !self.stack.is_empty() {
            return Err(Error::PUSH_POP_UNBALANCED);
        }
        self.closed = true;
        Ok(())
    }
    pub fn stream(&self, sink: &mut impl CommandSink) -> std::result::Result<(), StreamError> {
        if !self.closed {
            return Err(StreamError {
                index: 0,
                error: Error::WRONG_STATE,
            });
        }
        sink.begin_draw()
            .map_err(|error| StreamError { index: 0, error })?;
        for (index, command) in self.commands.iter().enumerate() {
            if matches!(
                command,
                Command::Blend(PrimitiveBlend::Min | PrimitiveBlend::Add)
            ) && !sink.extended_blend()
            {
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
            index: self.commands.len(),
            error,
        })
    }
}
impl RenderTarget {
    pub fn draw_command_list(&mut self, list: &CommandList) {
        if !self.active() {
            return;
        }
        if !list.closed {
            return self.fail(Error::WRONG_STATE);
        }
        if let Err(e) = self.device.validate(&list.device) {
            return self.fail(e);
        }
        let state = self.state;
        let clips = self.clips.len();
        let layers = self.layers.len();
        let clip = self.clip;
        for command in &list.commands {
            match command {
                Command::Transform(m) => self.set_transform(m.then(state.transform)),
                Command::Tags(tags) => self.set_tags(*tags),
                Command::Blend(mode) => self.set_primitive_blend(*mode),
                Command::Antialias(mode) => self.set_antialias_mode(*mode),
                Command::TextAntialias(mode) => self.set_text_antialias_mode(*mode),
                Command::PushClip(r, mode) => self.push_axis_aligned_clip(*r, *mode),
                Command::PopClip => self.pop_axis_aligned_clip(),
                Command::PushLayer(r, opacity) => self.push_layer(*r, *opacity),
                Command::PopLayer => self.pop_layer(),
                Command::Clear(color) => self.clear(*color),
                Command::Fill(r, radii, b) => self.fill_rounded_rectangle(*r, *radii, b),
                Command::Geometry(g, b) => self.fill_geometry(g, b),
                Command::Realization(g, b) => self.draw_geometry_realization(g, b),
                Command::Bitmap(b, r, src, opacity, mode) => {
                    self.draw_bitmap(b, *r, *src, *opacity, *mode)
                }
                Command::Glyphs(p, g, b) => self.draw_glyph_run(*p, g, b),
            }
            if self.failure.is_some() {
                break;
            }
        }
        self.clips.truncate(clips);
        self.layers.truncate(layers);
        self.clip = clip;
        self.state = state;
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
