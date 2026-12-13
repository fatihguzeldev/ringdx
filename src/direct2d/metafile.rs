//! The host reads and parses the bounded metafile stream. A parsed source
//! lives in its factory domain and can be played on multiple devices.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Description {
    pub dpi: Point,
    /// Logical bounds and declared source frame, both in DIPs.
    pub bounds: Rect,
    pub source_bounds: Rect,
}

pub struct Record {
    pub kind: u32,
    pub flags: u32,
    pub data: Rc<[u8]>,
}

pub trait Sink {
    fn process_record(&mut self, record: &Record) -> Result<()>;
}

/// Immutable result of the host's GDI/GDI+ parser. Record drawing operations
/// in the original source coordinate system. The caller owns Close and replay.
pub trait Source {
    fn description(&self) -> Description;
    fn records(&self) -> &[Record];
    fn record(&self, device: &Device, commands: &mut CommandList) -> Result<()>;
}

struct Data {
    factory: Factory,
    description: Description,
    source: Rc<dyn Source>,
}

#[derive(Clone)]
pub struct Metafile(Rc<Data>);

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Placement {
    Offset(Option<Point>),
    Rectangles {
        destination: Option<Rect>,
        source: Option<Rect>,
    },
}

impl Factory {
    pub fn create_gdi_metafile(&self, source: Rc<dyn Source>) -> Result<Metafile> {
        let description = source.description();
        let records = source.records();
        if !valid_dpi(description.dpi)
            || [description.bounds, description.source_bounds]
                .into_iter()
                .any(|rect| !rect.into_iter().all(f32::is_finite) || target::empty(rect))
            || records.len() > u32::MAX as usize
            || records
                .iter()
                .any(|record| record.data.len() > u32::MAX as usize)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(Metafile(Rc::new(Data {
            factory: self.clone(),
            description,
            source,
        })))
    }
}

impl Metafile {
    pub fn factory(&self) -> &Factory {
        &self.0.factory
    }
    pub fn description(&self) -> Description {
        self.0.description
    }
    pub fn stream(&self, sink: &mut dyn Sink) -> Result<()> {
        for record in self.0.source.records() {
            sink.process_record(record)?;
        }
        Ok(())
    }

    pub(super) fn validate(&self, device: &Device, placement: Placement) -> Result<(Rect, Rect)> {
        if !self.factory().same_object(device.factory()) {
            return Err(Error::WRONG_FACTORY);
        }
        let Description {
            bounds: [l, t, r, b],
            source_bounds,
            ..
        } = self.description();
        let size = |[x, y]: Point| [x, y, x + (r - l), y + (b - t)];
        let (dst, src) = match placement {
            Placement::Offset(point) => (size(point.unwrap_or_default()), source_bounds),
            Placement::Rectangles {
                destination,
                source,
            } => (
                destination.unwrap_or_else(|| size([0.; 2])),
                source.unwrap_or(source_bounds),
            ),
        };
        if !dst.into_iter().chain(src).all(f32::is_finite) || target::empty(src) {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok((dst, src))
    }
}

impl RenderTarget {
    pub fn draw_gdi_metafile(&mut self, metafile: &Metafile, placement: Placement) {
        if self.capture(|| Command::Metafile(metafile.clone(), placement)) || !self.active() {
            return;
        }
        if let Err(error) = self.play_metafile(metafile, placement) {
            self.fail(error);
        }
    }

