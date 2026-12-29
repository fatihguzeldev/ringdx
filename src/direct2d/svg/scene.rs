use super::{
    geometry::{length, transform},
    paint::Style,
    *,
};
use crate::direct2d::geometry::{FillMode, Geometry};

pub(super) struct Scene<'a> {
    pub doc: &'a SvgDocument,
    pub viewport: Point,
    pub context: Option<&'a SvgGlyphStyle>,
    pub palette: &'a [Color],
    commands: CommandList,
    path: Vec<usize>,
    byte_budget: usize,
    nodes: usize,
    segments: usize,
    pub gradient_budget: usize,
    layers: usize,
}

impl SvgDocument {
    pub(in crate::direct2d) fn commands(
        &self,
        glyph: Option<u16>,
        context: Option<&SvgGlyphStyle>,
        palette: &[Color],
    ) -> Result<(CommandList, usize)> {
        let Some(index) = self.root else {
            if glyph.is_some() {
                return Err(INVALID);
            }
            let empty = self.device.create_command_list();
            empty.close()?;
            return Ok((empty, 0));
        };
        let root = &self.elements[index];
        let (viewport, base) = root.viewbox(self.viewport)?;
        let mut scene = Scene {
            doc: self,
            viewport,
            context,
            palette,
            commands: self.device.create_command_list(),
            path: Vec::new(),
            byte_budget: MAX_BYTES * 2,
            nodes: MAX_NODES,
            segments: 65_536,
            gradient_budget: 256,
            layers: 0,
        };
        let selected = if let Some(glyph) = glyph {
            Some(
                self.find_element_by_id(&format!("glyph{glyph}"))
                    .ok_or(INVALID)?,
            )
        } else {
            scene.commands.record(Command::PushClip(
                [0., 0., self.viewport[0], self.viewport[1]],
                Antialias::Aliased,
            ))?;
            None
        };
        scene.visit(index, base, Style::default(), selected)?;
        if glyph.is_none() {
            scene.commands.record(Command::PopClip)?
        }
        scene.commands.close()?;
        // Estimate retained geometry, layer descriptors and gradient images so
        // the glyph cache is bounded by expanded work even for compact <use> trees.
        let cost = (MAX_NODES - scene.nodes) * 1024
            + (65536 - scene.segments) * 64
            + (256 - scene.gradient_budget) * 8192;
        Ok((scene.commands, cost))
    }
}

impl RenderTarget {
    pub fn draw_svg_document(&mut self, doc: &SvgDocument) {
        if let Err(error) = self.device().validate(doc.device()) {
            return self.fail(error);
        }
        match doc.commands(None, None, &[]) {
            Ok((list, _)) => self.draw_command_list(&list),
            Err(error) => self.fail(error),
        }
    }
}

impl<'a> Scene<'a> {
    // Count expanded references in addition to the original XML size.
    pub fn charge(&mut self, element: &Element) -> Result<()> {
        self.nodes = self.nodes.checked_sub(1).ok_or(INVALID)?;
        self.byte_budget = self
            .byte_budget
            .checked_sub(element.weight())
            .ok_or(INVALID)?;
        Ok(())
    }

    fn mask(&mut self, text: &str) -> Result<Option<Geometry>> {
        let Some(id) = text
            .strip_prefix("url(#")
            .and_then(|s| s.strip_suffix(')'))
            .and_then(|s| self.doc.find_element_by_id(s))
        else {
            return Ok(None);
        };
        let clip = &self.doc.elements[id];
        if clip.name != "clipPath" {
            return Err(INVALID);
        }
        self.charge(clip)?;
        let matrix = transform(clip.attr("transform"))?;
        let factory = self.doc.device.factory();
        let mut children = vec![];
        for &index in &clip.children {
            let child = &self.doc.elements[index];
            self.charge(child)?;
            if let Some(g) = child.shape(
                factory,
                self.viewport,
                FillMode::Winding,
                &mut self.segments,
            )? {
                let m = transform(child.attr("transform"))?.then(matrix);
                children.push(factory.create_transformed_geometry(&g, m)?);
            }
        }
        Ok(Some(
            factory.create_geometry_group(FillMode::Winding, &children)?,
        ))
    }

