//! Script metadata, baseline selection and the nominal Latin fast path.
use super::*;
use read_fonts::{
    TableProvider,
    tables::base::{
        Base, BaseAxis, BaseInstance, baseline_tags::*, horizontal_baseline_tag_for_script,
    },
};

// Numeric values from https://unicode.org/iso15924/iso15924.txt for the
// scripts in unicode-script 0.5.9. Script enum discriminants are not ISO codes.
#[rustfmt::skip]
const NUMBERS:&[(&str,u16)]=&[
    ("Adlm", 166), ("Aghb", 239), ("Ahom", 338), ("Arab", 160), ("Armi", 124), ("Armn", 230),
    ("Avst", 134), ("Bali", 360), ("Bamu", 435), ("Bass", 259), ("Batk", 365), ("Beng", 325),
    ("Berf", 258), ("Bhks", 334), ("Bopo", 285), ("Brah", 300), ("Brai", 570), ("Bugi", 367),
    ("Buhd", 372), ("Cakm", 349), ("Cans", 440), ("Cari", 201), ("Cham", 358), ("Cher", 445),
    ("Chrs", 109), ("Copt", 204), ("Cpmn", 402), ("Cprt", 403), ("Cyrl", 220), ("Deva", 315),
    ("Diak", 342), ("Dogr", 328), ("Dsrt", 250), ("Dupl", 755), ("Egyp", 50), ("Elba", 226),
    ("Elym", 128), ("Ethi", 430), ("Gara", 164), ("Geor", 240), ("Glag", 225), ("Gong", 312),
    ("Gonm", 313), ("Goth", 206), ("Gran", 343), ("Grek", 200), ("Gujr", 320), ("Gukh", 397),
    ("Guru", 310), ("Hang", 286), ("Hani", 500), ("Hano", 371), ("Hatr", 127), ("Hebr", 125),
    ("Hira", 410), ("Hluw", 80), ("Hmng", 450), ("Hmnp", 451), ("Hung", 176), ("Ital", 210),
    ("Java", 361), ("Jurc", 510), ("Kali", 357), ("Kana", 411), ("Kawi", 368), ("Khar", 305),
    ("Khmr", 355), ("Khoj", 322), ("Kits", 288), ("Knda", 345), ("Krai", 396), ("Kthi", 317),
    ("Lana", 351), ("Laoo", 356), ("Latn", 215), ("Lepc", 335), ("Limb", 336), ("Lina", 400),
    ("Linb", 401), ("Lisu", 399), ("Lyci", 202), ("Lydi", 116), ("Mahj", 314), ("Maka", 366),
    ("Mand", 140), ("Mani", 139), ("Marc", 332), ("Medf", 265), ("Mend", 438), ("Merc", 101),
    ("Mero", 100), ("Mlym", 347), ("Modi", 324), ("Mong", 145), ("Mroo", 264), ("Mtei", 337),
    ("Mult", 323), ("Mymr", 350), ("Nagm", 295), ("Nand", 311), ("Narb", 106), ("Nbat", 159),
    ("Newa", 333), ("Nkoo", 165), ("Nshu", 499), ("Ogam", 212), ("Olck", 261), ("Onao", 296),
    ("Orkh", 175), ("Orya", 327), ("Osge", 219), ("Osma", 260), ("Ougr", 143), ("Palm", 126),
    ("Pauc", 263), ("Pcun", 15), ("Perm", 227), ("Phag", 331), ("Phli", 131), ("Phlp", 132),
    ("Phnx", 115), ("Plrd", 282), ("Prti", 130), ("Rjng", 363), ("Rohg", 167), ("Runr", 211),
    ("Samr", 123), ("Sarb", 105), ("Saur", 344), ("Seal", 590), ("Sgnw", 95), ("Shaw", 281),
    ("Shrd", 319), ("Sidd", 302), ("Sidt", 180), ("Sind", 318), ("Sinh", 348), ("Sogd", 141),
    ("Sogo", 142), ("Sora", 398), ("Soyo", 329), ("Sund", 362), ("Sunu", 274), ("Sylo", 316),
    ("Syrc", 135), ("Tagb", 373), ("Takr", 321), ("Tale", 353), ("Talu", 354), ("Taml", 346),
    ("Tang", 520), ("Tavt", 359), ("Tayo", 380), ("Telu", 340), ("Tfng", 120), ("Tglg", 370),
    ("Thaa", 170), ("Thai", 352), ("Tibt", 330), ("Tirh", 326), ("Tnsa", 275), ("Todr", 229),
    ("Tols", 299), ("Toto", 294), ("Tutg", 341), ("Ugar", 40), ("Vaii", 470), ("Vith", 228),
    ("Wara", 262), ("Wcho", 283), ("Xpeo", 30), ("Xsux", 20), ("Yezi", 192), ("Yiii", 460),
    ("Zanb", 339), ("Zinh", 994), ("Zyyy", 998), ("Zzzz", 999),
];

