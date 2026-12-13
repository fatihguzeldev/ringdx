//! Resolve COLRv1 once per face instance. Paint values are in design units.
//! Palette entries and foreground are resolved by the drawing consumer.
mod reader;
use super::{Error, FOREGROUND, FontFace, Result};
use read_fonts::types::{BoundingBox, Point};
pub use reader::{COLR_PAINT_TREE, Element, FeatureLevel, PaintColor, Reader};
pub use skrifa::color::{ColorStop, CompositeMode, Extend};
use skrifa::{
    GlyphId, MetadataProvider,
    color::{Brush, ColorGlyphFormat, ColorPainter, PaintCachedColorGlyph, PaintError, Transform},
};
use std::{collections::HashMap, rc::Rc};

#[derive(Debug)]
pub enum Gradient {
    Linear([f32; 2], [f32; 2]),
    Radial([f32; 3], [f32; 3]),
    Sweep([f32; 2], f32, f32),
}

#[derive(Debug)]
pub enum Paint {
    Transform([f32; 6], Box<[Paint]>),
    ColorGlyph(u16, Box<[Paint]>),
    ClipGlyph(u16, Box<[Paint]>),
    ClipBox([f32; 4], Box<[Paint]>),
    Layer(CompositeMode, Box<[Paint]>),
    Solid {
        index: u16,
        alpha: f32,
    },
    Gradient {
        geometry: Gradient,
        stops: Box<[ColorStop]>,
        extend: Extend,
    },
}

#[derive(Default)]
pub(super) struct Cache {
    entries: HashMap<u16, Option<Rc<[Paint]>>>,
    weight: usize,
}

#[derive(Debug)]
enum Group {
    Transform([f32; 6]),
    Glyph(u16),
    ColorGlyph(u16),
    Rect([f32; 4]),
    Layer(CompositeMode),
}

struct Recorder<'a> {
    face: &'a FontFace,
    palette_len: usize,
    items: Vec<Paint>,
    stack: Vec<(Group, Vec<Paint>)>,
    weight: usize,
    error: Option<Error>,
}

impl<'a> Recorder<'a> {
    fn new(face: &'a FontFace) -> Self {
        Self {
            face,
            palette_len: face.palette_entry_count() as usize,
            items: Vec::new(),
            stack: Vec::new(),
            weight: 0,
            error: None,
        }
    }

    fn charge(&mut self, n: usize) -> bool {
        if self.error.is_some() {
            return false;
        }
        self.weight += n;
        if self.weight > 65536 {
            self.error = Some(Error::OUT_OF_MEMORY);
            return false;
        }
        true
    }
    fn push(&mut self, group: Group) {
        if !self.charge(1) {
            return;
        }
        if self.stack.len() == 64 {
            self.error = Some(Error::FILE_FORMAT);
            return;
        }
        self.stack.push((group, std::mem::take(&mut self.items)));
    }
    fn pop(&mut self) {
        if self.error.is_some() {
            return;
        }
        let Some((group, parent)) = self.stack.pop() else {
            self.error = Some(Error::FILE_FORMAT);
            return;
        };
        let children = std::mem::replace(&mut self.items, parent).into_boxed_slice();
        self.items.push(match group {
            Group::Transform(t) => Paint::Transform(t, children),
            Group::Glyph(id) => Paint::ClipGlyph(id, children),
            Group::ColorGlyph(id) => Paint::ColorGlyph(id, children),
            Group::Rect(rect) => Paint::ClipBox(rect, children),
            Group::Layer(op) => Paint::Layer(op, children),
        });
    }
    fn valid(&self, index: u16, alpha: f32) -> bool {
        (index == FOREGROUND || (index as usize) < self.palette_len) && alpha.is_finite()
    }
    fn gradient(&mut self, geometry: Gradient, stops: &[ColorStop], extend: Extend) {
        if !self.charge(stops.len()) {
            return;
        }
        if extend == Extend::Unknown
            || stops.is_empty()
            || stops
                .iter()
                .any(|s| !self.valid(s.palette_index, s.alpha) || !s.offset.is_finite())
            || stops.windows(2).any(|s| s[0].offset > s[1].offset)
        {
            self.error = Some(Error::FILE_FORMAT);
        } else {
            self.items.push(Paint::Gradient {
                geometry,
                stops: stops.into(),
                extend,
            });
        }
    }
}

