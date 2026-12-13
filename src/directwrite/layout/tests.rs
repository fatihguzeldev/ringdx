use super::*;
use font_test_data::{NOTOSERIF_AUTOHINT_SHAPING, TOFU, VAZIRMATN_VAR};
fn setup() -> (Factory, TextFormat) {
    let system = Factories::default();
    let mut fallback = Font::new("Fallback", FontFace::from_bytes(TOFU, 0).unwrap()).unwrap();
    fallback.fallback.push(("en-US".into(), 0));
    let primary = Font::new(
        "Primary",
        FontFace::from_bytes(NOTOSERIF_AUTOHINT_SHAPING, 0).unwrap(),
    )
    .unwrap();
    system.refresh(FontCollection::new(vec![primary, fallback]).unwrap());
    let factory = system
        .create_factory(FactoryType::Shared, &FACTORY_IID)
        .unwrap();
    let format = factory
        .text_format("Primary", Default::default(), 16., "en-US")
        .unwrap();
    (factory, format)
}
fn utf16(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}
#[test]
fn logical_hits_respect_ligatures_surrogates_and_visual_order() {
    let (factory, format) = setup();
    let text = utf16("Hfi🙂אב\r\n");
    let layout = factory.text_layout(&text, &format, 1000., 1000.).unwrap();
    assert_eq!(layout.lines().len(), 2);
    assert_eq!(layout.lines().next().unwrap().newline_length, 2);
    assert_eq!(layout.lines().last().unwrap().range, text.len()..text.len());
    let (a, h) = layout.hit_test_position(1, false).unwrap();
    let (b, other) = layout.hit_test_position(2, true).unwrap();
    assert_eq!(h.range, 1..3);
    assert_eq!(h, other);
    assert!(b[0] > a[0]);
    assert_eq!(layout.hit_test_position(4, false).unwrap().1.range, 3..5);
    let (lead, rtl) = layout.hit_test_position(5, false).unwrap();
    let (tail, _) = layout.hit_test_position(5, true).unwrap();
    assert!(lead[0] > tail[0]);
    assert_eq!(
        layout
            .hit_test_point([tail[0] + rtl.width * 0.1, rtl.top + 1.])
            .unwrap(),
        (rtl, true, true)
    );
    let mut required = 0;
    assert_eq!(
        layout.write_hits(0..7, &mut [], &mut required),
        Err(Error::INSUFFICIENT_BUFFER)
    );
    assert_eq!(required, 2);
    assert_eq!(
        layout.hit_test_position(text.len(), false).unwrap().1.range,
        text.len()..text.len()
    );
}
#[derive(Default)]
struct Sink {
    calls: Vec<&'static str>,
    fail: bool,
}
impl TextRenderer for Sink {
    fn pixels_per_dip(&mut self) -> Result<Option<f32>> {
        self.calls.push("snap");
        Ok(Some(2.))
    }
    fn draw_glyph_run(
        &mut self,
        baseline: [f32; 2],
        run: &GlyphRun,
        desc: &RunDescription<'_>,
    ) -> Result<()> {
        assert_eq!((baseline[1] * 2.).fract(), 0.);
        assert_eq!(desc.text.len(), desc.cluster_map.len());
        assert!(!run.glyphs.is_empty());
        self.calls.push("glyphs");
        if self.fail {
            return Err(Error::FILE_NOT_FOUND);
        }
        Ok(())
    }
    fn draw_decoration(&mut self, _: [f32; 2], d: &Decoration) -> Result<()> {
        self.calls.push(if d.strikethrough {
            "strike"
        } else {
            "underline"
        });
        Ok(())
    }
    fn draw_inline_object(
        &mut self,
        _: [f32; 2],
        object: &InlineObject,
        _: Option<u64>,
    ) -> Result<()> {
        assert_eq!(object.id, 5);
        self.calls.push("inline");
        Ok(())
    }
}
const SIGN: InlineObject = InlineObject {
    id: 5,
    width: 6.,
    height: 8.,
    baseline: 6.,
};
#[test]
fn range_edits_preserve_unaffected_paragraphs_and_snapshot_drawing() {
    let (factory, mut format) = setup();
    format.style.underline = true;
    format.style.strikethrough = true;
    let text = utf16("Hfi\nH");
    let mut layout = factory.text_layout(&text, &format, 200., 100.).unwrap();
    let old = layout.clone();
    let mut style = format.style.clone();
    style.inline_object = Some(SIGN);
    assert!(layout.set_style(4..20, style.clone()).is_err());
    layout.set_style(4..5, style).unwrap();
    assert!(Rc::ptr_eq(&layout.paragraphs[0], &old.paragraphs[0]));
    assert!(!Rc::ptr_eq(&layout.paragraphs[1], &old.paragraphs[1]));
    let mut sink = Sink::default();
    layout.draw([0., 0.], &mut sink).unwrap();
    assert_eq!(
        sink.calls,
        ["snap", "glyphs", "underline", "strike", "inline"]
    );
    sink.calls.clear();
    sink.fail = true;
    assert_eq!(old.draw([0., 0.], &mut sink), Err(Error::FILE_NOT_FOUND));
    assert_eq!(sink.calls, ["snap", "glyphs"]);
}
#[test]
fn trim_sign_remembers_the_omitted_range_and_restores_after_font_refresh() {
    let system = Factories::default();
    let factory = system
        .create_factory(FactoryType::Shared, &FACTORY_IID)
        .unwrap();
    let primary = Font::new("A", FontFace::from_bytes(VAZIRMATN_VAR, 0).unwrap()).unwrap();
    system.refresh(FontCollection::new(vec![primary]).unwrap());
    let mut format = factory
        .text_format("missing", Default::default(), 20., "tr-TR")
        .unwrap();
    format.wrapping = Wrapping::NoWrap;
    format.trimming = Some(Trimming::Character(SIGN));
    let text = utf16("AAAAAAAAAAAAA");
    let layout = factory.text_layout(&text, &format, 55., 100.).unwrap();
    let sign = layout.hit_test_position(text.len() - 1, false).unwrap().1;
    assert!(sign.trimmed && sign.inline && sign.range.end == text.len());
    assert!(layout.metrics().width <= 55.);
    system.refresh(FontCollection::default());
    let mut sink = Sink::default();
    layout.draw([0., 0.], &mut sink).unwrap();
    assert_eq!(sink.calls, ["snap", "glyphs", "inline"]);
    assert_eq!(
        factory
            .text_format("A", Default::default(), 16., "en")
            .unwrap_err(),
        Error::NO_FONT
    );
}
#[test]
fn tabs_whitespace_and_wrapping_follow_cluster_boundaries() {
    let (factory, mut format) = setup();
    format.tab_stop = 50.;
    let text = utf16("H\tH  ");
    let layout = factory.text_layout(&text, &format, 1000., 1000.).unwrap();
    let line = layout.lines().next().unwrap();
    assert_eq!(layout.hit_test_position(2, false).unwrap().0[0], 50.);
    assert_eq!(line.trailing_whitespace_length, 2);
    assert!(line.width < line.width_including_trailing_whitespace);
    let wrapped = factory
        .text_layout(&utf16("fifi"), &format, 0., 100.)
        .unwrap();
    assert_eq!(
        wrapped.lines().map(|l| l.range.clone()).collect::<Vec<_>>(),
        [0..2, 2..4]
    );
}