    fn visit(
        &mut self,
        id: usize,
        parent: Matrix,
        style: Style<'a>,
        selected: Option<usize>,
    ) -> Result<()> {
        if self.path.contains(&id) {
            return Err(Error::CYCLIC_GRAPH);
        }
        if self.path.len() >= MAX_DEPTH {
            return Err(INVALID);
        }
        let el = &self.doc.elements[id];
        self.charge(el)?;
        if el.property("display") == Some("none") {
            return Ok(());
        }
        let unit = self.viewport[0].hypot(self.viewport[1]) / 2f32.sqrt();
        let style = style.inherit(el, unit, self.context)?;
        let m = transform(el.attr("transform"))?.then(parent);
        if !m.0.iter().all(|v| v.is_finite()) {
            return Err(INVALID);
        }
        let opacity = length(el.property("opacity").unwrap_or("1"), 1.)?.clamp(0., 1.);
        if opacity == 0. {
            return Ok(());
        }
        let mask = self.mask(el.property("clip-path").unwrap_or("none"))?;
        let layer = opacity != 1. || mask.is_some();
        if layer {
            if self.layers >= 8 {
                return Err(INVALID);
            }
            self.layers += 1;
            self.commands.record(Command::Transform(m))?;
            self.commands.record(Command::PushLayerWith(
                LayerParameters {
                    bounds: [-1e15, -1e15, 1e15, 1e15],
                    opacity,
                    geometry: mask,
                    mask_transform: Matrix::IDENTITY,
                    mask_antialias: Antialias::PerPrimitive,
                    opacity_brush: None,
                },
                None,
                LayerOptions::default(),
            ))?;
        }
        self.path.push(id);
        match el.name.as_str() {
            "svg" | "g" | "symbol" => {
                if let Some(glyph) = selected.filter(|g| *g != id) {
                    self.visit(glyph, m, style, None)?;
                } else {
                    for &child in &el.children {
                        if self.doc.elements[child].name != "symbol" {
                            self.visit(child, m, style, None)?;
                        }
                    }
                }
            }
            "use" => {
                if let Some(target) = el
                    .attr("href")
                    .and_then(|s| s.strip_prefix('#'))
                    .and_then(|name| self.doc.find_element_by_id(name))
                {
                    let offset = [
                        el.length("x", self.viewport[0], 0.)?,
                        el.length("y", self.viewport[1], 0.)?,
                    ];
                    self.visit(target, Matrix::translation(offset).then(m), style, None)?;
                }
            }
            _ if !style.hidden => {
                let factory = self.doc.device.factory();
                if let Some(shape) =
                    el.shape(factory, self.viewport, style.fill_mode, &mut self.segments)?
                {
                    self.commands.record(Command::Transform(m))?;
                    if let Some(fill) =
                        self.brush(&shape, style.fill, style.color, style.fill_opacity)?
                    {
                        self.commands
                            .record(Command::Geometry(shape.clone(), fill))?;
                    }
                    if style.stroke_width > 0.
                        && let Some(stroke) =
                            self.brush(&shape, style.stroke, style.color, style.stroke_opacity)?
                    {
                        let desc = style.stroke_style(unit, self.context)?;
                        let stroke_style = factory.create_stroke_style(desc)?;
                        self.commands.record(Command::Stroke(
                            shape,
                            stroke,
                            style.stroke_width,
                            Some(stroke_style),
                        ))?;
                    }
                }
            }
            _ => {}
        }
        self.path.pop();
        if layer {
            self.commands.record(Command::PopLayer)?;
            self.layers -= 1;
        }
        Ok(())
    }
}

