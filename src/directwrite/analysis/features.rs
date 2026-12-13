//! Select OpenType scripts and language systems using the same tag conversion
//! as the shaper. CheckTypographicFeature tests input coverage per glyph,
//! independent of whether the surrounding text would trigger the lookup.
use super::*;
use read_fonts::{
    ReadError, TableProvider,
    tables::{
        gpos::{
            CursivePos, MarkBasePos, MarkLigPos, MarkMarkPos, PairPos, PositionSubtables as Pos,
            SinglePos,
        },
        gsub::{
            AlternateSubst, LigatureSubst, MultipleSubst, ReverseChainSingleSubst, SingleSubst,
            SubstitutionSubtables as Sub,
        },
        layout::{ChainedSequenceContext, CoverageTable, FeatureList, ScriptList, SequenceContext},
    },
    types::GlyphId,
};

impl From<ReadError> for Error {
    fn from(_: ReadError) -> Self {
        Self::FILE_FORMAT
    }
}

pub(super) struct Selection {
    pub(super) scripts: harfrust::ScriptTags,
    pub(super) languages: harfrust::LanguageTags,
}

impl Selection {
    pub(super) fn new(script: Script, locale: &str) -> Self {
        let script = harfrust::Script::from_iso15924_tag(Tag::from_be_bytes(
            script.as_iso15924_tag().to_be_bytes(),
        ));
        let (scripts, languages) =
            harfrust::Script::tags_for_language(script, Language::new(locale.as_bytes()).as_ref());
        Self { scripts, languages }
    }