#[derive(Debug, Clone, Copy)]
pub struct ScriptProperties {
    pub iso_number: u16,
    pub lookahead: u32,
    pub justification: Option<char>,
    pub restrict_caret: bool,
    pub word_dividers: bool,
    pub discrete: bool,
    pub block: bool,
    pub distribute_within: bool,
    pub connected: bool,
    pub cursive: bool,
}

impl TextAnalyzer {
    pub fn script_properties(script: Script) -> ScriptProperties {
        let code = script.short_name();
        let number = NUMBERS
            .binary_search_by_key(&code, |&(k, _)| k)
            .map_or(999, |i| NUMBERS[i].1);
        let block = matches!(
            code,
            "Hani" | "Hang" | "Hira" | "Kana" | "Bopo" | "Yiii" | "Tang" | "Nshu" | "Kits"
        );
        let cursive = matches!(
            code,
            "Arab"
                | "Syrc"
                | "Mong"
                | "Nkoo"
                | "Mand"
                | "Adlm"
                | "Phlp"
                | "Mani"
                | "Phag"
                | "Sogd"
                | "Rohg"
        );
        let connected = cursive
            || matches!(
                code,
                "Deva" | "Beng" | "Guru" | "Ogam" | "Tibt" | "Sylo" | "Tirh"
            );
        let distribute_within = matches!(code, "Thai" | "Laoo" | "Khmr");
        let indic = matches!(
            code,
            "Deva"
                | "Beng"
                | "Guru"
                | "Gujr"
                | "Orya"
                | "Taml"
                | "Telu"
                | "Knda"
                | "Mlym"
                | "Sinh"
                | "Tibt"
                | "Mymr"
                | "Khmr"
                | "Sylo"
                | "Tirh"
        );
        ScriptProperties {
            iso_number: number,
            lookahead: if block || matches!(code, "Latn" | "Grek" | "Cyrl" | "Zyyy") {
                1
            } else if indic {
                15
            } else {
                8
            },
            justification: match code {
                "Arab" | "Syrc" | "Mand" | "Rohg" => Some('\u{640}'),
                "Ogam" => Some('\u{1680}'),
                _ => None,
            },
            restrict_caret: indic || distribute_within,
            word_dividers: !block && !distribute_within && !matches!(code, "Mymr" | "Tibt"),
            discrete: !connected,
            block,
            distribute_within,
            connected,
            cursive,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Baseline {
    Default,
    Roman,
    Central,
    Math,
    Hanging,
    IdeographicBottom,
    IdeographicTop,
    Minimum,
    Maximum,
}

impl Baseline {
    fn read(
        self,
        face: &FontFace,
        base: Base<'_>,
        script: Script,
        locale: &str,
        vertical: bool,
    ) -> Result<Option<i32>> {
        let Some(axis) = base.axis(if vertical {
            BaseAxis::Vertical
        } else {
            BaseAxis::Horizontal
        }) else {
            return Ok(None);
        };
        let selection = features::Selection::new(script, locale);
        let scripts = axis.base_script_list()?;
        let found = selection
            .scripts
            .as_slice()
            .iter()
            .copied()
            .chain([Tag::new(b"DFLT")])
            .find_map(|tag| {
                scripts
                    .base_script_records()
                    .iter()
                    .find(|r| r.base_script_tag() == tag)
            });
        let Some(record) = found else { return Ok(None) };
        let tag = record.base_script_tag();
        let script = record.base_script(scripts.offset_data())?;
        let coord = match self {
            Self::Minimum | Self::Maximum => {
                let matched = selection.languages.as_slice().iter().find_map(|&k| {
                    script
                        .base_lang_sys_records()
                        .iter()
                        .find(|r| r.base_lang_sys_tag() == k)
                });
                let bounds = if let Some(language) = matched {
                    language.min_max(script.offset_data())?
                } else if let Some(default) = script.default_min_max() {
                    default?
                } else {
                    return Ok(None);
                };
                if self == Self::Maximum {
                    bounds.max_coord()
                } else {
                    bounds.min_coord()
                }
                .transpose()?
            }
            Self::Default => {
                let Some(values) = script.base_values().transpose()? else {
                    return Ok(None);
                };
                Some(
                    values
                        .base_coords()
                        .get(values.default_baseline_index() as usize)?,
                )
            }
            _ => {
                let tags: &[Tag] = match self {
                    Self::Roman => &[ROMAN],
                    Self::Central => &[IDEO_EMBOX_CENTRAL, IDEO_FACE_CENTRAL],
                    Self::Math => &[MATH],
                    Self::Hanging => &[HANGING],
                    Self::IdeographicBottom => {
                        &[IDEO_EMBOX_BOTTOM_OR_LEFT, IDEO_FACE_BOTTOM_OR_LEFT]
                    }
                    Self::IdeographicTop => &[IDEO_EMBOX_TOP_OR_RIGHT, IDEO_FACE_TOP_OR_RIGHT],
                    _ => unreachable!(),
                };
                tags.iter().find_map(|&t| axis.baseline_coord(t, tag))
            }
        };
        let instance = BaseInstance::with_coords(base, face.shaper().normalized_coords());
        Ok(coord.map(|v| instance.coord(&v).to_f64().round() as i32))
    }

    fn simulate(self, face: &FontFace, script: Script, vertical: bool) -> i32 {
        let m = face.metrics();
        let central = if vertical {
            m.units_per_em as f32 * 0.5
        } else {
            (m.ascent + m.descent) * 0.5
        };
        let requested = if self == Self::Default {
            if vertical {
                Self::Central
            } else {
                match horizontal_baseline_tag_for_script(Tag::from_be_bytes(
                    script.as_iso15924_tag().to_be_bytes(),
                )) {
                    HANGING => Self::Hanging,
                    IDEO_FACE_BOTTOM_OR_LEFT => Self::IdeographicBottom,
                    _ => Self::Roman,
                }
            }
        } else {
            self
        };
        let em = f32::from(m.units_per_em);
        let bottom = if vertical { 0. } else { m.descent };
        let top = if vertical { em } else { m.ascent };
        match requested {
            Self::Roman => 0.,
            Self::Central => central,
            Self::Math => {
                if vertical {
                    central
                } else {
                    m.x_height.unwrap_or(em * 0.5) * 0.5
                }
            }
            Self::Hanging => {
                if vertical {
                    top
                } else {
                    m.cap_height.unwrap_or(m.ascent * 0.8)
                }
            }
            Self::Minimum => m
                .bounds
                .map_or(bottom, |b| if vertical { b.x_min } else { b.y_min }),
            Self::Maximum => m
                .bounds
                .map_or(top, |b| if vertical { b.x_max } else { b.y_max }),
            Self::IdeographicBottom => bottom,
            Self::IdeographicTop => top,
            Self::Default => unreachable!(),
        }
        .round() as i32
    }
}

impl FontFace {
    /// The boolean reports actual table coverage, including when the caller
    /// asks for a synthesized coordinate on a font without the requested base.
    pub fn baseline(
        &self,
        baseline: Baseline,
        script: Script,
        locale: &str,
        vertical: bool,
        simulate: bool,
    ) -> Result<(i32, bool)> {
        if let Ok(base) = self.font_ref().base()
            && let Some(value) = baseline.read(self, base, script, locale, vertical)?
        {
            return Ok((value, true));
        }
        Ok((
            if simulate {
                baseline.simulate(self, script, vertical)
            } else {
                0
            },
            false,
        ))
    }

    pub(in crate::directwrite) fn simple_latin_table(&self) -> Result<Box<[u16; 256]>> {
        let mut ids = Box::new([0; 256]);
        // Legacy pair positioning has no GSUB/GPOS coverage list. Defer the
        // face to the full shaper in that case.
        if self.font_ref().kern().is_ok() {
            return Ok(ids);
        }
        for c in (32u8..=126).chain(160..=255).filter(|&c| c != 173) {
            ids[c as usize] = self.glyph_index(char::from(c));
        }
        let tags = [
            b"ccmp", b"locl", b"rlig", b"liga", b"clig", b"calt", b"rclt", b"kern", b"mark",
            b"mkmk", b"curs", b"rvrn",
        ]
        .map(Tag::new);
        let complex = self.feature_coverage(Script::Latin, "und", &tags, ids.as_slice())?;
        for (id, flag) in ids.iter_mut().zip(complex) {
            if flag != 0 {
                *id = 0;
            }
        }
        Ok(ids)
    }

    /// Return a homogeneous prefix and its nominal glyphs when safe. Never
    /// split a grapheme, even when a combining mark follows a Latin base.
    pub fn text_complexity(&self, text: &[u16]) -> Result<(bool, usize, Vec<u16>)> {
        let table = self.latin_glyphs()?;
        let mut ids = Vec::new();
        let mut start = 0;
        let mut simple = true;
        for end in GraphemeClusterSegmenter::new().segment_utf16(text).skip(1) {
            #[cfg(test)]
            crate::directwrite::cost::note(|counts| counts.units += (end - start) as u32);
            let id = if end - start == 1 {
                table.get(text[start] as usize).copied().unwrap_or(0)
            } else {
                0
            };
            if start != 0 && simple != (id != 0) {
                break;
            }
            simple = id != 0;
            if simple {
                ids.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
                ids.push(id);
            }
            start = end;
        }
        Ok((simple, start, ids))
    }
}

#[test]
fn baselines_select_script_design_units_and_orientation() {
    let face = FontFace::from_bytes(font_test_data::NOTO_SANS_JP_CFF, 0).unwrap();
    for (kind, script, vertical, coordinate) in [
        (Baseline::Default, Script::Han, false, -120),
        (Baseline::Default, Script::Latin, false, 0),
        (Baseline::Roman, Script::Han, true, 120),
        (Baseline::IdeographicTop, Script::Han, false, 834),
        (Baseline::IdeographicTop, Script::Han, true, 954),
    ] {
        assert_eq!(
            face.baseline(kind, script, "ja", vertical, false).unwrap(),
            (coordinate, true)
        );
    }
    assert_eq!(
        face.baseline(Baseline::Math, Script::Han, "ja", false, false)
            .unwrap(),
        (0, false)
    );
    assert_eq!(
        face.baseline(Baseline::Central, Script::Han, "ja", true, true)
            .unwrap(),
        (500, false)
    );
}

#[test]
fn complexity_uses_the_same_nominal_ids_as_shaping_and_stops_before_feature_or_mark() {
    let face = FontFace::from_bytes(font_test_data::AHEM, 0).unwrap();
    let text = "Abc2h\u{301}🙂Z".encode_utf16().collect::<Vec<_>>();
    let (simple, n, ids) = face.text_complexity(&text).unwrap();
    assert!(simple);
    assert_eq!(n, 4);
    let shaped = TextAnalyzer::default()
        .shape(
            &face,
            &text[..n],
            RunOptions {
                locale: "und",
                script: Script::Latin,
                bidi_level: 0,
                em_size: 12.,
                typography: &Default::default(),
                measuring_mode: MeasuringMode::Natural,
            },
        )
        .unwrap();
    assert!(
        ids.iter()
            .copied()
            .eq(shaped.run.glyphs.iter().map(|g| g.id))
    );
    assert_eq!(
        face.text_complexity(&text[n..]).unwrap(),
        (false, 4, vec![])
    );
    let ligatures = FontFace::from_bytes(font_test_data::NOTOSERIF_AUTOHINT_SHAPING, 0).unwrap();
    assert!(
        !ligatures
            .text_complexity(&[b'f' as u16, b'i' as u16])
            .unwrap()
            .0
    );
}
