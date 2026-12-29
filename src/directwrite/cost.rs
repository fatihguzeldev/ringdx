//! Reproducible native workloads. Run with --release --ignored --nocapture
//! --test-threads=1. The allocation window excludes sample storage and output.
use super::*;
use crate::test_alloc;
use std::{cell::Cell, hint::black_box, rc::Rc, time::Instant};

const PROBE: &[u8] = include_bytes!("../../tests/support/fonts/probe.ttf");

#[derive(Clone, Copy, Default, Debug)]
pub(super) struct Counts {
    pub faces: u32,
    pub metrics: u32,
    pub palettes: u32,
    pub guest_reads: u32,
    pub shapes: u32,
    pub units: u32,
    pub names: u32,
    pub comparisons: u32,
    pub candidates: u32,
}
thread_local! { static COUNTS: Cell<Counts> = Cell::new(Counts::default()); }

pub(super) fn note(update: impl FnOnce(&mut Counts)) {
    let mut counts = COUNTS.get();
    update(&mut counts);
    COUNTS.set(counts);
}

fn sample<T>(
    label: &str,
    count: usize,
    mut op: impl FnMut(usize) -> T,
) -> (Counts, test_alloc::Stats) {
    let mut ticks = vec![0u64; count];
    COUNTS.take();
    let (_, alloc) = test_alloc::measure(|| {
        for (i, t) in ticks.iter_mut().enumerate() {
            let start = Instant::now();
            black_box(op(i));
            *t = start.elapsed().as_nanos() as u64;
        }
    });
    let counts = COUNTS.take();
    ticks.sort_unstable();
    let q = |pct: usize| ticks[(count * pct).div_ceil(100) - 1];
    println!(
        "{label} count={count} ns={} p50={} p95={} p99={} {alloc:?} {counts:?}",
        ticks.iter().sum::<u64>(),
        q(50),
        q(95),
        q(99)
    );
    (counts, alloc)
}

struct Source;
impl FileLoader for Source {
    fn open(&self, _: &[u8]) -> Result<Rc<dyn FontStream>> {
        Ok(Rc::new(Source))
    }
}
impl FontStream for Source {
    fn file_size(&self) -> Result<u64> {
        Ok(PROBE.len() as u64)
    }
    fn revision(&self) -> Result<u64> {
        Ok(1)
    }
    fn read_fragment(&self, offset: u64, len: usize) -> Result<Box<dyn AsRef<[u8]> + '_>> {
        note(|c| c.guest_reads += 1);
        assert_eq!((offset, len), (0, PROBE.len()));
        Ok(Box::new(PROBE))
    }
}

fn setup() -> (Factory, FontFace) {
    let factory = Factories::default()
        .create_factory(FactoryType::Shared, &FACTORY_IID)
        .unwrap();
    let loader: Rc<dyn FileLoader> = Rc::new(Source);
    factory.register_file_loader(loader.clone()).unwrap();
    let mut face = None;
    let (cold, _) = sample("face-load", 1, |_| {
        face = Some(
            factory
                .custom_font_file(&loader, b"probe")
                .unwrap()
                .face(0)
                .unwrap(),
        )
    });
    assert_eq!((cold.faces, cold.guest_reads), (1, 1));
    (factory, face.unwrap())
}