impl ColorPainter for Recorder<'_> {
    fn paint_cached_color_glyph(
        &mut self,
        glyph: GlyphId,
    ) -> std::result::Result<PaintCachedColorGlyph, PaintError> {
        // The default traversal inlines referenced glyphs, losing their ID and
        // clip boundary. Keep both on the same bounded stack as their caller.
        let face = self.face;
        let id = glyph.to_u32();
        if id >= face.metrics().glyph_count {
            return Err(PaintError::GlyphNotFound(glyph));
        }
        if self
            .stack
            .iter()
            .any(|(g, _)| matches!(g, Group::ColorGlyph(other) if u32::from(*other) == id))
        {
            return Err(PaintError::PaintCycleDetected);
        }
        self.push(Group::ColorGlyph(id as u16));
        if self.error.is_some() {
            return Err(PaintError::DepthLimitExceeded);
        }
        face.font_ref()
            .color_glyphs()
            .get_with_format(glyph, ColorGlyphFormat::ColrV1)
            .ok_or(PaintError::GlyphNotFound(glyph))?
            .paint(face.location(), self)?;
        self.pop();
        Ok(PaintCachedColorGlyph::Ok)
    }

    fn push_transform(&mut self, t: Transform) {
        let matrix = [t.xx, t.yx, t.xy, t.yy, t.dx, t.dy];
        if !matrix.into_iter().all(f32::is_finite) {
            self.error = Some(Error::FILE_FORMAT);
        }
        self.push(Group::Transform(matrix));
    }
    fn pop_transform(&mut self) {
        self.pop();
    }
    fn push_clip_glyph(&mut self, glyph: GlyphId) {
        if glyph.to_u32() >= self.face.metrics().glyph_count {
            self.error = Some(Error::FILE_FORMAT);
        }
        self.push(Group::Glyph(glyph.to_u32() as u16));
    }
    fn push_clip_box(&mut self, rect: BoundingBox<f32>) {
        let bounds = [rect.x_min, rect.y_min, rect.x_max, rect.y_max];
        if !bounds.into_iter().all(f32::is_finite)
            || rect.x_max < rect.x_min
            || rect.y_max < rect.y_min
        {
            self.error = Some(Error::FILE_FORMAT);
        }
        self.push(Group::Rect(bounds));
    }
    fn pop_clip(&mut self) {
        self.pop();
    }
    fn push_layer(&mut self, mode: CompositeMode) {
        if mode == CompositeMode::Unknown {
            self.error = Some(Error::FILE_FORMAT);
        }
        self.push(Group::Layer(mode));
    }
    fn pop_layer(&mut self) {
        self.pop();
    }
    fn fill(&mut self, brush: Brush<'_>) {
        if !self.charge(1) {
            return;
        }
        let pt = |p: Point<f32>| [p.x, p.y];
        match brush {
            Brush::Solid {
                palette_index: index,
                alpha,
            } => {
                if self.valid(index, alpha) {
                    self.items.push(Paint::Solid { index, alpha });
                } else {
                    self.error = Some(Error::FILE_FORMAT);
                }
            }
            Brush::LinearGradient {
                p0,
                p1,
                color_stops,
                extend,
            } => self.gradient(Gradient::Linear(pt(p0), pt(p1)), color_stops, extend),
            Brush::RadialGradient {
                c0,
                r0,
                c1,
                r1,
                color_stops,
                extend,
            } => self.gradient(
                Gradient::Radial([c0.x, c0.y, r0], [c1.x, c1.y, r1]),
                color_stops,
                extend,
            ),
            Brush::SweepGradient {
                c0,
                start_angle,
                end_angle,
                color_stops,
                extend,
            } => self.gradient(
                Gradient::Sweep(pt(c0), start_angle, end_angle),
                color_stops,
                extend,
            ),
        }
    }
}

