//! Presentation attributes have one effective value even when the spelling
//! occurs both in the tag and in an inline style.
use super::*;

pub(super) fn declarations(style: &str) -> impl DoubleEndedIterator<Item = (&str, &str)> {
    style.split(';').filter_map(|d| {
        let (key, value) = d.split_once(':')?;
        let (key, value) = (key.trim(), value.trim());
        (key != "style" && key != "id" && valid_attribute(key, value)).then_some((key, value))
    })
}
impl SvgDocument {
    pub fn specified_attributes(&self, index: usize) -> Result<Vec<(&str, &str)>> {
        let el = self.elements.get(index).ok_or(INVALID)?;
        let mut result = Vec::with_capacity(el.attrs.len());
        let mut positions = HashMap::new();
        for (name, value) in &el.attrs {
            if name != "style" {
                positions.insert(name.as_str(), result.len());
                result.push((name.as_str(), value.trim()));
            }
        }
        for (name, value) in declarations(el.attr("style").unwrap_or_default()) {
            if let Some(&i) = positions.get(name) {
                result[i] = (name, value);
            } else {
                positions.insert(name, result.len());
                result.push((name, value));
            }
        }
        Ok(result)
    }
    pub fn set_presentation_attribute(
        &mut self,
        index: usize,
        name: &str,
        value: &str,
    ) -> Result<()> {
        self.set_attribute(index, name, value)?;
        if name != "style" {
            self.clear_inline(index, name);
        }
        Ok(())
    }

    pub fn remove_attribute(&mut self, index: usize, name: &str) -> Result<()> {
        if !valid_attribute(name, "#") {
            return Err(INVALID);
        }
        let attached = self.attached(index);
        let el = self.elements.get_mut(index).ok_or(INVALID)?;
        if el.name.is_empty() {
            return Err(INVALID);
        }
        if let Some(pos) = el.attrs.iter().position(|(n, _)| n == name) {
            let (_, value) = el.attrs.remove(pos);
            self.bytes -= name.len() + value.len() + 4;
            if name == "id" && attached {
                self.ids.remove(value.trim());
            }
        }
        self.clear_inline(index, name);
        Ok(())
    }
    fn clear_inline(&mut self, index: usize, name: &str) {
        let el = &mut self.elements[index];
        let Some(pos) = el.attrs.iter().position(|(n, _)| n == "style") else {
            return;
        };
        let style = &mut el.attrs[pos].1;
        let old = style.len();
        let remaining = style
            .split(';')
            .filter(|d| !d.split_once(':').is_some_and(|(key, _)| key.trim() == name))
            .filter(|d| !d.trim().is_empty())
            .collect::<Vec<_>>()
            .join(";");
        self.bytes -= old - remaining.len();
        if remaining.is_empty() {
            self.bytes -= "style".len() + 4;
            el.attrs.remove(pos);
        } else {
            *style = remaining;
        }
    }
}

#[test]
fn direct_style_edits_clear_inline_overrides_without_reordering_other_values() {
    let (_, device, _) = crate::direct2d::tests::setup();
    let mut doc=device.create_svg_document(br#"<svg fill="blue" id="r" style="fill:orange; stroke:inherit; fill: red;opacity:0.5"/>"#,[9.,9.]).unwrap();
    let i = doc.root().unwrap();
    assert_eq!(
        doc.specified_attributes(i).unwrap(),
        [
            ("fill", "red"),
            ("id", "r"),
            ("stroke", "inherit"),
            ("opacity", "0.5")
        ]
    );
    let before = doc.serialize();
    assert_eq!(
        doc.set_presentation_attribute(i, "fill", "\0"),
        Err(INVALID)
    );
    assert_eq!(doc.serialize(), before);
    doc.set_presentation_attribute(i, "fill", "green").unwrap();
    doc.remove_attribute(i, "stroke").unwrap();
    doc.remove_attribute(i, "id").unwrap();
    assert_eq!(doc.find_element_by_id("r"), None);
    assert_eq!(doc.presentation_attribute(i, "fill"), Some("green"));
    assert_eq!(
        doc.specified_attributes(i).unwrap(),
        [("fill", "green"), ("opacity", "0.5")]
    );
    doc.remove_attribute(i, "opacity").unwrap();
    assert_eq!(doc.bytes, doc.elements[i].weight());
    assert_eq!(doc.attribute(i, "style"), None);
}