#[test]
fn hot_metrics_and_indexed_fallback_avoid_guest_reads_and_allocations() {
    let (_, face) = setup();
    let metrics = |_: usize| {
        black_box(face.extended_metrics());
        let mut out = [0; 2];
        face.kerning_pair_adjustments(black_box(&[2, 3]), &mut out)
            .unwrap();
        assert_eq!(out, [-48, 0]);
    };
    assert_eq!(sample("metrics-first", 1, metrics).0.metrics, 1);
    let (counts, alloc) = sample("metrics-pairs", 10_000, metrics);
    assert_eq!(
        (
            counts.guest_reads,
            counts.metrics,
            counts.faces,
            alloc.calls
        ),
        (0, 0, 0, 0)
    );

    let base = FontCollection::new(
        (0..1000)
            .map(|i| Font::new(&format!("Family {i}"), face.clone()).unwrap())
            .collect(),
    )
    .unwrap();
    assert_eq!(base.families().len(), 1000);
    let target = FontFace::from_bytes(PROBE, 0).unwrap();
    let supplemental =
        FontCollection::new(vec![Font::new("Joined", target.clone()).unwrap()]).unwrap();
    let mut builder = FontFallbackBuilder::default();
    builder
        .add_mapping(FontMapping {
            families: vec!["Joined".into()],
            collection: supplemental,
            ranges: vec![0x41..=0x56],
            scale: 1.25,
            locale: Some("en".into()),
            base_family: None,
        })
        .unwrap();
    let fallback = builder.build();
    let missing = FontCollection::default();
    let lookup = |i: usize| {
        let (base, code, expected, scale) = if i.is_multiple_of(2) {
            (&base, b'A', &face, 1.)
        } else {
            (&missing, b'V', &target, 1.25)
        };
        let (len, got, s) = fallback.map_prefix(
            base,
            black_box("Family 999"),
            Default::default(),
            "en-US",
            &[code.into()],
        );
        assert_eq!((len, s), (1, scale));
        assert!(got.unwrap().1.same_object(expected));
    };
    sample("family-first", 2, lookup);
    let (counts, alloc) = sample("family-range", 10_000, lookup);
    assert_eq!((counts.names, counts.candidates), (10_000, 5_000));
    assert_eq!((counts.guest_reads, counts.faces, alloc.calls), (0, 0, 0));
}

#[test]
fn complexity_consumes_each_cluster_once_including_the_first_non_latin_tail() {
    let face = FontFace::from_bytes(font_test_data::AHEM, 0).unwrap();
    let mut text = vec![b'A' as u16; 20_000];
    text.extend("h\u{301}".encode_utf16());
    let (counts, _) = sample("complexity", 1, |_| {
        let (simple, n, ids) = face.text_complexity(&text).unwrap();
        assert!(simple);
        assert_eq!((n, ids.len()), (20_000, 20_000));
    });
    assert_eq!(counts.units as usize, text.len());
}

#[test]
#[ignore = "native layout and fallback profile"]
fn mixed_layouts_document_edit_vertical_runs_and_justification() {
    let (factory, face) = setup();
    let arabic = FontFace::from_bytes(font_test_data::VAZIRMATN_VAR, 0).unwrap();
    let mut fmt = TextFormat::new(face.clone(), 16., "en-US").unwrap();
    let mut fallback = FontFallbackBuilder::default();
    fallback
        .add_mapping(FontMapping {
            collection: FontCollection::new(vec![Font::new("Arabic", arabic.clone()).unwrap()])
                .unwrap(),
            families: vec!["Arabic".into()],
            ranges: vec![0x600..=0x6ff],
            locale: None,
            base_family: None,
            scale: 1.,
        })
        .unwrap();
    fmt.fallback = Some(fallback.build());
    let text: Vec<_> = "AV कि 👩‍💻 سلام ภาษาไทย i "
        .encode_utf16()
        .cycle()
        .take(80)
        .collect();
    let layout = |_: usize| {
        factory
            .text_layout(black_box(&text), &fmt, 280., 1000.)
            .unwrap()
    };
    let (cold, _) = sample("layout-first", 1, layout);
    assert!(cold.shapes > 0 && cold.candidates > 0);
    let (warm, _) = sample("layout-80", 1000, layout);
    assert_eq!((warm.guest_reads, warm.faces, warm.shapes), (0, 0, 0));
    let ready = layout(0);
    let (hit, _) = sample("hit-80", 10_000, |i| {
        ready.hit_test_position(i % 80, false).unwrap()
    });
    assert_eq!(hit.shapes, 0);
    let long = text.repeat(250);
    let mut document = None;
    sample("document-20k", 1, |_| {
        document = Some(factory.text_layout(&long, &fmt, 512., 100_000.).unwrap())
    });
    let mut document = document.unwrap();
    let mut style = document.style_at(10_000).unwrap().0.clone();
    style.em_size = 20.;
    let (edit, _) = sample("edit-20k", 1, |_| {
        document.set_style(10_000..10_002, style.clone()).unwrap()
    });
    assert_eq!(document.text(), long);
    assert_eq!(document.style_at(10_000).unwrap().0.em_size, 20.);
    assert_eq!(document.style_at(10_002).unwrap().0.em_size, 16.);
    assert_eq!((edit.faces, edit.guest_reads), (0, 0));
    let analyzer = factory.text_analyzer();
    let options = RunOptions {
        script: Script::Latin,
        locale: "en",
        bidi_level: 0,
        em_size: 16.,
        typography: &Default::default(),
        measuring_mode: MeasuringMode::Natural,
    };
    let mut latin = vec![b'A' as u16; 20_000];
    latin.extend("i\u{301}".encode_utf16());
    let shape = |_: usize| analyzer.shape(&face, &latin, options.clone()).unwrap();
    assert_eq!(sample("long-shape-first", 1, shape).0.shapes, 1);
    assert_eq!(sample("long-shape", 30, shape).0.shapes, 0);
    let short = |_: usize| {
        analyzer
            .shape_vertical(&face, &[65, 86], options.clone())
            .unwrap()
    };
    let (vertical, _) = sample("vertical", 1000, short);
    assert_eq!(vertical.shapes, 1);
    let mut justified = TextFormat::new(arabic, 16., "ar").unwrap();
    justified.rtl = true;
    justified.alignment = Alignment::Justified;
    let sentence: Vec<_> = "سلام عليكم سلام عليكم".encode_utf16().collect();
    let line = |_: usize| {
        let layout = factory
            .text_layout(&sentence, &justified, 100., 200.)
            .unwrap();
        assert!(layout.lines().len() >= 2);
        assert!((layout.lines().next().unwrap().width - 100.).abs() <= 1. / 64.);
        layout
    };
    sample("justify-first", 1, line);
    assert_eq!(sample("justify-lines", 1000, line).0.shapes, 0);
}

