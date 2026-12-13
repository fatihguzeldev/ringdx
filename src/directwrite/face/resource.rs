//! A font resource owns the design axes independently of a selected instance.
//! Name ids stay small until a caller actually requests a localized string.
use super::*;
use crate::directwrite::{FontStyle, LocalizedStrings};
use read_fonts::tables::stat::AxisValue;
use skrifa::string::StringId;

#[derive(Clone)]
pub struct FontResource {
    face: FontFace,
    metadata: Rc<Metadata>,
}

pub(super) struct Metadata {
    axes: Vec<Axis>,
}

struct Axis {
    range: FontAxis,
    variable: bool,
    name: Option<StringId>,
    values: Vec<NamedValue>,
}

struct NamedValue {
    name: StringId,
    range: [f32; 2],
}

impl FontFace {
    pub fn resource(&self) -> Result<FontResource> {
        let metadata = self
            .0
            .resource
            .get_or_init(|| Metadata::read(self).map(Rc::new))
            .clone()?;
        Ok(FontResource {
            face: self.file().face(self.index())?,
            metadata,
        })
    }
    pub fn has_variations(&self) -> bool {
        self.axis_metadata().iter().any(|axis| axis.min < axis.max)
    }
    pub fn same_instance(&self, other: &Self) -> bool {
        self.file().same_object(other.file())
            && self.index() == other.index()
            && self.shaper().normalized_coords() == other.shaper().normalized_coords()
    }
    pub fn font_axis_values(&self) -> Result<Vec<([u8; 4], f32)>> {
        let resource = self.resource()?;
        let mut values = resource
            .axes()
            .map(|a| (a.tag, a.default))
            .collect::<Vec<_>>();
        for (target, coordinate) in values.iter_mut().zip(self.axis_coordinates()) {
            *target = coordinate;
        }
        Ok(values)
    }
}

impl Metadata {
    fn read(face: &FontFace) -> Result<Self> {
        let font = face.font_ref();
        let mut axes = face
            .axis_metadata()
            .iter()
            .zip(font.axes().iter())
            .map(|(&range, record)| Axis {
                range,
                variable: true,
                name: Some(record.name_id()),
                values: vec![],
            })
            .collect::<Vec<_>>();
        let mut indices = axes
            .iter()
            .enumerate()
            .map(|(i, a)| (a.range.tag, i))
            .collect::<HashMap<_, _>>();
        let mut add_static = |tag, default, name| {
            *indices.entry(tag).or_insert_with(|| {
                axes.push(Axis {
                    range: FontAxis {
                        tag,
                        min: default,
                        max: default,
                        default,
                        hidden: false,
                    },
                    variable: false,
                    name,
                    values: vec![],
                });
                axes.len() - 1
            })
        };
        let attrs = face.attributes();
        let width = [50., 62.5, 75., 87.5, 100., 112.5, 125., 150., 200.]
            [attrs.stretch.clamp(1, 9) as usize - 1];
        let standard = [
            (*b"wght", attrs.weight as f32),
            (*b"wdth", width),
            (
                *b"slnt",
                font.post().map_or(0., |t| t.italic_angle().to_f64() as f32),
            ),
            (*b"ital", u32::from(attrs.style == FontStyle::Italic) as f32),
        ];
        if let Ok(stat) = font.stat() {
            let design = stat.design_axes().map_err(|_| Error::FILE_FORMAT)?;
            let map = design
                .iter()
                .map(|record| {
                    let tag = record.axis_tag().to_be_bytes();
                    let fallback = standard
                        .iter()
                        .find(|(key, _)| *key == tag)
                        .map_or(0., |(_, v)| *v);
                    add_static(tag, fallback, Some(record.axis_name_id()))
                })
                .collect::<Vec<_>>();
            if let Some(records) = stat
                .offset_to_axis_values()
                .transpose()
                .map_err(|_| Error::FILE_FORMAT)?
            {
                for record in records.axis_values().iter() {
                    let record = record.map_err(|_| Error::FILE_FORMAT)?;
                    let Some(index) = record.axis_index() else {
                        continue;
                    };
                    let axis = &mut axes[*map.get(index as usize).ok_or(Error::FILE_FORMAT)?];
                    let nominal = record.value().ok_or(Error::FILE_FORMAT)?.to_f64() as f32;
                    let range = match &record {
                        AxisValue::Format2(v) => [
                            v.range_min_value().to_f64() as f32,
                            v.range_max_value().to_f64() as f32,
                        ],
                        _ => [nominal; 2],
                    };
                    if range[0] > range[1] {
                        return Err(Error::FILE_FORMAT);
                    }
                    if !axis.variable && axis.values.is_empty() {
                        [axis.range.min, axis.range.max] = range;
                        axis.range.default = nominal;
                    }
                    axis.values.push(NamedValue {
                        name: record.value_name_id(),
                        range,
                    });
                }
            }
        } else {
            for (tag, default) in standard {
                add_static(tag, default, None);
            }
        }
        // A single-axis fvar instance identifies an unambiguous value name.
        if face.axis_metadata().len() == 1 && axes[0].values.is_empty() {
            for instance in font.named_instances().iter() {
                if let Some(value) = instance.user_coords().next() {
                    axes[0].values.push(NamedValue {
                        name: instance.subfamily_name_id(),
                        range: [value; 2],
                    });
                }
            }
        }
        for axis in &mut axes {
            axis.values
                .sort_by(|a, b| a.range[0].total_cmp(&b.range[0]));
        }
        Ok(Self { axes })
    }
}

