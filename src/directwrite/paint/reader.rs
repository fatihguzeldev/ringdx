//! A cursor over the retained, variation-resolved COLR tree. Glyph navigation
//! never copies child paints or gradient stops, including for a cloned reader.
use super::*;
use crate::directwrite::ColorLayer;
use read_fonts::TableProvider;

pub const COLR_PAINT_TREE: u32 = 0x100;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum FeatureLevel {
    None = 0,
    ColrV0 = 1,
    ColrV1 = 2,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PaintColor {
    pub value: [f32; 4],
    pub index: u16,
    pub alpha_multiplier: f32,
}

impl PaintColor {
    pub fn attributes(&self) -> u32 {
        attributes(self.index)
    }
}

fn attributes(index: u16) -> u32 {
    if index == FOREGROUND { 2 } else { 1 }
}

#[derive(Clone, Copy, Debug)]
pub enum Element<'a> {
    None,
    Layers(u32),
    SolidGlyph(u16, PaintColor),
    Solid(PaintColor),
    Gradient(&'a Gradient, Extend, &'a [ColorStop]),
    Glyph(u16),
    ColorGlyph(u16, [f32; 4]),
    Transform([f32; 6]),
    Composite(CompositeMode),
}

#[derive(Clone)]
pub struct Reader {
    face: FontFace,
    level: FeatureLevel,
    palette: u32,
    custom: Option<Rc<[[f32; 4]]>>,
    foreground: [f32; 4],
    glyph: Option<u16>,
    tree: Option<Rc<[Paint]>>,
    path: Vec<usize>,
}

impl FontFace {
    pub fn paint_feature_level(&self, format: u32) -> FeatureLevel {
        if format != COLR_PAINT_TREE {
            return FeatureLevel::None;
        }
        if let Ok(table) = self.font_ref().colr() {
            if let Some(Ok(list)) = table.base_glyph_list()
                && list.num_base_glyph_paint_records() != 0
            {
                return FeatureLevel::ColrV1;
            }
            if table.num_base_glyph_records() != 0 {
                return FeatureLevel::ColrV0;
            }
        }
        FeatureLevel::None
    }
    pub fn create_paint_reader(&self, format: u32, level: FeatureLevel) -> Result<Reader> {
        if format != COLR_PAINT_TREE || level == FeatureLevel::None {
            return Err(Error::INVALID_ARGUMENT);
        }
        if self.paint_feature_level(format) == FeatureLevel::None {
            return Err(Error::NO_COLOR);
        }
        Ok(Reader {
            face: self.clone(),
            level,
            palette: 0,
            custom: None,
            foreground: [0.; 4],
            glyph: None,
            tree: None,
            path: Vec::new(),
        })
    }
}