#[test]
fn spacing_adjusts_ligatures_once_and_kerning_preserves_other_style_intervals() {
    let (factory, format) = setup();
    let mut layout = factory
        .text_layout(&utf16("Hfi"), &format, 200., 100.)
        .unwrap();
    let spacing = CharacterSpacing {
        leading: 2.,
        trailing: 1.,
        minimum_advance: 50.,
    };
    layout.set_character_spacing(1..3, spacing).unwrap();
    let h = layout.hit_test_position(1, false).unwrap().1;
    assert_eq!(h.range, 1..3);
    assert_eq!(h.width, 50.);
    layout.set_pair_kerning(0..3, false).unwrap();
    assert!(!layout.pair_kerning(0).unwrap().0);
    assert_eq!(layout.character_spacing(2).unwrap(), (spacing, 1..3));
    assert_eq!(
        layout.character_spacing(0).unwrap().0,
        CharacterSpacing::default()
    );
    assert_eq!(
        layout.set_character_spacing(
            1..3,
            CharacterSpacing {
                leading: f32::NAN,
                ..spacing
            }
        ),
        Err(Error::INVALID_ARGUMENT)
    );
    assert_eq!(layout.character_spacing(1).unwrap().0, spacing);
}

#[test]
fn explicit_fallback_preserves_mapping_precedence_scale_and_unmapped_utf16_length() {
    let (factory, mut format) = setup();
    let face = FontFace::from_bytes(VAZIRMATN_VAR, 0).unwrap();
    let collection = FontCollection::new(vec![Font::new("Small", face.clone()).unwrap()]).unwrap();
    let mapping = FontMapping {
        collection,
        families: vec!["Small".into()],
        ranges: vec![65..=90],
        locale: Some("en".into()),
        base_family: Some("Primary".into()),
        scale: 0.5,
    };
    let mut builder = FontFallbackBuilder::default();
    assert_eq!(
        builder.add_mapping(FontMapping {
            scale: 0.,
            ..mapping.clone()
        }),
        Err(Error::INVALID_ARGUMENT)
    );
    builder.add_mapping(mapping.clone()).unwrap();
    let mut copy = FontFallbackBuilder::default();
    copy.add_mappings(&builder.build());
    copy.add_mapping(FontMapping {
        scale: 2.,
        ..mapping
    })
    .unwrap();
    format.fallback = Some(copy.build());
    let mapped = format.map_characters(&utf16("AAH"));
    assert_eq!((mapped.scale, mapped.length), (0.5, 2));
    assert!(mapped.face.unwrap().same_object(&face));
    let unmapped = format.map_characters(&utf16("🙂🙂H"));
    assert!(unmapped.face.is_none());
    assert_eq!(unmapped.length, 4);
    let layout = factory
        .text_layout(&utf16("AAH"), &format, 100., 100.)
        .unwrap();
    let spans = &layout.lines[0].line.spans;
    assert_eq!(spans[0].run.as_ref().unwrap().em_size, 8.);
    assert_eq!(spans[1].run.as_ref().unwrap().em_size, 16.);
}

