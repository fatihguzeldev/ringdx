//! BlendImage isolates the transformed foreground, then combines it with the
//! corresponding destination pixels. Neither pass samples its own attachment.
use super::*;
use crate::graphics::overlay::{Filter, FilterPass};

#[derive(Clone)]
pub enum BlendSource {
    Bitmap(Bitmap),
    Effect(effects::Effect),
    Image(ImageView),
    Commands(Rc<CommandList>),
}
impl BlendSource {
    pub(super) fn validate(&self, device: &Device) -> Result<()> {
        match self {
            Self::Bitmap(b) => device.validate(b.device()),
            Self::Effect(e) => device.validate(e.device()),
            Self::Image(i) => device.validate(i.source().device()),
            Self::Commands(c) => c.validate_source(device),
        }
    }
}

impl RenderTarget {
    pub fn blend_image(
        &mut self,
        image: &BlendSource,
        mode: u32,
        offset: Option<Point>,
        source: Option<Rect>,
        interpolation: Interpolation,
    ) {
        if mode > 25
            || offset
                .iter()
                .flatten()
                .chain(source.iter().flatten())
                .any(|n| !n.is_finite())
        {
            return self.fail(Error::INVALID_ARGUMENT);
        }
        if self.capture(|| Command::BlendImage(image.clone(), mode, offset, source, interpolation))
            || !self.active()
        {
            return;
        }
        if let Err(e) = image.validate(&self.device) {
            return self.fail(e);
        }
        let Some(inverse) = self.transform().inverse() else {
            return;
        };
        let [x, y] = offset.unwrap_or_default();
        let dimensions = source
            .map(|[l, t, r, b]| [r - l, b - t])
            .or_else(|| match image {
                BlendSource::Bitmap(b) => Some(b.size()),
                _ => None,
            });
        let bounds =
            dimensions.map_or_else(|| inverse.bounds(self.clip), |[w, h]| [x, y, x + w, y + h]);
        if empty(intersection(self.transform().bounds(bounds), self.clip)) {
            return;
        }
        let depth = self.layers.len();
        self.push_layer(bounds, 1.);
        if self.layers.len() == depth {
            return;
        }
        let blend = self.state.blend;
        self.state.blend = PrimitiveBlend::SourceOver;
        match image {
            BlendSource::Bitmap(b) => self.draw_bitmap(b, bounds, source, 1., interpolation),
            BlendSource::Effect(e) => self.draw_effect(e, [x, y], source, interpolation),
            BlendSource::Image(i) => self.draw_image_source(i, [x, y], source, interpolation),
            BlendSource::Commands(c) => self.draw_commands(c, [x, y], source),
        }
        self.state.blend = blend;
        let layer = self.layers.pop().unwrap();
        self.state.text_antialias = layer.text_antialias;
        self.clip = layer.clip;
        if self.failure.is_some() {
            return;
        }
        let foreground = layer.image;
        let [l, t] = layer.origin;
        let extent = [foreground.width(), foreground.height()];
        let [w, h] = extent.map(|v| v as f32);
        let rect = [l, t, l + w, t + h];
        let background = self
            .layers
            .last()
            .map_or(self.bound().image(), |layer| &layer.image);
        let [bx, by] = self.projection().origin;
        let pixels = [background.width(), background.height()];
        let Ok(output) =
            Image::gpu_surface(extent[0], extent[1], crate::graphics::PixelFormat::Argb8888)
        else {
            return self.fail(Error::OUT_OF_MEMORY);
        };
        self.frame.spans.push(Span {
            filter: Some(Box::new(FilterPass {
                extent,
                input_pixels: [pixels, extent],
                origin: [l, t],
                inputs: [[bx, by, bx + pixels[0] as f32, by + pixels[1] as f32], rect],
                opaque: [self.opaque(), false],
                second: Some(foreground),
                stages: vec![Filter::Blend(mode)],
            })),
            target: output.clone(),
            source: Some(background.clone()),
            mask: None,
            chroma: None,
            instances: 0..0,
            composite: PrimitiveBlend::Copy,
            opaque: false,
        });
        self.emit(
            rect,
            [0.; 2],
            Matrix::IDENTITY,
            Ink {
                source: Some(output),
                coords: [0., 0., w, h],
                color: [1.; 4],
                mode: 1,
            },
            PrimitiveBlend::Copy,
        );
    }
}

#[test]
fn blend_uses_separate_attachments_and_requires_the_sink_at_the_first_new_command() {
    use crate::graphics::PixelFormat;
    struct Sink(u32, usize);
    impl CommandSink for Sink {
        fn revision(&self) -> u32 {
            self.0
        }
        fn command(&mut self, c: &Command) -> Result<()> {
            if self.1 == 1 {
                assert!(matches!(
                    c,
                    Command::BlendImage(
                        _,
                        7,
                        Some([3., 4.]),
                        Some([1., 1., 3., 4.]),
                        Interpolation::Nearest
                    )
                ));
            }
            self.1 += 1;
            Ok(())
        }
    }
    let (mut gpu, d, mut t) = crate::direct2d::tests::setup();
    let mut commands = d.create_command_list();
    commands
        .record(Command::Blend(PrimitiveBlend::Max))
        .unwrap();
    let bitmap = d
        .create_bitmap(
            [4, 4],
            PixelFormat::Argb8888,
            AlphaMode::Premultiplied,
            [96.; 2],
            None,
        )
        .unwrap();
    commands
        .record(Command::BlendImage(
            BlendSource::Bitmap(bitmap),
            7,
            Some([3., 4.]),
            Some([1., 1., 3., 4.]),
            Interpolation::Nearest,
        ))
        .unwrap();
    commands.close().unwrap();
    assert_eq!(commands.stream(&mut Sink(3, 0)).unwrap_err().index, 0);
    assert_eq!(commands.stream(&mut Sink(4, 0)).unwrap_err().index, 1);
    let mut sink = Sink(5, 0);
    commands.stream(&mut sink).unwrap();
    assert_eq!(sink.1, 2);
    t.begin_draw();
    t.draw_command_list(&commands);
    t.end_draw(&mut gpu).unwrap();
    let frame = &gpu.frames[0];
    let pass = frame.spans.iter().find(|s| s.filter.is_some()).unwrap();
    let filter = pass.filter.as_ref().unwrap();
    assert_eq!(filter.origin, [3., 4.]);
    assert_eq!(filter.extent, [2, 3]);
    assert!(matches!(filter.stages.as_slice(), [Filter::Blend(7)]));
    assert_ne!(pass.target.id(), pass.source.as_ref().unwrap().id());
    assert_ne!(pass.target.id(), filter.second.as_ref().unwrap().id());
    assert_eq!(
        frame.spans.last().unwrap().source.as_ref().unwrap().id(),
        pass.target.id()
    );
}