impl FontResource {
    pub fn file(&self) -> &FontFile {
        self.face.file()
    }
    pub fn face_index(&self) -> u32 {
        self.face.index()
    }
    pub fn axes(&self) -> impl ExactSizeIterator<Item = FontAxis> + '_ {
        self.metadata.axes.iter().map(|a| a.range)
    }
    pub fn has_variations(&self) -> bool {
        self.face.has_variations()
    }
    pub fn axis_attributes(&self, index: usize) -> u32 {
        self.metadata.axes.get(index).map_or(0, |a| {
            u32::from(a.variable && a.range.min < a.range.max) | (u32::from(a.range.hidden) << 1)
        })
    }
    pub fn axis_names(&self, index: usize) -> Result<LocalizedStrings> {
        let axis = self
            .metadata
            .axes
            .get(index)
            .ok_or(Error::INVALID_ARGUMENT)?;
        Ok(axis
            .name
            .map(|id| self.face.names(id))
            .transpose()?
            .flatten()
            .unwrap_or_default())
    }
    pub fn axis_value_name_count(&self, index: usize) -> usize {
        self.metadata.axes.get(index).map_or(0, |a| a.values.len())
    }
    pub fn axis_value_names(
        &self,
        index: usize,
        value: usize,
    ) -> Result<([u8; 4], [f32; 2], LocalizedStrings)> {
        let axis = self
            .metadata
            .axes
            .get(index)
            .ok_or(Error::INVALID_ARGUMENT)?;
        let value = axis.values.get(value).ok_or(Error::INVALID_ARGUMENT)?;
        Ok((
            axis.range.tag,
            value.range,
            self.face.names(value.name)?.unwrap_or_default(),
        ))
    }
    pub fn create_face(&self, values: &[([u8; 4], f32)]) -> Result<FontFace> {
        if values.iter().any(|(_, v)| !v.is_finite()) {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.face.instantiate(values)
    }
}

#[test]
fn static_axes_and_variable_ranges_are_canonical_even_when_the_caller_omits_axes() {
    let static_face = FontFace::from_bytes(font_test_data::AHEM, 0).unwrap();
    let resource = static_face.resource().unwrap();
    assert!(!resource.has_variations());
    assert_eq!(resource.axes().len(), 4);
    assert!(resource.axes().all(|a| a.min == a.max));
    assert_eq!(resource.axis_attributes(5), 0);
    assert!(
        resource
            .create_face(&[(*b"wght", 100.)])
            .unwrap()
            .same_instance(&static_face)
    );
    let face = FontFace::from_bytes(font_test_data::VAZIRMATN_VAR, 0).unwrap();
    let resource = face.resource().unwrap();
    let (index, weight) = resource
        .axes()
        .enumerate()
        .find(|(_, a)| a.tag == *b"wght")
        .unwrap();
    assert_eq!(resource.axis_attributes(index) & 1, 1);
    let bold = resource
        .create_face(&[(*b"XXXX", 1.), (*b"wght", 9999.)])
        .unwrap();
    assert_eq!(
        bold.font_axis_values().unwrap()[index],
        (*b"wght", weight.max)
    );
    assert!(!bold.same_instance(&face));
    assert!(
        bold.resource()
            .unwrap()
            .create_face(&[])
            .unwrap()
            .same_instance(&face)
    );
    assert!(resource.axis_value_name_count(index) > 0);
    let mut last = f32::NEG_INFINITY;
    for i in 0..resource.axis_value_name_count(index) {
        let (tag, [lo, hi], _) = resource.axis_value_names(index, i).unwrap();
        assert_eq!(tag, *b"wght");
        assert!(lo >= last && hi >= lo);
        last = lo;
    }
}