#[test]
fn overhangs_are_cached_independently_of_logical_hit_widths() {
    let (factory, format) = setup();
    let mut layout = factory
        .text_layout(&utf16("H"), &format, 100., 100.)
        .unwrap();
    let ink = layout.overhang_metrics().unwrap();
    assert!(ink.right < 0. && ink.bottom < 0.);
    let mut style = format.style.clone();
    style.inline_object = Some(SIGN);
    layout.set_style(0..1, style).unwrap();
    let inline = layout.overhang_metrics().unwrap();
    assert_eq!(inline.right, -94.);
    assert_eq!(inline.bottom, -92.);
    assert_eq!(layout.hit_test_position(0, false).unwrap().1.width, 6.);
}

#[test]
fn one_inline_object_replaces_the_entire_assigned_utf16_range() {
    let (factory, format) = setup();
    let text = utf16("Hfi🙂\tH");
    let mut layout = factory.text_layout(&text, &format, 200., 100.).unwrap();
    layout
        .set_style(
            1..6,
            TextStyle {
                inline_object: Some(SIGN),
                ..format.style
            },
        )
        .unwrap();
    let mut callbacks = Sink::default();
    layout.draw([0.; 2], &mut callbacks).unwrap();
    assert_eq!(callbacks.calls, ["snap", "glyphs", "inline", "glyphs"]);
    let hit = layout.hit_test_position(4, false).unwrap().1;
    assert_eq!(hit.range, 1..6);
    assert_eq!(hit.width, SIGN.width);
    let snapshot = layout.clone();
    layout
        .invalidate_layout(|id| {
            assert_eq!(id, SIGN.id);
            Ok(Some([24., 16., 12.]))
        })
        .unwrap();
    assert_eq!(layout.hit_test_position(4, false).unwrap().1.width, 24.);
    assert_eq!(
        snapshot.hit_test_position(4, false).unwrap().1.width,
        SIGN.width
    );
    assert_eq!(
        layout.invalidate_layout(|_| Ok(Some([10., 4., 5.]))),
        Err(Error::INVALID_ARGUMENT)
    );
    assert_eq!(layout.hit_test_position(4, false).unwrap().1.width, 24.);
}

