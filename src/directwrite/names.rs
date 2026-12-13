//! Localized names are read from the pinned face. Manifests can rename a
//! family, but they do not change the original name records in the font.
use super::*;
use read_fonts::{
    TableProvider,
    tables::meta::{DLNG, Metadata, SLNG},
};
use skrifa::{MetadataProvider, string::StringId};
use std::collections::HashSet;

impl FontFace {
    pub fn attributes(&self) -> FontAttributes {
        use read_fonts::tables::os2::SelectionFlags;
        let Ok(table) = self.font_ref().os2() else {
            return FontAttributes::default();
        };
        let selection = table.fs_selection();
        FontAttributes {
            weight: table.us_weight_class().clamp(1, 999),
            stretch: table.us_width_class().clamp(1, 9) as u8,
            style: if selection.contains(SelectionFlags::ITALIC) {
                FontStyle::Italic
            } else if selection.contains(SelectionFlags::OBLIQUE) {
                FontStyle::Oblique
            } else {
                FontStyle::Normal
            },
        }
        .with_axes(self.axis_coordinates())
    }
    pub fn family_names(&self, model: FamilyModel) -> Result<LocalizedStrings> {
        if model == FamilyModel::Typographic
            && let Some(names) = self.names(StringId::TYPOGRAPHIC_FAMILY_NAME)?
        {
            return Ok(names);
        }
        Ok(self.font()?.family_names)
    }
    pub fn face_names(&self, model: FamilyModel) -> Result<LocalizedStrings> {
        if model == FamilyModel::Typographic
            && let Some(names) = self.names(StringId::TYPOGRAPHIC_SUBFAMILY_NAME)?
        {
            return Ok(names);
        }
        self.font()?.face_names()
    }
    pub fn font(&self) -> Result<Font> {
        for id in [
            StringId::WWS_FAMILY_NAME,
            StringId::TYPOGRAPHIC_FAMILY_NAME,
            StringId::FAMILY_NAME,
        ] {
            if let Some(family_names) = self.names(id)? {
                return Ok(Font {
                    family_names,
                    attributes: self.attributes(),
                    face: self.clone(),
                    path: None,
                    fallback: Vec::new(),
                });
            }
        }
        Err(Error::NO_FONT)
    }

    pub(super) fn names(&self, kind: StringId) -> Result<Option<LocalizedStrings>> {
        let font = self.font_ref();
        let mut entries = Vec::new();
        let mut seen = HashSet::new();
        let mut bytes = 0;
        for record in font.localized_strings(kind) {
            let locale = record.language().unwrap_or("");
            let key = locale.to_ascii_lowercase();
            if seen.contains(&key) {
                continue;
            }
            let value = record.to_string();
            if value.is_empty() || value.contains('\0') {
                continue;
            }
            // Many records can point to the same source bytes.
            bytes += value.len();
            if bytes > 16 * 1024 * 1024 {
                return Err(Error::OUT_OF_MEMORY);
            }
            seen.insert(key);
            entries.push((locale.to_owned(), value));
        }
        if entries.is_empty() {
            Ok(None)
        } else {
            LocalizedStrings::new(entries).map(Some)
        }
    }
}
impl Font {
    pub(crate) fn face_names(&self) -> Result<LocalizedStrings> {
        for id in [
            StringId::WWS_SUBFAMILY_NAME,
            StringId::TYPOGRAPHIC_SUBFAMILY_NAME,
            StringId::SUBFAMILY_NAME,
        ] {
            if let Some(strings) = self.face.names(id)? {
                return Ok(strings);
            }
        }
        Err(Error::NO_FONT)
    }

    pub(crate) fn informational_strings(&self, id: u32) -> Result<Option<LocalizedStrings>> {
        let kind = match id {
            1 => StringId::COPYRIGHT_NOTICE,
            2 => StringId::VERSION_STRING,
            3 => StringId::TRADEMARK,
            4 => StringId::MANUFACTURER,
            5 => StringId::DESIGNER,
            6 => StringId::DESIGNER_URL,
            7 => StringId::DESCRIPTION,
            8 => StringId::VENDOR_URL,
            9 => StringId::LICENSE_DESCRIPTION,
            10 => StringId::LICENSE_URL,
            11 => StringId::FAMILY_NAME,
            12 => StringId::SUBFAMILY_NAME,
            13 => StringId::TYPOGRAPHIC_FAMILY_NAME,
            14 => StringId::TYPOGRAPHIC_SUBFAMILY_NAME,
            15 => StringId::SAMPLE_TEXT,
            16 => StringId::FULL_NAME,
            17 => StringId::POSTSCRIPT_NAME,
            18 => StringId::POSTSCRIPT_CID_NAME,
            19 => {
                return Ok(self
                    .face
                    .names(StringId::WWS_FAMILY_NAME)?
                    .or_else(|| Some(self.family_names.clone())));
            }
            20 | 21 => {
                let tag = if id == 20 { DLNG } else { SLNG };
                let Ok(table) = self.face.font_ref().meta() else {
                    return Ok(None);
                };
                let Some(record) = table.data_maps().iter().find(|r| r.tag() == tag) else {
                    return Ok(None);
                };
                // A script tag is a short BCP-47 string. Limit the decoded
                // array when a malformed payload contains tiny repeated tags.
                if record.data_length() > 1 << 20 {
                    return Err(Error::OUT_OF_MEMORY);
                }
                let Ok(Metadata::ScriptLangTags(tags)) = record.data(table.offset_data()) else {
                    return Err(Error::FILE_FORMAT);
                };
                let mut values = Vec::new();
                for entry in tags.iter() {
                    let entry = entry.map_err(|_| Error::FILE_FORMAT)?;
                    if !entry.as_str().is_empty() {
                        if values.len() >= 65536 {
                            return Err(Error::OUT_OF_MEMORY);
                        }
                        values.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
                        values.push((String::new(), entry.as_str().to_owned()));
                    }
                }
                return if values.is_empty() {
                    Ok(None)
                } else {
                    LocalizedStrings::new(values).map(Some)
                };
            }
            _ => return Ok(None),
        };
        self.face.names(kind)
    }
}