    fn visit(
        &self,
        scripts: ScriptList<'_>,
        features: FeatureList<'_>,
        mut visit: impl FnMut(Tag, usize) -> Result<()>,
    ) -> Result<()> {
        let record = self
            .scripts
            .as_slice()
            .iter()
            .copied()
            .chain([Tag::new(b"DFLT"), Tag::new(b"latn")])
            .find_map(|tag| {
                scripts
                    .script_records()
                    .iter()
                    .find(|r| r.script_tag() == tag)
            });
        let Some(record) = record else { return Ok(()) };
        let script = record.script(scripts.offset_data())?;
        let language = self.languages.as_slice().iter().find_map(|&tag| {
            script
                .lang_sys_records()
                .iter()
                .find(|r| r.lang_sys_tag() == tag)
        });
        let lang = if let Some(language) = language {
            language.lang_sys(script.offset_data())?
        } else if let Some(default) = script.default_lang_sys() {
            default?
        } else {
            return Ok(());
        };
        let required = lang.required_feature_index();
        let indices = (required != u16::MAX)
            .then_some(required)
            .into_iter()
            .chain(lang.feature_indices().iter().map(|v| v.get()));
        for index in indices {
            let record = features
                .feature_records()
                .get(index as usize)
                .ok_or(Error::FILE_FORMAT)?;
            visit(record.feature_tag(), index as usize)?;
        }
        Ok(())
    }
    fn lookups(
        &self,
        scripts: ScriptList<'_>,
        features: FeatureList<'_>,
        wanted: &[Tag],
    ) -> Result<Vec<usize>> {
        // A LangSys may repeat a feature; walk its lookup list only once.
        let mut selected = Vec::new();
        self.visit(scripts, features.clone(), |tag, index| {
            if wanted.contains(&tag) {
                selected.push(index);
            }
            Ok(())
        })?;
        selected.sort_unstable();
        selected.dedup();
        let mut lookups = Vec::new();
        for id in selected {
            let feature = features.feature_records()[id].feature(features.offset_data())?;
            let indices = feature.lookup_list_indices();
            if lookups.len() + indices.len() > 65536 {
                return Err(Error::FILE_FORMAT);
            }
            lookups.extend(indices.iter().map(|v| v.get() as usize));
        }
        lookups.sort_unstable();
        lookups.dedup();
        Ok(lookups)
    }
}
struct Query<'a> {
    glyphs: &'a [u16],
    result: Vec<u8>,
    remaining: usize,
}
impl Query<'_> {
    fn coverage(&mut self, table: CoverageTable<'_>) -> Result<()> {
        self.remaining = self
            .remaining
            .checked_sub(self.glyphs.len().max(1))
            .ok_or(Error::OUT_OF_MEMORY)?;
        for (hit, &id) in self.result.iter_mut().zip(self.glyphs) {
            if *hit == 0 && table.get(GlyphId::new(id.into())).is_some() {
                *hit = 1;
            }
        }
        Ok(())
    }
    fn inputs<'a>(
        &mut self,
        tables: impl Iterator<Item = std::result::Result<CoverageTable<'a>, ReadError>>,
    ) -> Result<()> {
        // Even an empty input must terminate a lookup. Otherwise repeated
        // offsets to the same malformed table bypass the coverage work limit.
        let mut any = false;
        for table in tables {
            self.coverage(table?)?;
            any = true;
        }
        if !any {
            return Err(Error::FILE_FORMAT);
        }
        Ok(())
    }
    fn context(&mut self, table: SequenceContext<'_>) -> Result<()> {
        use SequenceContext::*;
        match table {
            Format1(t) => self.coverage(t.coverage()?),
            Format2(t) => self.coverage(t.coverage()?),
            Format3(t) => self.inputs(t.coverages().iter()),
            Format4(t) => self.coverage(t.coverage()?),
            Format5(t) => self.coverage(t.coverage()?),
            Format6(t) => self.inputs(t.coverages().iter()),
        }
    }
    fn chained(&mut self, table: ChainedSequenceContext<'_>) -> Result<()> {
        use ChainedSequenceContext::*;
        match table {
            Format1(t) => self.coverage(t.coverage()?),
            Format2(t) => self.coverage(t.coverage()?),
            // Backtrack and lookahead are conditions, not input glyphs.
            Format3(t) => self.inputs(t.input_coverages().iter()),
            Format4(t) => self.coverage(t.coverage()?),
            Format5(t) => self.coverage(t.coverage()?),
        }
    }
}
impl FontFace {
    pub fn typographic_features(&self, script: Script, locale: &str) -> Result<Vec<[u8; 4]>> {
        let selection = Selection::new(script, locale);
        let font = self.font_ref();
        let mut tags = Vec::new();
        let mut push = |tag: Tag, _| {
            tags.push(tag.to_be_bytes());
            Ok(())
        };
        if let Ok(gsub) = font.gsub() {
            selection.visit(gsub.script_list()?, gsub.feature_list()?, &mut push)?;
        }
        if let Ok(gpos) = font.gpos() {
            selection.visit(gpos.script_list()?, gpos.feature_list()?, &mut push)?;
        }
        tags.sort_unstable();
        tags.dedup();
        Ok(tags)
    }
    pub fn check_typographic_feature(
        &self,
        script: Script,
        locale: &str,
        tag: [u8; 4],
        glyphs: &[u16],
    ) -> Result<Vec<u8>> {
        self.feature_coverage(script, locale, &[Tag::new(&tag)], glyphs)
    }

