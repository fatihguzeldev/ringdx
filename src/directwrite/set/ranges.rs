//! A row may restrict the ranges of the underlying physical resource.
//! Selection shares the original rows until an instance actually changes.
use super::*;

#[derive(Debug, PartialEq, Clone, Copy)]
pub struct FontAxisRange {
    pub tag: [u8; 4],
    pub min: f32,
    pub max: f32,
}

impl FontAxisRange {
    pub(super) fn validate(&self) -> Result<()> {
        if self.min.is_finite() && self.max.is_finite() && self.min <= self.max {
            Ok(())
        } else {
            Err(Error::INVALID_ARGUMENT)
        }
    }
}

impl Row {
    fn ranges(&self) -> Result<&[FontAxisRange]> {
        self.ranges
            .get_or_init(|| {
                let resource = self.font.face.resource()?;
                Ok(resource
                    .axes()
                    .map(|axis| FontAxisRange {
                        tag: axis.tag,
                        min: axis.min,
                        max: axis.max,
                    })
                    .collect())
            })
            .as_deref()
            .map_err(|e| *e)
    }

    fn resource_key(&self) -> (usize, u32) {
        let face = &self.font.face;
        face.file().resource_key(face.index())
    }
}

impl FontSet {
    pub fn axis_ranges(&self, index: Option<usize>) -> Result<Vec<FontAxisRange>> {
        if let Some(index) = index {
            return Ok(self
                .0
                .rows
                .get(index)
                .ok_or(Error::INVALID_ARGUMENT)?
                .ranges()?
                .to_vec());
        }
        let mut ranges = Vec::<FontAxisRange>::new();
        let mut indices = HashMap::new();
        for row in &self.0.rows {
            for &range in row.ranges()? {
                let i = *indices.entry(range.tag).or_insert_with(|| {
                    ranges.push(range);
                    ranges.len() - 1
                });
                ranges[i].min = ranges[i].min.min(range.min);
                ranges[i].max = ranges[i].max.max(range.max);
            }
        }
        Ok(ranges)
    }

    pub fn range_indices(&self, filter: &[FontAxisRange], any: bool) -> Result<Vec<usize>> {
        for range in filter {
            range.validate()?;
        }
        let mut indices = Vec::new();
        for (i, row) in self.0.rows.iter().enumerate() {
            let ranges = row.ranges()?;
            let matches = |r: &FontAxisRange| {
                ranges
                    .iter()
                    .any(|other| r.tag == other.tag && r.min <= other.max && other.min <= r.max)
            };
            if filter.is_empty()
                || if any {
                    filter.iter().any(matches)
                } else {
                    filter.iter().all(matches)
                }
            {
                indices.push(i);
            }
        }
        Ok(indices)
    }

    pub fn first_resources(&self) -> Self {
        let mut seen = HashSet::new();
        Self::new(
            self.0
                .rows
                .iter()
                .filter(|r| seen.insert(r.resource_key()))
                .cloned()
                .collect(),
        )
    }

    pub fn matching_axes(
        &self,
        property: Option<&FontProperty>,
        axes: &[FontAxisValue],
    ) -> Result<Self> {
        if axes.iter().any(|(_, v)| !v.is_finite()) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let requested = axes.iter().copied().collect::<BTreeMap<_, _>>();
        let indices = self.property_indices(property.map_or(&[], std::slice::from_ref), false)?;
        let mut ranked = Vec::new();
        for i in indices {
            let row = &self.0.rows[i];
            let mut score = 0.;
            let mut settings = Vec::new();
            for range in row.ranges()? {
                let Some(&want) = requested.get(&range.tag) else {
                    continue;
                };
                let actual = want.clamp(range.min, range.max);
                let scale = match &range.tag {
                    b"wght" => 100.,
                    b"wdth" => 12.5,
                    b"slnt" => 12.,
                    _ => 1.,
                };
                score += ((f64::from(want) - f64::from(actual)) / scale).powi(2);
                settings.push((range.tag, actual));
            }
            ranked.push((score, i, settings));
        }
        ranked.sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        let mut seen = HashSet::new();
        let mut rows = Vec::new();
        for (_, i, settings) in ranked {
            let row = &self.0.rows[i];
            if !seen.insert(row.resource_key()) {
                continue;
            }
            let mut chosen = row.clone();
            if row.font.face.has_variations() {
                let face = row.font.face.resource()?.create_face(&settings)?;
                if !face.same_instance(&row.font.face) {
                    let selected = Rc::make_mut(&mut chosen);
                    selected.font.attributes =
                        selected.font.attributes.with_axes(face.axis_coordinates());
                    selected.font.face = face;
                    for property in &mut selected.props[9..12] {
                        property.take();
                    }
                }
            }
            rows.push(chosen);
        }
        Ok(Self::new(rows))
    }
}

#[test]
fn indexed_subsets_preserve_aliases_and_clamp_variable_matches_to_row_ranges() {
    let face = FontFace::from_bytes(font_test_data::VAZIRMATN_VAR, 0).unwrap();
    let weight = |min, max| FontAxisRange {
        tag: *b"wght",
        min,
        max,
    };
    let family = |value: &str| FontProperty {
        id: 1,
        value: value.into(),
        locale: String::new(),
    };
    let mut builder = FontSetBuilder::default();
    for (name, range) in [("Light", weight(100., 400.)), ("Heavy", weight(600., 900.))] {
        builder
            .add_font(face.clone(), vec![family(name)], vec![range])
            .unwrap();
    }
    assert_eq!(
        builder.add_font(face, vec![], vec![weight(300., 100.)]),
        Err(Error::INVALID_ARGUMENT)
    );
    let all = builder.snapshot().unwrap();
    let reordered = all.select(&[1, 0, 1]).unwrap();
    assert_eq!(reordered.axis_ranges(None).unwrap(), [weight(100., 900.)]);
    assert_eq!(
        reordered.axis_ranges(Some(0)).unwrap(),
        [weight(600., 900.)]
    );
    assert_eq!(reordered.first_resources().len(), 1);
    assert_eq!(
        reordered
            .range_indices(&[weight(400., 599.)], false)
            .unwrap(),
        [1]
    );
    assert_eq!(
        reordered
            .range_indices(&[weight(399., 400.), weight(800., 800.)], true)
            .unwrap(),
        [0, 1, 2]
    );
    assert_eq!(
        reordered
            .property_indices(&[family("Light"), family("Heavy")], true)
            .unwrap(),
        [0, 1, 2]
    );
    let matched = all.matching_axes(None, &[(*b"wght", 555.)]).unwrap();
    assert_eq!(matched.len(), 1);
    assert_eq!(matched.font(0).unwrap().attributes.weight, 600);
    assert_eq!(
        matched
            .font(0)
            .unwrap()
            .family_names
            .string(0, false)
            .unwrap(),
        "Heavy"
    );
    assert_eq!(
        matched
            .property(0, 10)
            .unwrap()
            .unwrap()
            .string(0, false)
            .unwrap(),
        "600"
    );
    let alias = all
        .matching_axes(Some(&family("light")), &[(*b"wght", 555.)])
        .unwrap();
    assert_eq!(alias.font(0).unwrap().attributes.weight, 400);
    assert!(
        all.font(0)
            .unwrap()
            .face
            .same_instance(&all.font(1).unwrap().face)
    );
}