    fn play_metafile(&mut self, metafile: &Metafile, placement: Placement) -> Result<()> {
        let ([x, y, u, v], src @ [l, t, r, b]) = metafile.validate(self.device(), placement)?;
        if x >= u || y >= v {
            return Ok(());
        }
        let scale = [(u - x) / (r - l), (v - y) / (b - t)];
        if !valid_dpi(scale) {
            return Err(Error::INVALID_ARGUMENT);
        }
        // Lower into private storage before mutating the target. Neither a
        // failed decoder nor an unbalanced list may submit a partial image.
        let mut commands = self.device().create_command_list();
        metafile.0.source.record(self.device(), &mut commands)?;
        commands.close_metafile()?;
        let previous = self.state.transform;
        self.state.transform = Matrix::scale(scale)
            .then(Matrix::translation([x, y]))
            .then(previous);
        self.draw_commands(&commands, [0.; 2], Some(src));
        self.state.transform = previous;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::direct2d::tests::setup;

    #[derive(Default)]
    struct File {
        fail: Cell<bool>,
    }
    impl Source for File {
        fn description(&self) -> Description {
            Description {
                dpi: [120., 144.],
                bounds: [3., 5., 15., 13.],
                source_bounds: [10., 12., 16., 16.],
            }
        }
        fn records(&self) -> &[Record] {
            &[]
        }
        fn record(&self, device: &Device, list: &mut CommandList) -> Result<()> {
            list.record(Command::Fill(
                [10., 12., 16., 16.],
                [0.; 2],
                device.create_solid_color_brush([1.; 4]),
            ))?;
            if self.fail.get() {
                return Err(Error::UNSUPPORTED);
            }
            Ok(())
        }
    }

    #[test]
    fn parser_failure_retains_tags_and_submits_no_partial_output() {
        let (mut gpu, device, mut target) = setup();
        let parsed = Rc::new(File::default());
        let file = device
            .factory()
            .create_gdi_metafile(parsed.clone())
            .unwrap();
        let placement = Placement::Offset(Some([1., 2.]));
        parsed.fail.set(true);
        target.begin_draw();
        target.set_tags([10, 12]);
        target.draw_gdi_metafile(&file, placement);
        assert_eq!(
            target.end_draw(&mut gpu),
            Err(DrawError {
                error: Error::UNSUPPORTED,
                tags: [10, 12]
            })
        );
        assert!(gpu.frames.iter().all(|f| f.quads.is_empty()));
        parsed.fail.set(false);
        let transform = Matrix::translation([2., 1.]);
        target.set_transform(transform);
        target.begin_draw();
        target.draw_gdi_metafile(&file, placement);
        assert_eq!(target.state().transform, transform);
        target.end_draw(&mut gpu).unwrap();
        assert_eq!(
            gpu.frames.last().unwrap().quads[0].bounds,
            [3., 3., 15., 11.]
        );
        let (_, _, mut foreign) = setup();
        foreign.begin_draw();
        foreign.draw_gdi_metafile(&file, placement);
        assert_eq!(
            foreign.end_draw(&mut gpu).unwrap_err().error,
            Error::WRONG_FACTORY
        );
    }

    struct Capture(u32, Vec<Placement>);
    impl CommandSink for Capture {
        fn revision(&self) -> u32 {
            self.0
        }
        fn command(&mut self, cmd: &Command) -> Result<()> {
            if let Command::Metafile(_, placement) = cmd {
                self.1.push(*placement);
            }
            Ok(())
        }
    }

    #[test]
    fn sink2_streaming_preserves_both_overloads_and_optional_rectangles() {
        let (_, device, _) = setup();
        let file = device
            .factory()
            .create_gdi_metafile(Rc::new(File::default()))
            .unwrap();
        let mut list = device.create_command_list();
        let calls = [
            Placement::Offset(None),
            Placement::Rectangles {
                destination: None,
                source: Some([11., 13., 14., 16.]),
            },
        ];
        for placement in calls {
            list.record(Command::Metafile(file.clone(), placement))
                .unwrap();
        }
        list.close().unwrap();
        let mut sink = Capture(0, Vec::new());
        assert_eq!(
            list.stream(&mut sink),
            Err(StreamError {
                index: 1,
                error: Error::UNSUPPORTED
            })
        );
        assert_eq!(sink.1, [calls[0]]);
        let mut sink = Capture(2, Vec::new());
        list.stream(&mut sink).unwrap();
        assert_eq!(sink.1, calls);
    }
}
