//! Select OpenType scripts and language systems using the same tag conversion
//! as the shaper. CheckTypographicFeature tests input coverage per glyph,
//! independent of whether the surrounding text would trigger the lookup.
use super::*;
use read_fonts::{
    FontData, FontRead, ReadError, TableProvider,
    tables::{
        gpos::PositionSubtables as Pos,
        gsub::SubstitutionSubtables as Sub,
        layout::{CoverageTable, FeatureList, ScriptList},
    },
    types::GlyphId,
};

impl From<ReadError> for Error {
    fn from(_: ReadError) -> Self {
        Self::FILE_FORMAT
    }
}

struct Selection {
    scripts: harfrust::ScriptTags,
    languages: harfrust::LanguageTags,
}

impl Selection {
    fn new(script: Script, locale: &str) -> Self {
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
        wanted: Tag,
    ) -> Result<Vec<usize>> {
        // A LangSys may repeat a feature; walk its lookup list only once.
        let mut selected = Vec::new();
        self.visit(scripts, features.clone(), |tag, index| {
            if tag == wanted {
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
    fn coverage(&mut self, data: FontData<'_>, position: usize) -> Result<()> {
        self.remaining = self
            .remaining
            .checked_sub(self.glyphs.len().max(1))
            .ok_or(Error::OUT_OF_MEMORY)?;
        let offset = data.read_at::<u16>(position)? as usize;
        if offset == 0 {
            return Err(Error::FILE_FORMAT);
        }
        let table = CoverageTable::read(data.split_off(offset).ok_or(Error::FILE_FORMAT)?)?;
        for (hit, &id) in self.result.iter_mut().zip(self.glyphs) {
            if *hit == 0 && table.get(GlyphId::new(id.into())).is_some() {
                *hit = 1;
            }
        }
        Ok(())
    }
    fn context(&mut self, data: FontData<'_>, chained: bool) -> Result<()> {
        match data.read_at::<u16>(0)? {
            1 | 2 => self.coverage(data, 2),
            3 => {
                // Backtrack and lookahead are conditions, not input glyphs.
                let count = if chained {
                    4 + 2 * data.read_at::<u16>(2)? as usize
                } else {
                    2
                };
                let start = count + if chained { 2 } else { 4 };
                for index in 0..data.read_at::<u16>(count)? as usize {
                    self.coverage(data, start + 2 * index)?;
                }
                Ok(())
            }
            _ => Err(Error::NOT_IMPLEMENTED),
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
        if glyphs
            .iter()
            .any(|&g| u32::from(g) >= self.metrics().glyph_count)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let selection = Selection::new(script, locale);
        let tag = Tag::new(&tag);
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
        // read-fonts validates and unwraps both ordinary and extension
        // lookups. Their standard subtables share the first coverage offset.
        macro_rules! apply{
            ($tables:expr, $($position:expr),+) => {for subtable in $tables.iter(){
                let data=subtable?.offset_data();
                $(query.coverage(data,$position)?;)+
            }};
            ($tables:expr;context $chained:expr)=>{for subtable in $tables.iter(){
                query.context(subtable?.offset_data(),$chained)?;
            }};
        }
        if let Ok(gsub) = font.gsub() {
            let list = gsub.lookup_list()?;
            for i in selection.lookups(gsub.script_list()?, gsub.feature_list()?, tag)? {
                match list.lookups().get(i)?.subtables()? {
                    Sub::Single(t) => apply!(t, 2),
                    Sub::Multiple(t) => apply!(t, 2),
                    Sub::Alternate(t) => apply!(t, 2),
                    Sub::Ligature(t) => apply!(t, 2),
                    Sub::Reverse(t) => apply!(t, 2),
                    Sub::Contextual(t) => apply!(t;context false),
                    Sub::ChainContextual(t) => apply!(t;context true),
                    Sub::EmptyExtension => {}
                }
            }
        }
        if let Ok(gpos) = font.gpos() {
            let list = gpos.lookup_list()?;
            for i in selection.lookups(gpos.script_list()?, gpos.feature_list()?, tag)? {
                match list.lookups().get(i)?.subtables()? {
                    Pos::Single(t) => apply!(t, 2),
                    Pos::Pair(t) => apply!(t, 2),
                    Pos::Cursive(t) => apply!(t, 2),
                    Pos::MarkToBase(t) => apply!(t, 2, 4),
                    Pos::MarkToLig(t) => apply!(t, 2, 4),
                    Pos::MarkToMark(t) => apply!(t, 2, 4),
                    Pos::Contextual(t) => apply!(t;context false),
                    Pos::ChainContextual(t) => apply!(t;context true),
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