#[test]
fn paragraph_reflow_keeps_range_styles_and_preserves_old_results_on_failure() {
    let (factory, mut format) = setup();
    let mut layout = factory
        .text_layout(&utf16("word word word"), &format, 500., 500.)
        .unwrap();
    let mut emphasis = format.style.clone();
    emphasis.underline = true;
    layout.set_style(1..4, emphasis).unwrap();
    let original = layout.metrics();
    assert_eq!(
        layout.reflow(&format, [f32::NAN, 200.]),
        Err(Error::INVALID_ARGUMENT)
    );
    assert_eq!(layout.metrics(), original);
    format.wrapping = Wrapping::Character;
    layout.reflow(&format, [25., 200.]).unwrap();
    assert!(layout.metrics().line_count > 1);
    assert!(layout.style_at(1).unwrap().0.underline);
    assert!(!layout.style_at(4).unwrap().0.underline);
}

#[test]
fn vertical_layout_maps_mixed_clusters_to_columns_and_preserves_hits_on_reflow() {
    #[derive(Default)]
    struct Vertical(Vec<(bool, usize, [f32; 2])>);
    impl TextRenderer for Vertical {
        fn draw_glyph_run(
            &mut self,
            origin: [f32; 2],
            run: &GlyphRun,
            description: &RunDescription<'_>,
        ) -> Result<()> {
            assert!(description.vertical);
            self.0
                .push((run.sideways, description.text_position, origin));
            Ok(())
        }
    }
    let (factory, mut format) = setup();
    format.vertical_flow = Some(VerticalFlow::RightToLeft);
    format.wrapping = Wrapping::NoWrap;
    let text: Vec<_> = "A日\nA".encode_utf16().collect();
    let mut layout = factory.text_layout(&text, &format, 160., 120.).unwrap();
    let mut painter = Vertical::default();
    layout.draw([0.; 2], &mut painter).unwrap();
    assert_eq!(
        painter
            .0
            .iter()
            .map(|&(upright, pos, _)| (upright, pos))
            .collect::<Vec<_>>(),
        [(false, 0), (true, 1), (false, 3)]
    );
    assert!(painter.0[0].2[0] > painter.0[2].2[0]);
    assert!(painter.0[1].2[1] > painter.0[0].2[1]);
    assert_eq!(layout.bounds(), [160., 120.]);
    for i in [0, 1, 3] {
        let (lead, hit) = layout.hit_test_position(i, false).unwrap();
        let (tail, _) = layout.hit_test_position(i, true).unwrap();
        assert_eq!(lead[0], tail[0]);
        assert!(lead[1] < tail[1]);
        let p = [hit.left + hit.width * 0.5, hit.top + hit.height * 0.75];
        assert_eq!(layout.hit_test_point(p).unwrap(), (hit, true, true));
    }
    assert!(layout.overhang_metrics().unwrap().left.is_finite());
    format.vertical_flow = Some(VerticalFlow::LeftToRight);
    format.stacked = true;
    layout.reflow(&format, [160., 120.]).unwrap();
    let mut painter = Vertical::default();
    layout.draw([0.; 2], &mut painter).unwrap();
    assert!(painter.0.iter().all(|r| r.0));
    assert!(painter.0[0].2[0] < painter.0[2].2[0]);
    assert!(
        layout
            .hit_test_range(0..2)
            .unwrap()
            .iter()
            .all(|h| h.vertical)
    );
}