    pub(super) fn feature_coverage(
        &self,
        script: Script,
        locale: &str,
        tags: &[Tag],
        glyphs: &[u16],
    ) -> Result<Vec<u8>> {
        if glyphs
            .iter()
            .any(|&g| u32::from(g) >= self.metrics().glyph_count)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let selection = Selection::new(script, locale);
        let font = self.font_ref();
        let mut result = Vec::new();
        result
            .try_reserve_exact(glyphs.len())
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        result.resize(glyphs.len(), 0);
        let mut query = Query {
            glyphs,
            result,
            remaining: 8 * 1024 * 1024,
        };
        // Delegate the offset width to the typed reader. Some formats use
        // 24- or 32-bit offsets, including in extension lookups.
        macro_rules! apply {
            ($tables:expr, $kind:ident, $($field:ident),+) => {
                for table in $tables.iter() {
                    match table? {
                        $kind::Format1(t) => { $(query.coverage(t.$field()?)?;)+ }
                        $kind::Format2(t) => { $(query.coverage(t.$field()?)?;)+ }
                    }
                }
            };
            ($tables:expr, $kind:ident) => {
                for table in $tables.iter() {
                    query.coverage(match table? {
                        $kind::Format1(t) => t.coverage()?,
                        $kind::Format2(t) => t.coverage()?,
                        $kind::Format3(t) => t.coverage()?,
                        $kind::Format4(t) => t.coverage()?,
                    })?;
                }
            };
            ($tables:expr; $method:ident) => {
                for table in $tables.iter() {
                    query.$method(table?)?;
                }
            };
        }
        if let Ok(gsub) = font.gsub() {
            let list = gsub.lookup_list()?;
            for i in selection.lookups(gsub.script_list()?, gsub.feature_list()?, tags)? {
                match list.lookups().get(i)?.subtables()? {
                    Sub::Single(t) => apply!(t, SingleSubst),
                    Sub::Multiple(t) => apply!(t, MultipleSubst, coverage),
                    Sub::Alternate(t) => apply!(t, AlternateSubst, coverage),
                    Sub::Ligature(t) => apply!(t, LigatureSubst, coverage),
                    Sub::Reverse(t) => apply!(t, ReverseChainSingleSubst, coverage),
                    Sub::Contextual(t) => apply!(t;context),
                    Sub::ChainContextual(t) => apply!(t;chained),
                    Sub::EmptyExtension => {}
                }
            }
        }
        if let Ok(gpos) = font.gpos() {
            let list = gpos.lookup_list()?;
            for i in selection.lookups(gpos.script_list()?, gpos.feature_list()?, tags)? {
                match list.lookups().get(i)?.subtables()? {
                    Pos::Single(t) => apply!(t, SinglePos),
                    Pos::Pair(t) => apply!(t, PairPos),
                    Pos::Cursive(t) => apply!(t, CursivePos, coverage),
                    Pos::MarkToBase(t) => apply!(t, MarkBasePos, mark_coverage, base_coverage),
                    Pos::MarkToLig(t) => apply!(t, MarkLigPos, mark_coverage, ligature_coverage),
                    Pos::MarkToMark(t) => apply!(t, MarkMarkPos, mark1_coverage, mark2_coverage),
                    Pos::Contextual(t) => apply!(t;context),
                    Pos::ChainContextual(t) => apply!(t;chained),
                    Pos::EmptyExtension => {}
                }
            }
        }
        Ok(query.result)
    }
}
#[test]
fn liga_feature_uses_the_first_input_coverage_without_neighbors() {
    let face = FontFace::from_bytes(font_test_data::NOTOSERIF_AUTOHINT_SHAPING, 0).unwrap();
    let features = face.typographic_features(Script::Latin, "en-US").unwrap();
    assert!(features.contains(b"liga"));
    assert!(features.windows(2).all(|v| v[0] < v[1]));
    let ids = ['H', 'f', 'H'].map(|c| face.glyph_index(c));
    assert_eq!(
        face.check_typographic_feature(Script::Latin, "en-US", *b"liga", &ids)
            .unwrap(),
        [0, 1, 0]
    );
    assert_eq!(
        face.check_typographic_feature(Script::Latin, "en-US", *b"none", &ids)
            .unwrap(),
        [0; 3]
    );
}

#[test]
fn wide_coverage_offsets_and_empty_contexts_cannot_skip_work_accounting() {
    use read_fonts::{FontData, FontRead};
    let mut query = Query {
        glyphs: &[7, 8],
        result: vec![0; 2],
        remaining: 2,
    };
    let empty = [0, 3, 0, 0, 0, 0];
    let read = |bytes| SequenceContext::read(FontData::new(bytes)).unwrap();
    assert_eq!(query.context(read(&empty)), Err(Error::FILE_FORMAT));
    let wide = [0, 6, 0, 1, 0, 0, 0, 0, 9, 0, 1, 0, 1, 0, 8];
    query.context(read(&wide)).unwrap();
    assert_eq!(query.result, [0, 1]);
    assert_eq!(query.context(read(&wide)), Err(Error::OUT_OF_MEMORY));
}