#[test]
fn inherited_styles_clips_and_use_capture_values_before_document_mutation() {
    let (mut gpu, d, mut target) = crate::direct2d::tests::setup();
    let mut doc=d.create_svg_document(br##"<svg viewBox="0 0 10 10">
      <defs>
        <path id="tile" d="M0 0 h4 v3 h-4 z"/>
        <clipPath id="clip"><rect width="9" height="9"/></clipPath>
      </defs>
      <g id="group" color="red" fill="currentColor" transform="translate(1 1)" opacity="0.5" clip-path="url(#clip)">
        <use href="#tile" x="1" y="2"/>
        <use href="#tile" x="3" fill="blue" style="fill: #00ff00" />
      </g>
    </svg>"##,[20.,20.]).unwrap();
    let list = Rc::new(d.create_command_list());
    let original = target.target().unwrap();
    target.set_command_target(&list).unwrap();
    target.begin_draw();
    target.draw_svg_document(&doc);
    target.end_draw(&mut gpu).unwrap();
    list.close().unwrap();
    doc.set_attribute(doc.find_element_by_id("group").unwrap(), "color", "blue")
        .unwrap();
    target.set_target(Some(&original));
    target.begin_draw();
    target.draw_command_list(&list);
    target.draw_svg_document(&doc);
    target.end_draw(&mut gpu).unwrap();
    let quads = &gpu.frames[0].quads;
    assert_eq!(quads.len(), 8);
    assert_eq!(quads[1].bounds, [2., 4., 10., 10.]);
    assert_eq!(quads[1].color, [1., 0., 0., 1.]);
    assert_eq!(quads[2].color, [0., 1., 0., 1.]);
    assert_eq!(quads[3].color, [0.5; 4]);
    assert_eq!(quads[5].color, [0., 0., 1., 1.]);
    assert!(gpu.frames[0].spans.iter().any(|s| s.mask.is_some()));
}

#[test]
fn symbols_render_only_at_the_use_site() {
    let (mut gpu, d, mut target) = crate::direct2d::tests::setup();
    let doc = d.create_svg_document(
        br##"<svg><symbol id="s"><rect width="2" height="2"/></symbol><use href="#s" x="4"/></svg>"##,
        [10.; 2],
    ).unwrap();
    target.begin_draw();
    target.draw_svg_document(&doc);
    target.end_draw(&mut gpu).unwrap();
    let quads = &gpu.frames[0].quads;
    assert_eq!(quads.len(), 1);
    assert_eq!(quads[0].bounds, [4., 0., 6., 2.]);
}

#[test]
fn references_are_bounded_before_publishing_any_draw_commands() {
    let (_, d, _) = crate::direct2d::tests::setup();
    let cycle = d
        .create_svg_document(
            br##"<svg><use id="a" href="#b"/><use id="b" href="#a"/></svg>"##,
            [10.; 2],
        )
        .unwrap();
    assert!(matches!(
        cycle.commands(None, None, &[]),
        Err(Error::CYCLIC_GRAPH)
    ));
    let mut xml = r##"<svg><defs><path id="a0" d="M0 0H1V1Z"/>"##.to_string();
    for i in 0..16 {
        xml.push_str(&format!(
            r##"<g id="a{}"><use href="#a{i}"/><use href="#a{i}"/></g>"##,
            i + 1
        ));
    }
    xml.push_str(r##"</defs><use href="#a16"/></svg>"##);
    let many = d.create_svg_document(xml.as_bytes(), [10.; 2]).unwrap();
    assert!(matches!(many.commands(None, None, &[]), Err(INVALID)));
}

#[test]
fn gradient_strokes_and_smooth_path_segments_use_native_shapes() {
    let (mut gpu, d, mut target) = crate::direct2d::tests::setup();
    let doc=d.create_svg_document(br##"<svg>
      <defs>
        <linearGradient id="r"><stop stop-color="red"/><stop offset="100%" stop-color="blue"/></linearGradient>
        <radialGradient id="s"><stop stop-color="blue"/><stop offset="1" stop-color="white"/></radialGradient>
      </defs>
      <path d="M1 8 Q2 2 5 6 T10 8 A 2 2 0 0 1 12 10 C12 15 7 15 5 11 S1 10 1 8 Z"
        fill="url(#r)" stroke="url(#s)" stroke-width="2" stroke-dasharray="1,2,3"/>
    </svg>"##,[16.;2]).unwrap();
    target.begin_draw();
    target.draw_svg_document(&doc);
    target.end_draw(&mut gpu).unwrap();
    assert_eq!(gpu.frames[0].quads.len(), 2);
    assert!(gpu.frames[0].spans.iter().all(|s| s.source.is_some()));
}

#[test]
fn static_svg_elements_survive_serialization_and_emit_visible_shapes() {
    for body in [
        r#"<rect width="6" height="6"/>"#,
        r#"<circle cx="4" cy="4" r="3"/>"#,
        r#"<ellipse cx="4" cy="4" rx="2" ry="3"/>"#,
        r#"<path d="M1 1H7V7Z"/>"#,
        r#"<line x1="1" y1="1" x2="7" y2="7" stroke="red"/>"#,
        r#"<polygon points="1,1 7,1 4,6"/>"#,
        r#"<polyline points="1,1 7,1 4,6" stroke="green"/>"#,
        r##"<defs><symbol id="s"><path d="M1 1H7V7Z"/></symbol></defs><g><title>t</title><desc>d</desc><use href="#s"/></g>"##,
        r##"<clipPath id="c"><circle cx="4" cy="4" r="2"/></clipPath><rect width="8" height="8" clip-path="url(#c)"/>"##,
        r##"<linearGradient id="g"><stop offset="0" stop-color="red"/><stop offset="1" stop-color="green"/></linearGradient><rect width="8" height="8" fill="url(#g)"/>"##,
        r##"<radialGradient id="g"><stop offset="0" stop-color="red"/><stop offset="1" stop-color="green"/></radialGradient><rect width="8" height="8" fill="url(#g)"/>"##,
    ] {
        let (mut gpu, device, mut target) = crate::direct2d::tests::setup();
        let input = format!("<svg>{body}</svg>");
        let doc = device
            .create_svg_document(input.as_bytes(), [8.; 2])
            .unwrap();
        let roundtrip = device
            .create_svg_document(doc.serialize().as_bytes(), [8.; 2])
            .unwrap();
        target.begin_draw();
        target.draw_svg_document(&roundtrip);
        target.end_draw(&mut gpu).unwrap();
        assert!(!gpu.frames[0].quads.is_empty(), "{body}");
    }
    let (_, device, _) = crate::direct2d::tests::setup();
    for name in [
        "script",
        "animate",
        "animateTransform",
        "set",
        "foreignObject",
        "style",
    ] {
        let input = format!("<svg><{name}/></svg>");
        let doc = device
            .create_svg_document(input.as_bytes(), [8.; 2])
            .unwrap();
        assert!(
            doc.children(doc.root().unwrap()).unwrap().is_empty(),
            "{name}"
        );
        assert!(!doc.serialize().contains(&format!("<{name}")), "{name}");
    }
}