#[test]
#[ignore = "10k distinct files and two sizes of color glyph workloads"]
fn large_set_variable_instances_and_palette_runs() {
    let (load, _) = sample("set-10k", 1, |_| {
        let mut builder = FontSetBuilder::default();
        for revision in 0..10_000 {
            builder.add_file(&FontFile::new(PROBE, revision)).unwrap();
        }
        let set = builder.snapshot().unwrap();
        assert_eq!(set.len(), 10_000);
        assert_eq!(set.font(9999).unwrap().face.file().revision(), 9999);
        set
    });
    assert_eq!(load.faces, 10_000);
    let mut builder = FontSetBuilder::default();
    let base = FontFace::from_bytes(font_test_data::VAZIRMATN_VAR, 0).unwrap();
    let mut faces = Vec::new();
    for i in 0..32 {
        let weight = 100. + 25. * i as f32;
        let face = base.with_axes(&[(*b"wght", weight)]).unwrap();
        builder
            .add_font(
                face.clone(),
                vec![FontProperty {
                    id: 1,
                    value: "Variable".into(),
                    locale: String::new(),
                }],
                vec![FontAxisRange {
                    tag: *b"wght",
                    min: weight,
                    max: weight,
                }],
            )
            .unwrap();
        faces.push(face);
    }
    let set = builder.snapshot().unwrap();
    let matching = |i: usize| {
        let index = i % 32;
        let selected = set
            .matching_axes(None, &[(*b"wght", 100. + 25. * index as f32)])
            .unwrap();
        assert!(selected.font(0).unwrap().face.same_object(&faces[index]));
    };
    sample("weight-first", 32, matching);
    assert_eq!(sample("weight-matches", 3200, matching).0.faces, 0);
    for size in [5_000, 20_000] {
        let (_, face) = setup();
        let run = GlyphRun {
            face,
            bidi_level: 0,
            sideways: false,
            em_size: 12.,
            glyphs: vec![
                Glyph {
                    id: 23,
                    advance: 6.,
                    ..Default::default()
                };
                size
            ],
        };
        let color = |_: usize| {
            let layers = run.color_runs([0., 12.], 1).unwrap();
            assert_eq!(layers.len(), size * 2);
            for (position, pair) in layers.chunks_exact(2).enumerate() {
                assert_eq!((pair[0].position, pair[1].position), (position, position));
                assert_eq!((pair[0].palette_index, pair[1].palette_index), (0, 1));
            }
        };
        assert_eq!(
            sample(&format!("layers-{size}-first"), 1, color).0.palettes,
            1
        );
        let (warm, _) = sample(&format!("layers-{size}"), 30, color);
        assert_eq!((warm.palettes, warm.faces, warm.guest_reads), (0, 0, 0));
    }
}