impl FontFace {
    pub(super) fn has_v1_paint(&self, id: u16) -> bool {
        self.font_ref()
            .color_glyphs()
            .get_with_format(GlyphId::new(id.into()), ColorGlyphFormat::ColrV1)
            .is_some()
    }
    pub fn paint_tree(&self, id: u16) -> Result<Option<Rc<[Paint]>>> {
        if u32::from(id) >= self.metrics().glyph_count {
            return Err(Error::INVALID_ARGUMENT);
        }
        let colors = self.colors()?;
        let mut cache = colors.trees.borrow_mut();
        if let Some(tree) = cache.entries.get(&id) {
            return Ok(tree.clone());
        }
        let font = self.font_ref();
        let glyph = font
            .color_glyphs()
            .get_with_format(GlyphId::new(id.into()), ColorGlyphFormat::ColrV1);
        let mut recorder = Recorder::new(self);
        let tree: Option<Rc<[Paint]>> = if let Some(glyph) = glyph {
            glyph
                .paint(self.location(), &mut recorder)
                .map_err(|_| Error::FILE_FORMAT)?;
            if let Some(err) = recorder.error {
                return Err(err);
            }
            if !recorder.stack.is_empty() {
                return Err(Error::FILE_FORMAT);
            }
            Some(recorder.items.into())
        } else {
            None
        };
        if cache.entries.len() >= 4096 || cache.weight + recorder.weight > 131072 {
            cache.entries.clear();
            cache.weight = 0;
        }
        cache.weight += recorder.weight;
        cache.entries.insert(id, tree.clone());
        Ok(tree)
    }
}

#[test]
fn paint_tree_holds_ordered_color_records_at_the_face_instance() {
    let face = FontFace::from_bytes(font_test_data::COLRV0V1, 0).unwrap();
    let (id, first) = (0..face.metrics().glyph_count as u16)
        .find_map(|id| face.paint_tree(id).unwrap().map(|tree| (id, tree)))
        .unwrap();
    let cached = face.paint_tree(id).unwrap().unwrap();
    assert!(Rc::ptr_eq(&cached, &first));
    assert!(!first.is_empty());
    assert_eq!(
        face.paint_tree(u16::MAX).unwrap_err(),
        Error::INVALID_ARGUMENT
    );
    drop(face);
    assert!(!cached.is_empty());
}

#[test]
fn malformed_clips_and_palette_indices_fail_before_capture() {
    let face = FontFace::from_bytes(font_test_data::COLRV0V1, 0).unwrap();
    for bounds in [[f32::NAN, 0., 1., 1.], [1., 0., 0., 1.], [0., 1., 1., 0.]] {
        let [x_min, y_min, x_max, y_max] = bounds;
        let mut recorder = Recorder::new(&face);
        recorder.push_clip_box(BoundingBox {
            x_min,
            y_min,
            x_max,
            y_max,
        });
        assert_eq!(recorder.error, Some(Error::FILE_FORMAT));
        assert!(recorder.stack.is_empty());
    }
    let mut recorder = Recorder::new(&face);
    recorder.palette_len = 1;
    recorder.fill(Brush::Solid {
        palette_index: 1,
        alpha: 1.,
    });
    assert_eq!(recorder.error, Some(Error::FILE_FORMAT));
    let mut recorder = Recorder::new(&face);
    recorder.palette_len = 0;
    recorder.gradient(
        Gradient::Linear([0., 0.], [1., 0.]),
        &[ColorStop {
            palette_index: 0,
            offset: 0.,
            alpha: 1.,
        }],
        Extend::Pad,
    );
    assert_eq!(recorder.error, Some(Error::FILE_FORMAT));
    assert!(recorder.items.is_empty());
}

#[test]
fn nested_color_glyphs_preserve_their_reference_and_share_the_cycle_guard() {
    fn referenced(nodes: &[Paint]) -> bool {
        nodes.iter().any(|node| match node {
            Paint::ColorGlyph(_, children) => matches!(children.as_ref(), [Paint::ClipBox(..)]),
            Paint::Transform(_, children)
            | Paint::ClipBox(_, children)
            | Paint::ClipGlyph(_, children)
            | Paint::Layer(_, children) => referenced(children),
            _ => false,
        })
    }
    let face = FontFace::from_bytes(font_test_data::COLRV0V1, 0).unwrap();
    let tree = face.paint_tree(180).unwrap().unwrap();
    assert!(referenced(&tree));
    let mut recorder = Recorder::new(&face);
    recorder.push(Group::ColorGlyph(180));
    assert!(matches!(
        recorder.paint_cached_color_glyph(GlyphId::new(180)),
        Err(PaintError::PaintCycleDetected)
    ));
}
