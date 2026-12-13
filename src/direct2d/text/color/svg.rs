use super::*;

#[derive(Hash, PartialEq, Eq)]
struct Key {
    face: u64,
    glyph: u16,
    palette: u32,
    fill: Option<[u32; 5]>,
    stroke: Option<[u32; 5]>,
    width: u32,
    offset: u32,
    dashes: Box<[u32]>,
}

impl Key {
    fn new(face: &FontFace, glyph: u16, palette: u32, style: &SvgGlyphStyle) -> Option<Self> {
        // An absent brush has a stable key. A brush with a mutable image or
        // gradient behind it must be evaluated on every draw.
        let solid = |brush: Option<&Brush>| -> Option<Option<[u32; 5]>> {
            let Some(brush) = brush else {
                return Some(None);
            };
            let [r, g, b, a] = brush.color()?;
            Some(Some([r, g, b, a, brush.opacity()].map(f32::to_bits)))
        };
        Some(Self {
            face: face.identity(),
            glyph,
            palette,
            fill: solid(style.fill())?,
            stroke: solid(style.stroke())?,
            width: style.stroke_width().to_bits(),
            offset: style.dash_offset().to_bits(),
            dashes: style.dashes().iter().map(|v| v.to_bits()).collect(),
        })
    }
}

#[derive(Default)]
pub(super) struct Cache {
    entries: HashMap<Key, Option<Rc<CommandList>>>,
}

impl RenderTarget {
    /// The returned list is in design units, independent of the baseline,
    /// device pixels or em size. A client can retain it past cache eviction.
    pub fn svg_glyph_image(
        &mut self,
        face: &FontFace,
        glyph: u16,
        em_size: f32,
        placement: Matrix,
        brush: &Brush,
        palette: u32,
    ) -> Result<Option<(Rc<CommandList>, Matrix)>> {
        let mut style = self.device().create_svg_glyph_style();
        style.set_fill(Some(brush))?;
        self.styled_svg_glyph_image(face, glyph, em_size, placement, &style, palette)
    }

    pub fn styled_svg_glyph_image(
        &self,
        face: &FontFace,
        glyph: u16,
        em_size: f32,
        placement: Matrix,
        style: &SvgGlyphStyle,
        palette: u32,
    ) -> Result<Option<(Rc<CommandList>, Matrix)>> {
        self.device().validate(style.device())?;
        if !em_size.is_finite() || em_size <= 0. || !placement.0.iter().all(|v| v.is_finite()) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let units = face.metrics().units_per_em;
        let matrix = Matrix::scale([em_size / units as f32; 2]).then(placement);
        if !matrix.0.iter().all(|v| v.is_finite()) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let key = Key::new(face, glyph, palette, style);
        if let Some(key) = key.as_ref()
            && let Some(entry) = self.strikes.borrow().svg.entries.get(key)
        {
            return Ok(entry.clone().map(|commands| (commands, matrix)));
        }
        let (commands, bytes) = match face.glyph_image(glyph, units as u32, Format::Svg as u32) {
            Err(directwrite::Error::NO_COLOR) => (None, 0),
            Err(error) => return Err(error.into()),
            Ok(image) => {
                let entries = if face.palette_count() == 0 {
                    &[][..]
                } else {
                    face.palette_entries(palette, 0, face.palette_entry_count())?
                };
                let doc = self
                    .device()
                    .create_svg_document(image.bytes(), [units as f32; 2])?;
                let (commands, cost) = doc.commands(Some(glyph), Some(style), entries)?;
                (Some(Rc::new(commands)), cost)
            }
        };
        if let Some(key) = key {
            let mut cache = self.strikes.borrow_mut();
            if cache.admit(bytes as u64) {
                cache.svg.entries.insert(key, commands.clone());
            }
        }
        Ok(commands.map(|commands| (commands, matrix)))
    }

    pub fn draw_svg_glyph_run(
        &mut self,
        origin: Point,
        run: &GlyphRun,
        style: &SvgGlyphStyle,
        palette: u32,
    ) {
        if self.capture(|| Command::SvgGlyphs(origin, Rc::new(run.clone()), style.clone(), palette))
            || !self.active()
        {
            return;
        }
        let [mut x, y] = origin;
        let rtl = run.bidi_level & 1 != 0;
        for glyph in &run.glyphs {
            let local = placement([x, y], glyph, rtl, run.sideways);
            match self.styled_svg_glyph_image(
                &run.face,
                glyph.id,
                run.em_size,
                local,
                style,
                palette,
            ) {
                Ok(Some((commands, matrix))) => self.svg_glyph(&commands, matrix, 1.),
                Ok(None) => return self.fail(directwrite::Error::NO_COLOR.into()),
                Err(error) => return self.fail(error),
            }
            x += if rtl { -glyph.advance } else { glyph.advance };
        }
    }