#[test]
fn bottom_to_top_rotates_latin_upward_and_advances_upright_cells_from_the_bottom() {
    #[derive(Default)]
    struct Runs(Vec<(bool, bool, u8, f32)>);
    impl TextRenderer for Runs {
        fn draw_glyph_run(
            &mut self,
            origin: [f32; 2],
            run: &GlyphRun,
            desc: &RunDescription<'_>,
        ) -> Result<()> {
            self.0.push((
                desc.counter_clockwise,
                run.sideways,
                run.bidi_level,
                origin[1],
            ));
            Ok(())
        }
    }
    let (factory, mut format) = setup();
    format.bottom_to_top = true;
    format.wrapping = Wrapping::NoWrap;
    format.vertical_flow = Some(VerticalFlow::RightToLeft);
    let text: Vec<_> = "AB日\nA".encode_utf16().collect();
    let mut layout = factory.text_layout(&text, &format, 180., 200.).unwrap();
    let mut runs = Runs::default();
    layout.draw([0.; 2], &mut runs).unwrap();
    assert_eq!(runs.0.len(), 3);
    assert!(matches!(runs.0[1],(true,false,0,y) if (y-200.).abs()<0.0001));
    assert!(matches!(runs.0[0],(false,true,1,y) if y<200.));
    for i in [0, 1, 2, 4] {
        let (lead, hit) = layout.hit_test_position(i, false).unwrap();
        assert!(lead[1] > hit.point(true)[1]);
        let p = [hit.left + hit.width * 0.5, hit.top + hit.height * 0.1];
        assert_eq!(layout.hit_test_point(p).unwrap(), (hit, true, true));
    }
    assert!(layout.overhang_metrics().unwrap().bottom.is_finite());
    format.vertical_flow = None;
    layout.reflow(&format, [180., 200.]).unwrap();
    let (_, first) = layout.hit_test_position(0, false).unwrap();
    let (_, last) = layout.hit_test_position(4, false).unwrap();
    assert!(first.top > last.top);
    for h in [first, last] {
        let p = [h.left + h.width * 0.75, h.top + h.height * 0.5];
        assert_eq!(layout.hit_test_point(p).unwrap(), (h, true, true));
    }
}

#[test]
fn final_line_wrap_and_optical_edges_preserve_measured_clusters() {
    let (factory, mut format) = setup();
    format.wrapping = Wrapping::Character;
    let text = utf16("HHHH");
    let plain = factory.text_layout(&text, &format, 1000., 1000.).unwrap();
    let w = plain.metrics().width;
    let h = plain.metrics().height;
    let mut layout = factory.text_layout(&text, &format, w * 0.55, h).unwrap();
    assert_eq!(layout.metrics().line_count, 2);
    format.last_line_wrapping = false;
    format.optical_alignment = true;
    layout.reflow(&format, [w * 0.55, h]).unwrap();
    assert_eq!(layout.metrics(), plain.metrics());
    assert_eq!(
        layout.hit_test_position(0, false).unwrap().1.width,
        plain.hit_test_position(0, false).unwrap().1.width
    );
    assert!(layout.overhang_metrics().unwrap().left.abs() < 1e-4);
    format.alignment = Alignment::Trailing;
    layout.reflow(&format, [w * 0.55, h]).unwrap();
    assert!(layout.overhang_metrics().unwrap().right.abs() < 1e-4);
}