enum Node<'a> {
    Legacy(&'a [ColorLayer]),
    LegacyGlyph(ColorLayer),
    Group(&'a [Paint]),
    Paint(&'a Paint),
}

fn unclipped(nodes: &[Paint]) -> ([f32; 4], &[Paint]) {
    match nodes {
        [Paint::ClipBox(clip, children)] => (*clip, children),
        _ => ([0.; 4], nodes),
    }
}

impl<'a> Node<'a> {
    fn group(nodes: &'a [Paint]) -> Self {
        match nodes {
            [node] => Self::Paint(node),
            _ => Self::Group(nodes),
        }
    }
    fn child(self, index: usize) -> Option<Self> {
        match self {
            Self::Legacy(layers) => layers.get(index).copied().map(Self::LegacyGlyph),
            Self::Group(nodes) => nodes.get(index).map(Self::Paint),
            Self::Paint(Paint::ClipGlyph(_, nodes))
                if matches!(nodes.as_ref(), [Paint::Solid { .. }]) =>
            {
                None
            }
            Self::Paint(Paint::ClipGlyph(_, nodes) | Paint::Transform(_, nodes)) if index == 0 => {
                Some(Self::group(nodes))
            }
            Self::Paint(Paint::ColorGlyph(_, nodes)) if index == 0 => {
                Some(Self::group(unclipped(nodes).1))
            }
            // skrifa paints the backdrop first in an isolated SrcOver layer,
            // then the source in a nested layer. DirectWrite visits source first.
            Self::Paint(Paint::Layer(_, nodes)) => {
                let (Paint::Layer(_, source), backdrop) = nodes.split_last()? else {
                    return None;
                };
                match index {
                    0 => Some(Self::group(source)),
                    1 => Some(Self::group(backdrop)),
                    _ => None,
                }
            }
            _ => None,
        }
    }
}

impl Reader {
    pub fn units_per_em(&self) -> f32 {
        self.face.metrics().units_per_em as f32
    }
    pub fn palette_entry_count(&self) -> u32 {
        self.face.palette_entry_count()
    }
    pub fn set_text_color(&mut self, color: [f32; 4]) -> Result<()> {
        if !color.into_iter().all(f32::is_finite) {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.foreground = color;
        Ok(())
    }
    pub fn set_palette(&mut self, index: u32) -> Result<()> {
        self.face.palette_entries(index, 0, 0)?;
        self.palette = index;
        self.custom = None;
        Ok(())
    }
    pub fn set_custom_palette(&mut self, entries: &[[f32; 4]]) -> Result<()> {
        if entries.len() != self.palette_entry_count() as usize
            || !entries.iter().flatten().all(|v| v.is_finite())
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.custom = Some(entries.into());
        Ok(())
    }
    pub fn color(&self, index: u16, alpha: f32) -> Result<PaintColor> {
        let mut value = if index == FOREGROUND {
            self.foreground
        } else if let Some(custom) = &self.custom {
            *custom.get(index as usize).ok_or(Error::INVALID_ARGUMENT)?
        } else {
            self.face.palette_entries(self.palette, index.into(), 1)?[0]
        };
        let alpha_multiplier = alpha.clamp(0., 1.);
        value[3] *= alpha_multiplier;
        Ok(PaintColor {
            value,
            index,
            alpha_multiplier,
        })
    }
    pub fn set_current_glyph(&mut self, glyph: u16) -> Result<()> {
        if u32::from(glyph) >= self.face.metrics().glyph_count {
            return Err(Error::INVALID_ARGUMENT);
        }
        let tree = if self.level == FeatureLevel::ColrV1 {
            self.face.paint_tree(glyph)?
        } else {
            None
        };
        if tree.is_none() {
            self.face.color_layers(glyph)?;
        }
        self.tree = tree;
        self.glyph = Some(glyph);
        self.path.clear();
        Ok(())
    }
    pub fn clip_box(&self) -> [f32; 4] {
        unclipped(self.tree.as_deref().unwrap_or_default()).0
    }
    pub fn glyph_attributes(&self) -> Result<u32> {
        fn visit(nodes: &[Paint]) -> u32 {
            nodes.iter().fold(0, |flags, node| {
                flags
                    | match node {
                        Paint::ClipBox(_, nodes)
                        | Paint::ColorGlyph(_, nodes)
                        | Paint::ClipGlyph(_, nodes)
                        | Paint::Transform(_, nodes)
                        | Paint::Layer(_, nodes) => visit(nodes),
                        Paint::Solid { index, .. } => attributes(*index),
                        Paint::Gradient { stops, .. } => {
                            stops.iter().fold(0, |f, s| f | attributes(s.palette_index))
                        }
                    }
            })
        }
        if let Some(tree) = &self.tree {
            return Ok(visit(tree));
        }
        Ok(self
            .legacy()?
            .iter()
            .fold(0, |f, l| f | attributes(l.palette_index)))
    }
    fn legacy(&self) -> Result<&[ColorLayer]> {
        self.face
            .color_layers(self.glyph.ok_or(Error::INVALID_ARGUMENT)?)
    }
    fn node(&self) -> Result<Node<'_>> {
        let root = match &self.tree {
            Some(nodes) => Node::group(unclipped(nodes).1),
            None => Node::Legacy(self.legacy()?),
        };
        self.path.iter().try_fold(root, |node, &index| {
            node.child(index).ok_or(Error::INVALID_ARGUMENT)
        })
    }
    pub fn element(&self) -> Result<Element<'_>> {
        use Element as E;
        Ok(match self.node()? {
            Node::Legacy([]) | Node::Group([]) => E::None,
            Node::Legacy(layers) => E::Layers(layers.len() as u32),
            Node::LegacyGlyph(l) => E::SolidGlyph(l.glyph, self.color(l.palette_index, 1.)?),
            Node::Group(nodes) => E::Layers(nodes.len() as u32),
            Node::Paint(p) => match p {
                Paint::Transform(matrix, _) => E::Transform(*matrix),
                Paint::ClipGlyph(id, nodes) => match nodes.as_ref() {
                    [Paint::Solid { index, alpha }] => {
                        E::SolidGlyph(*id, self.color(*index, *alpha)?)
                    }
                    _ => E::Glyph(*id),
                },
                Paint::ColorGlyph(id, nodes) => E::ColorGlyph(*id, unclipped(nodes).0),
                Paint::Solid { index, alpha } => E::Solid(self.color(*index, *alpha)?),
                Paint::Gradient {
                    geometry,
                    stops,
                    extend,
                } => E::Gradient(geometry, *extend, stops),
                Paint::Layer(_, nodes) => match nodes.last() {
                    Some(Paint::Layer(mode, _)) => E::Composite(*mode),
                    _ => return Err(Error::FILE_FORMAT),
                },
                Paint::ClipBox(..) => return Err(Error::FILE_FORMAT),
            },
        })
    }
    pub fn first_child(&mut self) -> Result<()> {
        self.node()?.child(0).ok_or(Error::INVALID_ARGUMENT)?;
        self.path.push(0);
        Ok(())
    }
    pub fn next_sibling(&mut self) -> Result<()> {
        let index = self.path.last_mut().ok_or(Error::INVALID_ARGUMENT)?;
        *index += 1;
        if let Err(error) = self.node() {
            *self.path.last_mut().unwrap() -= 1;
            return Err(error);
        }
        Ok(())
    }
    pub fn parent(&mut self) -> Result<()> {
        self.path.pop().map(drop).ok_or(Error::INVALID_ARGUMENT)
    }
    pub fn gradient_stops(&self, first: u32, count: u32) -> Result<&[ColorStop]> {
        let Element::Gradient(_, _, stops) = self.element()? else {
            return Err(Error::INVALID_ARGUMENT);
        };
        let end = first.checked_add(count).ok_or(Error::INVALID_ARGUMENT)?;
        stops
            .get(first as usize..end as usize)
            .ok_or(Error::INVALID_ARGUMENT)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn feature_level_limits_navigation_and_preserves_the_cursor_on_failure() {
        let face = FontFace::from_bytes(font_test_data::COLRV0V1, 0).unwrap();
        assert_eq!(face.paint_feature_level(4), FeatureLevel::None);
        assert_eq!(
            face.paint_feature_level(COLR_PAINT_TREE),
            FeatureLevel::ColrV1
        );
        let mut r = face
            .create_paint_reader(COLR_PAINT_TREE, FeatureLevel::ColrV0)
            .unwrap();
        r.set_current_glyph(148).unwrap();
        assert!(matches!(r.element(), Ok(Element::None)));
        r.set_current_glyph(168).unwrap();
        assert!(matches!(r.element(),Ok(Element::Layers(n)) if n>1));
        r.first_child().unwrap();
        assert!(matches!(r.element(), Ok(Element::SolidGlyph(176, _))));
        r.next_sibling().unwrap();
        assert_eq!(r.first_child(), Err(Error::INVALID_ARGUMENT));
        assert_eq!(r.set_current_glyph(u16::MAX), Err(Error::INVALID_ARGUMENT));
        assert!(matches!(r.element(), Ok(Element::SolidGlyph(175, _))));
        r.parent().unwrap();
        assert_eq!(r.parent(), Err(Error::INVALID_ARGUMENT));
    }
    #[test]
    fn gradient_metadata_uses_the_selected_palette_and_foreground_without_repainting() {
        let mut r = FontFace::from_bytes(font_test_data::COLRV0V1, 0)
            .unwrap()
            .create_paint_reader(COLR_PAINT_TREE, FeatureLevel::ColrV1)
            .unwrap();
        r.set_current_glyph(148).unwrap();
        assert_eq!(r.clip_box(), [100., 250., 900., 950.]);
        assert_eq!(r.glyph_attributes(), Ok(3));
        assert!(matches!(r.element(), Ok(Element::Glyph(148))));
        r.first_child().unwrap();
        let stop = r.gradient_stops(1, 1).unwrap()[0];
        assert_eq!(stop.offset, 0.5);
        assert_eq!(stop.palette_index, FOREGROUND);
        assert!(r.gradient_stops(u32::MAX, 2).is_err());
        assert_eq!(
            r.color(stop.palette_index, stop.alpha).unwrap().value,
            [0.; 4]
        );
        r.set_text_color([1., 0., 0., 0.75]).unwrap();
        assert_eq!(
            r.color(stop.palette_index, stop.alpha).unwrap().value,
            [1., 0., 0., 0.75]
        );
        assert_eq!(r.set_custom_palette(&[]), Err(Error::INVALID_ARGUMENT));
        let custom = vec![[0.1, 0.2, 0.3, 0.5]; r.palette_entry_count() as usize];
        r.set_custom_palette(&custom).unwrap();
        assert_eq!(r.color(1, 0.5).unwrap().value, [0.1, 0.2, 0.3, 0.25]);
        r.set_palette(0).unwrap();
        assert_ne!(r.color(1, 1.).unwrap().value, custom[1]);
    }
    #[test]
    fn composites_enumerate_source_then_backdrop() {
        let mut r = FontFace::from_bytes(font_test_data::COLRV0V1, 0)
            .unwrap()
            .create_paint_reader(COLR_PAINT_TREE, FeatureLevel::ColrV1)
            .unwrap();
        r.set_current_glyph(120).unwrap();
        r.first_child().unwrap();
        r.next_sibling().unwrap();
        assert!(matches!(
            r.element(),
            Ok(Element::Composite(CompositeMode::Clear))
        ));
        r.first_child().unwrap();
        assert!(matches!(r.element(),Ok(Element::Transform(t)) if t[4]==333.5));
        r.next_sibling().unwrap();
        assert_eq!(r.next_sibling(), Err(Error::INVALID_ARGUMENT));
        assert!(matches!(r.element(),Ok(Element::Transform(t)) if t[4]==166.5));
    }
}