    pub(super) fn svg_glyph(&mut self, commands: &CommandList, placement: Matrix, opacity: f32) {
        let saved = self.state.transform;
        self.set_transform(placement.then(saved));
        if opacity < 1. {
            self.push_layer([-1e15, -1e15, 1e15, 1e15], opacity);
        }
        self.draw_command_list(commands);
        if opacity < 1. {
            self.pop_layer();
        }
        self.set_transform(saved);
    }
}

#[test]
fn svg_glyphs_select_the_requested_element_and_reuse_design_commands_at_new_sizes() {
    // Reuse a complete test face, replacing only its name table with one
    // OpenType SVG record covering two glyphs in a single document.
    let xml=br#"<svg><g id="glyph2"><rect y="-500" width="500" height="500" fill="currentColor"/></g><g id="glyph3"><rect y="-500" width="250" height="500" fill="blue"/></g></svg>"#;
    let mut font = font_test_data::AHEM.to_vec();
    let table = font.len() as u32;
    font.extend(0u16.to_be_bytes());
    font.extend(10u32.to_be_bytes());
    font.extend(0u32.to_be_bytes());
    for value in [1u16, 2, 3] {
        font.extend(value.to_be_bytes())
    }
    font.extend(14u32.to_be_bytes());
    font.extend((xml.len() as u32).to_be_bytes());
    font.extend(xml);
    let count = u16::from_be_bytes([font[4], font[5]]) as usize;
    let mut records = font[12..12 + count * 16]
        .chunks_exact(16)
        .map(<[u8]>::to_vec)
        .collect::<Vec<_>>();
    let record = records
        .iter_mut()
        .find(|record| &record[..4] == b"name")
        .unwrap();
    record[..4].copy_from_slice(b"SVG ");
    record[8..12].copy_from_slice(&table.to_be_bytes());
    record[12..].copy_from_slice(&(24 + xml.len() as u32).to_be_bytes());
    records.sort();
    font[12..12 + count * 16].copy_from_slice(&records.concat());
    let face = FontFace::from_bytes(font, 0).unwrap();
    let (mut gpu, device, mut target) = crate::direct2d::tests::setup();
    let brush = device.create_solid_color_brush([1., 0., 0., 1.]);
    let run = GlyphRun {
        em_size: face.metrics().units_per_em as f32 / 100.,
        face,
        bidi_level: 0,
        sideways: false,
        glyphs: vec![
            Glyph {
                id: 2,
                advance: 6.,
                ..Default::default()
            },
            Glyph {
                id: 3,
                advance: 3.,
                ..Default::default()
            },
        ],
    };
    target.begin_draw();
    target.draw_color_glyph_run([2., 12.], &run, &brush, 0);
    target.end_draw(&mut gpu).unwrap();
    let quads = &gpu.frames[0].quads;
    assert_eq!(quads.len(), 2);
    assert_eq!(quads[0].bounds, [2., 7., 7., 12.]);
    assert_eq!(quads[0].color, [1., 0., 0., 1.]);
    assert_eq!(quads[1].bounds, [8., 7., 11., 12.]);
    assert_eq!(quads[1].color, [0., 0., 1., 1.]);
    assert_eq!(
        target
            .svg_glyph_image(
                &run.face,
                2,
                f32::MAX,
                Matrix::scale([f32::MAX; 2]),
                &brush,
                0
            )
            .err(),
        Some(Error::INVALID_ARGUMENT)
    );
    let mut lookup = |size| {
        target
            .svg_glyph_image(&run.face, 2, size, Matrix::IDENTITY, &brush, 0)
            .unwrap()
            .unwrap()
    };
    let (first, m) = lookup(16.);
    let (larger, m2) = lookup(32.);
    assert!(Rc::ptr_eq(&first, &larger));
    assert_eq!(m.0[0] * 2., m2.0[0]);
    let mut second = device.create_device_context();
    let (shared, _) = second
        .svg_glyph_image(&run.face, 2, 24., Matrix::IDENTITY, &brush, 0)
        .unwrap()
        .unwrap();
    assert!(Rc::ptr_eq(&shared, &first));
    device.set_maximum_color_glyph_cache_memory(0);
    assert!(!Rc::ptr_eq(&shared, &lookup(24.).0));
    device.set_maximum_color_glyph_cache_memory(24 << 20);
    let recached = lookup(24.).0;
    assert!(!Rc::ptr_eq(&recached, &first));
    assert!(Rc::ptr_eq(&recached, &lookup(32.).0));
    brush.set_color([0., 1., 0., 1.]).unwrap();
    assert!(!Rc::ptr_eq(&recached, &lookup(16.).0));
    let weak = Rc::downgrade(&recached);
    drop(recached);
    drop(target);
    drop(second);
    assert!(weak.upgrade().is_none());
    assert_eq!(first.close(), Err(Error::WRONG_STATE));
}