#[test]
fn justified_lines_share_cluster_advances_between_breaks_hits_and_paint() {
    let face = FontFace::from_bytes(font_test_data::AHEM, 0).unwrap();
    let mut fmt = TextFormat::new(face, 10., "en").unwrap();
    fmt.alignment = Alignment::Justified;
    let layout =
        TextLayout::new(TextAnalyzer::default(), &utf16("A A A"), &fmt, 35., 100.).unwrap();
    assert_eq!(layout.lines().len(), 2);
    let first = layout.lines().next().unwrap();
    assert_eq!(first.width, 35.);
    assert_eq!(layout.lines().last().unwrap().width, 10.);
    assert_eq!(layout.hit_test_position(2, false).unwrap().0[0], 25.);
    assert_eq!(layout.clusters().nth(1).unwrap().width, 15.);
    let painted: Vec<f32> = layout.lines[0]
        .line
        .spans
        .iter()
        .flat_map(|s| {
            s.run
                .iter()
                .flat_map(|r| r.glyphs.iter().map(|g| g.advance))
        })
        .collect();
    assert_eq!(painted, [10., 15., 10., 10.]);
}

#[test]
fn path_trimming_preserves_the_requested_suffix_and_all_logical_hits() {
    let (factory, mut format) = setup();
    format.wrapping = Wrapping::NoWrap;
    format.trimming = Some(Trimming::Character(SIGN));
    format.trimming_delimiter = Some(('/', 2));
    let text = utf16("HHHHHHHHHHHH/H/H");
    let layout = factory.text_layout(&text, &format, 80., 64.).unwrap();
    let sign = layout.hit_test_position(11, false).unwrap().1;
    assert!(sign.trimmed && sign.inline);
    assert_eq!(sign.range.end, 12);
    for i in 12..16 {
        let hit = layout.hit_test_position(i, false).unwrap().1;
        assert_eq!(hit.range, i..i + 1);
        assert!(!hit.trimmed && !hit.inline);
    }
    assert!(layout.metrics().width <= 80.);
}

#[test]
fn axis_ranges_survive_other_edits_and_override_automatic_optical_size() {
    let (factory, _) = setup();
    let face = FontFace::from_bytes(font_test_data::AMSTELVAR_AVAR2_A, 0).unwrap();
    assert!(face.axes().iter().any(|axis| axis.tag == *b"opsz"));
    let mut format = TextFormat::new(face, 32., "en").unwrap();
    format.automatic_optical_size = true;
    let mut layout = factory
        .text_layout(&utf16("AAA"), &format, 400., 100.)
        .unwrap();
    let optical = |layout: &TextLayout| {
        layout.lines[0]
            .line
            .spans
            .iter()
            .filter_map(|s| s.run.as_ref())
            .map(|run| {
                run.face
                    .axis_coordinates()
                    .find(|(t, _)| *t == *b"opsz")
                    .unwrap()
                    .1
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(optical(&layout), vec![24.]);
    let requested = [(*b"opsz", 48.), (*b"wght", 580.), (*b"XXXX", 1.)];
    layout.set_font_axis_values(1..3, requested.into()).unwrap();
    assert_eq!(optical(&layout), vec![24., 48.]);
    layout
        .edit_style(0..2, |s| {
            Rc::new(TextStyle {
                em_size: 40.,
                ..s.clone()
            })
        })
        .unwrap();
    assert_eq!(optical(&layout), vec![30., 48., 48.]);
    assert_eq!(layout.font_axis_values(2).unwrap(), (&requested[..], 1..3));
    assert_eq!(
        layout.set_font_axis_values(0..3, [(*b"wght", f32::NAN)].into()),
        Err(Error::INVALID_ARGUMENT)
    );
    assert_eq!(layout.font_axis_values(0).unwrap(), (&[][..], 0..1));
}
